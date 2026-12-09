use super::*;
use crate::redis::pool::RedisPool;
use crate::{RedisReplicationConfig, RedisStore, Transaction, keys};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};

struct Server {
    port: u16,
    task: JoinHandle<()>,
    active: Arc<AtomicUsize>,
    opened: Arc<AtomicUsize>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn request(reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Option<Vec<String>> {
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    let count = line.strip_prefix('*')?.trim().parse::<usize>().ok()?;
    let mut args = Vec::new();
    for _ in 0..count {
        line.clear();
        reader.read_line(&mut line).await.ok()?;
        let len = line.strip_prefix('$')?.trim().parse::<usize>().ok()?;
        let mut bytes = vec![0; len + 2];
        reader.read_exact(&mut bytes).await.ok()?;
        bytes.truncate(len);
        args.push(String::from_utf8(bytes).ok()?);
    }
    Some(args)
}

impl Server {
    async fn new(
        delay: Duration,
        reply: impl Fn(&[String]) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reply = Arc::new(reply);
        let active = Arc::new(AtomicUsize::new(0));
        let count = active.clone();
        let opened = Arc::new(AtomicUsize::new(0));
        let total = opened.clone();
        let task = tokio::spawn(async move {
            let mut workers = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => {
                        let (socket, _) = result.unwrap();
                        total.fetch_add(1, Ordering::SeqCst);
                        let reply = reply.clone(); let count = count.clone();
                        workers.spawn(async move {
                            count.fetch_add(1, Ordering::SeqCst);
                            let (read, mut write) = socket.into_split();
                            let mut reader = BufReader::new(read);
                            tokio::time::sleep(delay).await;
                            while let Some(args) = request(&mut reader).await {
                                let Some(response) = reply(&args) else { break; };
                                if write.write_all(response.as_bytes()).await.is_err() { break; }
                            }
                            count.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    _ = workers.join_next(), if !workers.is_empty() => {}
                }
            }
        });
        Self {
            port,
            task,
            active,
            opened,
        }
    }

    fn client(&self) -> redis::Client {
        redis::Client::open(format!("redis://127.0.0.1:{}", self.port)).unwrap()
    }
}

fn standard(args: &[String]) -> String {
    match args[0].as_str() {
        "COMMAND" => "*1\r\n*1\r\n+hexpire\r\n".into(),
        "ROLE" => "*1\r\n$6\r\nmaster\r\n".into(),
        _ => "+OK\r\n".into(),
    }
}

async fn sentinel(port: Arc<AtomicU16>, delay: Duration) -> Server {
    sentinel_at_epoch(port, delay, 1).await
}

async fn sentinel_at_epoch(port: Arc<AtomicU16>, delay: Duration, epoch: u64) -> Server {
    let observed = Mutex::new((port.load(Ordering::SeqCst), epoch));
    Server::new(delay, move |args| {
        Some(if args[0] == "SENTINEL" {
            assert_eq!(args[2], "sessions");
            let current = port.load(Ordering::SeqCst);
            let mut observed = observed.lock().unwrap();
            if observed.0 != current {
                *observed = (current, observed.1 + 1);
            }
            match args[1].as_str() {
                "get-master-addr-by-name" => format!("*2\r\n$9\r\n127.0.0.1\r\n:{current}\r\n"),
                "master" => format!(
                    "*6\r\n+ip\r\n+127.0.0.1\r\n+port\r\n+{current}\r\n+config-epoch\r\n:{}\r\n",
                    observed.1
                ),
                _ => panic!("unexpected Sentinel command"),
            }
        } else {
            standard(args)
        })
    })
    .await
}

fn nodes(sentinel: &Server) -> RedisSentinelNodes {
    RedisSentinelNodes {
        sentinels: vec![sentinel.client()],
        service: "sessions".into(),
        primary: redis::Client::open("redis://unused:6379").unwrap(),
    }
}

#[tokio::test]
async fn an_announcement_abandons_a_frozen_primary_before_the_connect_timeout() {
    let hello = Arc::new(tokio::sync::Notify::new());
    let frozen = Server::new(Duration::ZERO, {
        let hello = hello.clone();
        move |args| {
            if args[0] == "HELLO" {
                hello.notify_one();
            }
            Some(String::new())
        }
    })
    .await;
    let replacement = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let old_port = Arc::new(AtomicU16::new(frozen.port));
    let stale = sentinel(old_port.clone(), Duration::ZERO).await;
    let announced_port = Arc::new(AtomicU16::new(frozen.port));
    let updated = sentinel(announced_port.clone(), Duration::ZERO).await;
    let silent_seed = Server::new(Duration::ZERO, |_| Some(String::new())).await;
    // One seed keeps the old address, another is silent, and the last learns
    // about the promotion after TCP and HELLO reached the frozen primary.
    let mut nodes = nodes(&stale);
    nodes.sentinels.push(silent_seed.client());
    nodes.sentinels.push(updated.client());
    let config = RedisPoolConfig::new(1).with_connection_timeout(Some(Duration::from_secs(2)));
    let pool = RedisPool::sentinel(nodes, config).unwrap();
    let opening =
        tokio::spawn(async move { redis::cmd("PING").query_async::<()>(&mut pool.get()).await });
    tokio::time::timeout(Duration::from_secs(1), hello.notified())
        .await
        .unwrap();
    announced_port.store(replacement.port, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_millis(500), opening)
        .await
        .expect("a new announcement must interrupt the two-second handshake")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_discovery_pass_does_not_retry_the_same_failed_address() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let failed = Server::new(Duration::ZERO, {
        let attempts = attempts.clone();
        move |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            None
        }
    })
    .await;
    let first = sentinel(Arc::new(AtomicU16::new(failed.port)), Duration::ZERO).await;
    let second = sentinel(Arc::new(AtomicU16::new(failed.port)), Duration::ZERO).await;
    let mut nodes = nodes(&first);
    nodes.sentinels.push(second.client());
    let pool = RedisPool::sentinel(nodes, RedisPoolConfig::new(1)).unwrap();
    assert!(
        redis::cmd("PING")
            .query_async::<()>(&mut pool.get())
            .await
            .is_err()
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn connect_timeout_covers_sentinel_and_discovered_primary_handshakes() {
    let slow = Duration::from_millis(500);
    for slow_sentinel in [true, false] {
        let primary = Server::new(if slow_sentinel { Duration::ZERO } else { slow }, |args| {
            Some(standard(args))
        })
        .await;
        let port = Arc::new(AtomicU16::new(primary.port));
        let sentinel = sentinel(
            port.clone(),
            if slow_sentinel { slow } else { Duration::ZERO },
        )
        .await;
        for (timeout_ms, success) in [(150, false), (1000, true)] {
            let config = RedisPoolConfig::new(1)
                .with_connection_timeout(Some(Duration::from_millis(timeout_ms)));
            let pool = RedisPool::sentinel(nodes(&sentinel), config).unwrap();
            assert_eq!(
                redis::cmd("PING")
                    .query_async::<()>(&mut pool.get())
                    .await
                    .is_ok(),
                success
            );
        }
    }
}

#[tokio::test]
async fn a_rediscovered_primary_uses_the_configured_connect_timeout() {
    for (timeout_ms, success) in [(150, false), (1000, true)] {
        let primary = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
        let port = Arc::new(AtomicU16::new(primary.port));
        let sentinel = sentinel(port.clone(), Duration::ZERO).await;
        let config = RedisPoolConfig::new(1)
            .with_connection_timeout(Some(Duration::from_millis(timeout_ms)));
        let pool = RedisPool::sentinel(nodes(&sentinel), config).unwrap();
        redis::cmd("PING")
            .query_async::<()>(&mut pool.get())
            .await
            .unwrap();
        let replacement =
            Server::new(Duration::from_millis(500), |args| Some(standard(args))).await;
        port.store(replacement.port, Ordering::SeqCst);
        drop(primary);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            redis::cmd("PING")
                .query_async::<()>(&mut pool.get())
                .await
                .is_ok(),
            success
        );
    }
}

#[tokio::test]
async fn refused_writes_rediscover_and_close_every_old_socket_including_confirmation() {
    for refusal in ["READONLY", "NOREPLICAS"] {
        let readonly = Arc::new(AtomicBool::new(false));
        let writes = Arc::new(AtomicUsize::new(0));
        let waiting = Arc::new(AtomicBool::new(false));
        let old = Server::new(Duration::ZERO, {
            let waiting = waiting.clone();
            let readonly = readonly.clone();
            let writes = writes.clone();
            move |args| {
                Some(if args[0] == "SET" {
                    if readonly.load(Ordering::SeqCst) {
                        format!("-{refusal} writes refused\r\n")
                    } else {
                        writes.fetch_add(1, Ordering::SeqCst);
                        "+OK\r\n".into()
                    }
                } else if args[0] == "WAIT" {
                    waiting.store(true, Ordering::SeqCst);
                    String::new()
                } else {
                    standard(args)
                })
            }
        })
        .await;
        let replacement = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
        let port = Arc::new(AtomicU16::new(old.port));
        let sentinel = sentinel(port.clone(), Duration::ZERO).await;
        let pool = RedisPool::sentinel(nodes(&sentinel), RedisPoolConfig::new(3)).unwrap();
        let mut connections: Vec<_> = (0..3).map(|_| pool.get()).collect();
        connections.push(
            pool.replication_connection(Duration::from_millis(50))
                .unwrap(),
        );
        for connection in &mut connections {
            redis::cmd("PING")
                .query_async::<()>(connection)
                .await
                .unwrap();
        }
        assert_eq!(old.active.load(Ordering::SeqCst), 4);
        let mut confirmation = connections.last().unwrap().clone();
        let pending = tokio::spawn(async move {
            redis::cmd("WAIT")
                .arg(1)
                .arg(5000)
                .query_async::<u64>(&mut confirmation)
                .await
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !waiting.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        readonly.store(true, Ordering::SeqCst);
        port.store(replacement.port, Ordering::SeqCst);
        let command = redis::cmd("SET").arg("key").arg("value").clone();
        assert!(
            command
                .query_async::<()>(&mut connections[0])
                .await
                .is_err()
        );
        redis::cmd("PING")
            .query_async::<()>(&mut connections[0])
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        // Even if the old server claims to be master again, no pool slot uses it.
        readonly.store(false, Ordering::SeqCst);
        for connection in &mut connections {
            command.query_async::<()>(connection).await.unwrap();
        }
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        tokio::time::timeout(Duration::from_secs(1), async {
            while old.active.load(Ordering::SeqCst) != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{} old sockets still open",
                old.active.load(Ordering::SeqCst)
            )
        });
        assert_eq!(writes.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn stale_roles_and_unreachable_or_unknown_sentinels_are_skipped() {
    let replica = Server::new(Duration::ZERO, |args| {
        Some(if args[0] == "ROLE" {
            "*1\r\n$5\r\nslave\r\n".into()
        } else {
            standard(args)
        })
    })
    .await;
    let primary = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let stale = sentinel_at_epoch(Arc::new(AtomicU16::new(replica.port)), Duration::ZERO, 0).await;
    let healthy = sentinel(Arc::new(AtomicU16::new(primary.port)), Duration::ZERO).await;
    let unknown = Server::new(Duration::ZERO, |args| {
        Some(if args[0] == "SENTINEL" {
            "$-1\r\n".into()
        } else {
            standard(args)
        })
    })
    .await;
    let mut config = nodes(&healthy);
    config.sentinels = vec![
        redis::Client::open("redis://127.0.0.1:0").unwrap(),
        unknown.client(),
        stale.client(),
        healthy.client(),
    ];
    let pool = RedisPool::sentinel(config, RedisPoolConfig::new(1)).unwrap();
    redis::cmd("PING")
        .query_async::<()>(&mut pool.get())
        .await
        .unwrap();
    assert_eq!(primary.active.load(Ordering::SeqCst), 1);
    assert_eq!(replica.active.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_lost_reply_is_retried_only_with_explicit_idempotent_permission() {
    let writes = Arc::new(AtomicUsize::new(0));
    let primary = Server::new(Duration::ZERO, {
        let writes = writes.clone();
        move |args| {
            if args[0] == "SET" {
                writes.fetch_add(1, Ordering::SeqCst);
                None
            } else {
                Some(standard(args))
            }
        }
    })
    .await;
    let sentinel = sentinel(Arc::new(AtomicU16::new(primary.port)), Duration::ZERO).await;
    let pool = RedisPool::sentinel(nodes(&sentinel), RedisPoolConfig::new(1)).unwrap();
    let command = redis::cmd("SET").arg("key").arg("value").clone();
    command
        .query_async::<()>(&mut pool.get())
        .await
        .unwrap_err();
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    command
        .query_async::<()>(&mut pool.get().retry_idempotent())
        .await
        .unwrap_err();
    assert_eq!(writes.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_partly_executed_pipeline_is_not_replayed_after_readonly() {
    let writes = Arc::new(AtomicUsize::new(0));
    let primary = Server::new(Duration::ZERO, {
        let writes = writes.clone();
        move |args| {
            Some(if args[0] == "SET" {
                if args[1] == "refused" {
                    "-READONLY replica\r\n".into()
                } else {
                    writes.fetch_add(1, Ordering::SeqCst);
                    "+OK\r\n".into()
                }
            } else {
                standard(args)
            })
        }
    })
    .await;
    let sentinel = sentinel(Arc::new(AtomicU16::new(primary.port)), Duration::ZERO).await;
    let pool = RedisPool::sentinel(nodes(&sentinel), RedisPoolConfig::new(1)).unwrap();
    redis::pipe()
        .cmd("SET")
        .arg("applied")
        .arg("value")
        .cmd("SET")
        .arg("refused")
        .arg("value")
        .query_async::<Vec<Value>>(&mut pool.get())
        .await
        .unwrap_err();
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_rebuilt_commit_retries_a_dropped_socket_on_the_rediscovered_primary() {
    // The generation argument of the transaction script, as sent on the wire.
    fn generation(args: &[String]) -> String {
        let at = args.iter().position(|arg| arg == "persist").unwrap();
        args[at + 1].clone()
    }
    let encoded = |build: i32| String::from_utf8(rmp_serde::to_vec(&build).unwrap()).unwrap();
    for confirmed in [false, true] {
        let received = Arc::new(Mutex::new(Vec::new()));
        let replacement = Server::new(Duration::ZERO, {
            let received = received.clone();
            move |args| {
                Some(match args[0].as_str() {
                    "EVAL" => {
                        received.lock().unwrap().push(generation(args));
                        ":1\r\n".into()
                    }
                    "WAIT" => ":1\r\n".into(),
                    _ => standard(args),
                })
            }
        })
        .await;
        let port = Arc::new(AtomicU16::new(0));
        let dropped = Arc::new(Mutex::new(Vec::new()));
        let applied = Arc::new(AtomicUsize::new(0));
        let old = Server::new(Duration::ZERO, {
            let (port, dropped, applied) = (port.clone(), dropped.clone(), applied.clone());
            let promoted = replacement.port;
            move |args| match args[0].as_str() {
                // The primary fails while the write is in flight and Sentinel
                // promotes the replica. The old server stays writable afterwards.
                "EVAL" if dropped.lock().unwrap().is_empty() => {
                    dropped.lock().unwrap().push(generation(args));
                    port.store(promoted, Ordering::SeqCst);
                    None
                }
                "EVAL" => {
                    applied.fetch_add(1, Ordering::SeqCst);
                    Some(":1\r\n".into())
                }
                "WAIT" => Some(":1\r\n".into()),
                _ => Some(standard(args)),
            }
        })
        .await;
        port.store(old.port, Ordering::SeqCst);
        let sentinel = sentinel(port.clone(), Duration::ZERO).await;
        let mut store =
            RedisStore::with_sentinel(nodes(&sentinel), RedisPoolConfig::new(1)).unwrap();
        if confirmed {
            store = store
                .with_replication(RedisReplicationConfig {
                    replicas: 1.try_into().unwrap(),
                    timeout_ms: 50.try_into().unwrap(),
                    fail_on_timeout: true,
                    on_timeout: |_| {},
                })
                .unwrap();
        }
        let user = "sentinel-failover-user";
        let mut builds = 0;
        let applied_on_promoted = store
            .commit_confirmed_rebuilt(|| {
                builds += 1;
                Transaction::new()
                    .persist(&keys::account::login_generation(user), &builds)
                    .map(|transaction| transaction.delete(&keys::account::login_known(user)))
            })
            .await
            .unwrap();
        assert!(applied_on_promoted, "confirmed: {confirmed}");
        assert_eq!(builds, 2, "confirmed: {confirmed}");
        // The lost attempt carried the first generation; the retry built a new
        // one and sent it only to the rediscovered primary.
        assert_eq!(*dropped.lock().unwrap(), [encoded(1)]);
        assert_eq!(*received.lock().unwrap(), [encoded(2)]);
        assert_eq!(applied.load(Ordering::SeqCst), 0, "confirmed: {confirmed}");
        tokio::time::timeout(Duration::from_secs(1), async {
            while old.active.load(Ordering::SeqCst) != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a socket to the old primary is still open");
    }
}

#[tokio::test]
async fn polling_leaves_a_reachable_old_master_and_ignores_stale_sentinels() {
    let writes = Arc::new(AtomicUsize::new(0));
    let old = Server::new(Duration::ZERO, {
        let writes = writes.clone();
        move |args| {
            Some(match args[0].as_str() {
                "SET" => {
                    writes.fetch_add(1, Ordering::SeqCst);
                    "+OK\r\n".into()
                }
                "GET" => "$3\r\nold\r\n".into(),
                "WAIT" => String::new(),
                _ => standard(args),
            })
        }
    })
    .await;
    let new = Server::new(Duration::ZERO, |args| {
        Some(if args[0] == "GET" {
            "$3\r\nnew\r\n".into()
        } else {
            standard(args)
        })
    })
    .await;
    let port = Arc::new(AtomicU16::new(old.port));
    let updated = sentinel(port.clone(), Duration::ZERO).await;
    let stale = sentinel(Arc::new(AtomicU16::new(old.port)), Duration::ZERO).await;
    let silent = Server::new(Duration::ZERO, |_| Some(String::new())).await;
    let mut nodes = nodes(&stale);
    nodes.sentinels.extend([silent.client(), updated.client()]);
    let config = RedisPoolConfig::new(3).with_connection_timeout(Some(Duration::from_millis(250)));
    let pool = RedisPool::sentinel(nodes, config).unwrap();
    let mut connections: Vec<_> = (0..3).map(|_| pool.get()).collect();
    connections.push(pool.replication_connection(Duration::from_secs(5)).unwrap());
    for connection in &mut connections {
        let value: String = redis::cmd("GET")
            .arg("session")
            .query_async(connection)
            .await
            .unwrap();
        assert_eq!(value, "old");
    }
    let mut confirmation = connections.last().unwrap().clone();
    let pending = tokio::spawn(async move {
        redis::cmd("WAIT")
            .arg(1)
            .arg(5000)
            .query_async::<u64>(&mut confirmation)
            .await
    });
    // No application request drives discovery after the announcement.
    port.store(new.port, Ordering::SeqCst);
    tokio::time::timeout(POLL_INTERVAL + Duration::from_millis(250), async {
        while old.active.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("idle old sockets must close within the polling bound");
    assert!(pending.await.unwrap().is_err());
    for _ in 0..3 {
        for connection in &mut connections {
            let value: String = redis::cmd("GET")
                .arg("session")
                .query_async(connection)
                .await
                .unwrap();
            assert_eq!(
                value, "new",
                "a lagging Sentinel cannot restore the old primary"
            );
            redis::cmd("SET")
                .arg("revocation")
                .arg(1)
                .query_async::<()>(connection)
                .await
                .unwrap();
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    // A later epoch may legitimately promote the same address again.
    port.store(old.port, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            // The promotion may invalidate a GET already in flight; this
            // probe starts a new read rather than assuming a reply is retained.
            match redis::cmd("GET")
                .arg("session")
                .query_async::<String>(&mut connections[0])
                .await
            {
                Ok(value) if value == "old" => break,
                Ok(value) => assert_eq!(value, "new"),
                Err(error) => assert!(error.is_connection_dropped(), "{error}"),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a later promotion back to the original address must work");
}

#[tokio::test]
async fn dropping_the_pool_stops_its_sentinel_monitor() {
    let server = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let seed = sentinel(Arc::new(AtomicU16::new(server.port)), Duration::ZERO).await;
    let silent = Server::new(Duration::ZERO, |_| Some(String::new())).await;
    let mut nodes = nodes(&seed);
    nodes.sentinels.push(silent.client());
    let sentinel = Arc::new(Sentinel::new(nodes, &RedisPoolConfig::new(1)).unwrap());
    let weak = Arc::downgrade(&sentinel);
    let link = sentinel.open(AsyncConnectionConfig::new()).await.unwrap();
    drop(link);
    drop(sentinel);
    tokio::time::timeout(Duration::from_secs(1), async {
        while weak.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("monitor must not keep the Sentinel pool alive");
}

#[tokio::test]
async fn a_leader_announcement_does_not_wait_for_master_metadata_to_switch_addresses() {
    let primary = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let old = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let old_port = old.port;
    let primary_port = primary.port;
    let seed = Server::new(Duration::ZERO, move |args| {
        Some(if args[0] != "SENTINEL" {
            standard(args)
        } else if args[1] == "master" {
            format!(
                "*6\r\n+ip\r\n+127.0.0.1\r\n+port\r\n+{}\r\n+config-epoch\r\n:2\r\n",
                old_port
            )
        } else {
            format!("*2\r\n+127.0.0.1\r\n:{}\r\n", primary_port)
        })
    })
    .await;
    let pool = RedisPool::sentinel(nodes(&seed), RedisPoolConfig::new(1)).unwrap();
    redis::cmd("PING")
        .query_async::<()>(&mut pool.get())
        .await
        .unwrap();
    assert_eq!(primary.active.load(Ordering::SeqCst), 1);
    assert_eq!(old.active.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_epoch_read_crossing_a_promotion_cannot_attach_the_new_epoch_to_the_old_address() {
    let reads = AtomicUsize::new(0);
    let seed = Server::new(Duration::ZERO, move |args| {
        Some(if args[0] != "SENTINEL" {
            standard(args)
        } else if args[1] == "master" {
            "*2\r\n+config-epoch\r\n:2\r\n".into()
        } else {
            let port = if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                6379
            } else {
                6380
            };
            format!("*2\r\n+127.0.0.1\r\n:{port}\r\n")
        })
    })
    .await;
    let config = AsyncConnectionConfig::new();
    assert!(
        Sentinel::query_address(&seed.client(), "sessions", &config, Duration::from_secs(1))
            .await
            .is_err()
    );
    let next = Sentinel::query_address(&seed.client(), "sessions", &config, Duration::from_secs(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.address, ("127.0.0.1".into(), 6380));
    assert_eq!(next.epoch, 2);
}

async fn resettable_sentinel(port: Arc<AtomicU16>, epoch: Arc<AtomicU64>) -> Server {
    failing_sentinel(port, epoch, None).await
}

async fn failing_sentinel(
    port: Arc<AtomicU16>,
    epoch: Arc<AtomicU64>,
    failures: Option<Arc<AtomicUsize>>,
) -> Server {
    Server::new(Duration::ZERO, move |args| {
        if args[0] != "SENTINEL" {
            return Some(standard(args));
        }
        if let Some(failures) = &failures
            && failures.load(Ordering::SeqCst) > 0
        {
            failures.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(if args[1] == "master" {
            format!(
                "*2\r\n+config-epoch\r\n:{}\r\n",
                epoch.load(Ordering::SeqCst)
            )
        } else {
            format!("*2\r\n+127.0.0.1\r\n:{}\r\n", port.load(Ordering::SeqCst))
        })
    })
    .await
}

#[tokio::test]
async fn discovery_waits_for_the_monitor_to_confirm_a_majority_epoch_reset() {
    for new_address in [false, true] {
        let old = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
        let new = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
        let port = Arc::new(AtomicU16::new(old.port));
        let epoch = Arc::new(AtomicU64::new(5));
        let first = resettable_sentinel(port.clone(), epoch.clone()).await;
        let second = resettable_sentinel(port.clone(), epoch.clone()).await;
        let third = resettable_sentinel(port.clone(), epoch.clone()).await;
        let mut nodes = nodes(&first);
        nodes.sentinels.extend([second.client(), third.client()]);
        let config = AsyncConnectionConfig::new();
        let sentinel = Arc::new(
            Sentinel::new(nodes, &RedisPoolConfig::new(1))
                .unwrap()
                .with_reset_confirmation(Duration::from_millis(300)),
        );
        let link = sentinel.discover(config.clone()).await.unwrap();
        assert_eq!(sentinel.snapshot().1.unwrap().epoch, 5);
        port.store(
            if new_address { new.port } else { old.port },
            Ordering::SeqCst,
        );
        epoch.store(0, Ordering::SeqCst);
        assert!(
            sentinel.discover(config.clone()).await.is_err(),
            "discovery must wait for the monitor instead of resetting alone"
        );
        assert_eq!(sentinel.snapshot().1.unwrap().epoch, 5);
        sentinel.start_monitor();
        tokio::time::timeout(Duration::from_secs(5), async {
            while sentinel.snapshot().1.unwrap().epoch != 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("monitor must accept a majority-confirmed epoch reset");
        // Losing a data socket must not require restarting the pool.
        link.close();
        let replacement = sentinel.discover(config).await.unwrap();
        replacement
            .send(async |connection| redis::cmd("PING").query_async::<()>(connection).await)
            .await
            .unwrap();
        assert_eq!(
            sentinel.snapshot().1.unwrap(),
            Announcement {
                address: ("127.0.0.1".into(), port.load(Ordering::SeqCst)),
                epoch: 0,
            }
        );
    }
}

#[tokio::test]
async fn an_epoch_reset_is_vetoed_by_any_equal_or_higher_epoch() {
    for other_epoch in [5, 6] {
        let old = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
        let new = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
        let low_port = Arc::new(AtomicU16::new(new.port));
        let low_epoch = Arc::new(AtomicU64::new(0));
        let first = resettable_sentinel(low_port.clone(), low_epoch.clone()).await;
        let second = resettable_sentinel(low_port, low_epoch).await;
        let veto = resettable_sentinel(
            Arc::new(AtomicU16::new(old.port)),
            Arc::new(AtomicU64::new(other_epoch)),
        )
        .await;
        let mut nodes = nodes(&first);
        nodes.sentinels.extend([second.client(), veto.client()]);
        let sentinel = Arc::new(
            Sentinel::new(nodes, &RedisPoolConfig::new(1))
                .unwrap()
                .with_reset_confirmation(Duration::from_millis(250)),
        );
        let previous = Announcement {
            address: ("127.0.0.1".into(), old.port),
            epoch: 5,
        };
        assert!(sentinel.observe(0, &previous, 0));
        sentinel.start_monitor();
        tokio::time::sleep(POLL_INTERVAL * 3).await;
        // A higher reply may advance the state but a lower reply never wins.
        assert!(sentinel.snapshot().1.unwrap().epoch >= 5);
        assert_eq!(new.active.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn an_epoch_reset_needs_a_majority_of_all_configured_sentinels() {
    let old = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let new = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let first = resettable_sentinel(
        Arc::new(AtomicU16::new(new.port)),
        Arc::new(AtomicU64::new(0)),
    )
    .await;
    let missing = Server::new(Duration::ZERO, |_| None).await;
    let mut nodes = nodes(&first);
    nodes.sentinels.extend([missing.client(), missing.client()]);
    let sentinel = Arc::new(
        Sentinel::new(nodes, &RedisPoolConfig::new(1))
            .unwrap()
            .with_reset_confirmation(Duration::from_millis(250)),
    );
    let previous = Announcement {
        address: ("127.0.0.1".into(), old.port),
        epoch: 5,
    };
    assert!(sentinel.observe(0, &previous, 0));
    sentinel.start_monitor();
    tokio::time::sleep(POLL_INTERVAL * 3).await;
    assert_eq!(sentinel.snapshot().1.unwrap(), previous);
    assert_eq!(new.active.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_missing_seed_does_not_veto_a_majority_reset_or_allow_old_inflight_replies() {
    let primary = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let port = Arc::new(AtomicU16::new(primary.port));
    let epoch = Arc::new(AtomicU64::new(0));
    let first = resettable_sentinel(port.clone(), epoch.clone()).await;
    let second = resettable_sentinel(port, epoch).await;
    let missing = Server::new(Duration::ZERO, |_| None).await;
    let mut nodes = nodes(&first);
    nodes.sentinels.extend([second.client(), missing.client()]);
    let sentinel = Arc::new(
        Sentinel::new(nodes, &RedisPoolConfig::new(1))
            .unwrap()
            .with_reset_confirmation(Duration::from_millis(250)),
    );
    let previous = Announcement {
        address: ("127.0.0.1".into(), primary.port),
        epoch: 5,
    };
    assert!(sentinel.observe(0, &previous, 0));
    sentinel.start_monitor();
    tokio::time::timeout(Duration::from_secs(5), async {
        while sentinel.snapshot().1.unwrap().epoch != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a missing seed must not veto a majority reset");
    let reset = sentinel.snapshot().1.unwrap();
    assert_eq!(reset.epoch, 0);
    assert!(
        !sentinel.observe(0, &previous, 0),
        "a pre-reset reply must not restore the retired epoch"
    );
    assert_eq!(sentinel.snapshot().1.unwrap(), reset);
}

#[tokio::test]
async fn a_lagging_majority_never_resets_the_epoch_when_the_leader_misses_a_poll() {
    let old = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let new = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let stale_port = Arc::new(AtomicU16::new(old.port));
    let stale_epoch = Arc::new(AtomicU64::new(5));
    let failures = Arc::new(AtomicUsize::new(0));
    let leader = failing_sentinel(
        Arc::new(AtomicU16::new(new.port)),
        Arc::new(AtomicU64::new(6)),
        Some(failures.clone()),
    )
    .await;
    let first = resettable_sentinel(stale_port.clone(), stale_epoch.clone()).await;
    let second = resettable_sentinel(stale_port, stale_epoch).await;
    let mut nodes = nodes(&leader);
    nodes.sentinels.extend([first.client(), second.client()]);
    let sentinel = Arc::new(
        Sentinel::new(nodes, &RedisPoolConfig::new(1))
            .unwrap()
            .with_reset_confirmation(POLL_INTERVAL * 10),
    );
    sentinel.start_monitor();
    let announced = Announcement {
        address: ("127.0.0.1".into(), new.port),
        epoch: 6,
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        while sentinel.snapshot().1.as_ref() != Some(&announced) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the leading Sentinel must announce the promoted primary");
    // The leader misses one poll and the two lagging Sentinels alone report
    // the retired epoch.
    failures.store(1, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let pending = sentinel
                .state
                .lock()
                .expect("Sentinel topology lock")
                .pending_reset
                .is_some();
            if pending {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the lagging round must start a pending reset");
    assert_eq!(sentinel.snapshot().1.as_ref(), Some(&announced));
    // The next leader reply vetoes the pending reset before it is confirmed.
    tokio::time::sleep(POLL_INTERVAL * 4).await;
    assert_eq!(
        sentinel.snapshot().1.as_ref(),
        Some(&announced),
        "a lagging majority must not restore the retired primary"
    );
}

#[tokio::test]
async fn epoch_reset_confirmation_restarts_without_an_uninterrupted_majority() {
    let clients = (0..3)
        .map(|_| redis::Client::open("redis://127.0.0.1:0").unwrap())
        .collect();
    let nodes = RedisSentinelNodes {
        sentinels: clients,
        service: "sessions".into(),
        primary: redis::Client::open("redis://unused:6379").unwrap(),
    };
    let sentinel = Sentinel::new(nodes, &RedisPoolConfig::new(1))
        .unwrap()
        .with_reset_confirmation(Duration::from_secs(5));
    let previous = Announcement {
        address: ("127.0.0.1".into(), 6379),
        epoch: 5,
    };
    assert!(sentinel.observe(0, &previous, 0));
    let lower = Announcement {
        address: ("127.0.0.1".into(), 6380),
        epoch: 0,
    };
    let majority = [Some(lower.clone()), Some(lower.clone()), None];
    let at = Instant::now();
    assert_eq!(sentinel.confirm_reset_at(at, 0, &previous, &majority), None);
    assert!(
        sentinel.state.lock().unwrap().pending_reset.is_some(),
        "a first majority round starts the confirmation"
    );
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(4), 0, &previous, &majority),
        None
    );
    // An equal epoch revokes the pending reset and restarts the wait.
    let veto = [
        Some(lower.clone()),
        Some(lower.clone()),
        Some(previous.clone()),
    ];
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(4), 0, &previous, &veto),
        None
    );
    assert!(sentinel.state.lock().unwrap().pending_reset.is_none());
    // A round without a majority restarts it too.
    let minority = [Some(lower.clone()), None, None];
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(5), 0, &previous, &minority),
        None
    );
    assert!(sentinel.state.lock().unwrap().pending_reset.is_none());
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(6), 0, &previous, &majority),
        None
    );
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(10), 0, &previous, &majority),
        None
    );
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(11), 0, &previous, &majority),
        Some(lower.clone())
    );
    assert_eq!(sentinel.snapshot(), (1, Some(lower)));
}

#[tokio::test]
async fn a_newer_announcement_restarts_a_pending_lower_epoch_confirmation() {
    let clients = (0..3)
        .map(|_| redis::Client::open("redis://127.0.0.1:0").unwrap())
        .collect();
    let nodes = RedisSentinelNodes {
        sentinels: clients,
        service: "sessions".into(),
        primary: redis::Client::open("redis://unused:6379").unwrap(),
    };
    let sentinel = Sentinel::new(nodes, &RedisPoolConfig::new(1))
        .unwrap()
        .with_reset_confirmation(Duration::from_secs(5));
    let previous = Announcement {
        address: ("127.0.0.1".into(), 6379),
        epoch: 5,
    };
    assert!(sentinel.observe(0, &previous, 0));
    let lower = Announcement {
        address: ("127.0.0.1".into(), 6380),
        epoch: 0,
    };
    let majority = [Some(lower.clone()), Some(lower.clone()), None];
    let at = Instant::now();
    assert_eq!(sentinel.confirm_reset_at(at, 0, &previous, &majority), None);
    assert!(sentinel.state.lock().unwrap().pending_reset.is_some());
    // A newer announcement seen by discovery clears the pending candidate, so
    // a later round naming the same lower announcement starts over.
    let newer = Announcement {
        address: ("127.0.0.1".into(), 6381),
        epoch: 6,
    };
    assert!(sentinel.observe(0, &newer, 0));
    assert!(sentinel.state.lock().unwrap().pending_reset.is_none());
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(5), 0, &newer, &majority),
        None
    );
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(9), 0, &newer, &majority),
        None
    );
    assert_eq!(
        sentinel.confirm_reset_at(at + Duration::from_secs(10), 0, &newer, &majority),
        Some(lower)
    );
}

#[test]
fn the_epoch_reset_confirmation_outlasts_the_sentinel_hello_period() {
    assert!(EPOCH_RESET_CONFIRMATION > Duration::from_secs(2));
}

#[tokio::test]
async fn monitor_reuses_its_sentinel_connection_across_polls() {
    let primary = Server::new(Duration::ZERO, |args| Some(standard(args))).await;
    let seed = sentinel(Arc::new(AtomicU16::new(primary.port)), Duration::ZERO).await;
    let sentinel = Arc::new(Sentinel::new(nodes(&seed), &RedisPoolConfig::new(1)).unwrap());
    sentinel.start_monitor();
    tokio::time::timeout(Duration::from_secs(1), async {
        while sentinel.snapshot().1.is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(POLL_INTERVAL * 3).await;
    assert_eq!(seed.opened.load(Ordering::SeqCst), 1);
    assert_eq!(seed.active.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_or_timed_out_poll_discards_the_connection_before_reconnecting() {
    let fail = Arc::new(AtomicBool::new(false));
    let silent = Arc::new(AtomicBool::new(false));
    let seed = Server::new(Duration::ZERO, {
        let (fail, silent) = (fail.clone(), silent.clone());
        move |args| {
            if args[0] != "SENTINEL" {
                return Some(standard(args));
            }
            if fail.swap(false, Ordering::SeqCst) {
                return None;
            }
            Some(if silent.load(Ordering::SeqCst) {
                String::new()
            } else if args[1] == "master" {
                "*2\r\n+config-epoch\r\n:0\r\n".into()
            } else {
                "*2\r\n+127.0.0.1\r\n:6379\r\n".into()
            })
        }
    })
    .await;
    let mut connection = None;
    let client = seed.client();
    let config = AsyncConnectionConfig::new();
    let timeout = Duration::from_millis(150);
    for error in [&fail, &silent] {
        Sentinel::poll_address(&client, "sessions", &config, timeout, &mut connection)
            .await
            .unwrap();
        error.store(true, Ordering::SeqCst);
        assert!(
            Sentinel::poll_address(&client, "sessions", &config, timeout, &mut connection)
                .await
                .is_err()
        );
        assert!(connection.is_none());
        error.store(false, Ordering::SeqCst);
    }
    Sentinel::poll_address(&client, "sessions", &config, timeout, &mut connection)
        .await
        .unwrap();
    assert_eq!(seed.opened.load(Ordering::SeqCst), 3);
}
