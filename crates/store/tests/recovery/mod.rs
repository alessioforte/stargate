//! Drop a reply only after the real Redis server has executed the command.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use store::{
    AtomicStore, RedisPoolConfig, RedisReplicationConfig, RedisStore, Store, StoreError,
    Transaction,
};
use store::{keys, with_request_budget, with_revocation_retries};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
struct Fault {
    command: Vec<u8>,
    remaining: usize,
    hits: usize,
    delay: Duration,
}

/// One RESP frame, including nested RESP3 maps in the HELLO reply. Lua and
/// replication run on real Redis; the proxy only discards selected replies.
fn frame(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if reader.read_until(b'\n', &mut bytes)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let length = || -> io::Result<usize> {
        std::str::from_utf8(&bytes[1..bytes.len() - 2])
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    };
    match bytes[0] {
        b'$' | b'!' | b'=' if bytes[1] != b'-' => {
            let size = length()?;
            let start = bytes.len();
            bytes.resize(start + size + 2, 0);
            reader.read_exact(&mut bytes[start..])?;
        }
        b'*' | b'~' | b'>' | b'%' | b'|' if bytes[1] != b'-' => {
            let count = length()?
                * if matches!(bytes[0], b'%' | b'|') {
                    2
                } else {
                    1
                };
            for _ in 0..count {
                bytes.extend(frame(reader)?);
            }
        }
        _ => {}
    }
    Ok(bytes)
}

struct LossProxy {
    port: u16,
    fault: Arc<Mutex<Fault>>,
    sockets: Arc<Mutex<Option<Vec<TcpStream>>>>,
    listener: Option<std::thread::JoinHandle<()>>,
}

impl LossProxy {
    fn new(info: &redis::ConnectionInfo) -> io::Result<Self> {
        let redis::ConnectionAddr::Tcp(host, port) = info.addr() else {
            panic!("the recovery fixture must use a local TCP Redis server");
        };
        let address = (host.clone(), *port);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let fault = Arc::new(Mutex::new(Fault::default()));
        let sockets = Arc::new(Mutex::new(Some(Vec::new())));
        let thread_fault = fault.clone();
        let thread_sockets = sockets.clone();
        let thread = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while thread_sockets.lock().unwrap().is_some() {
                let Ok((client, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let upstream = TcpStream::connect((&*address.0, address.1)).unwrap();
                client.set_nonblocking(false).unwrap();
                client.set_nodelay(true).unwrap();
                upstream.set_nodelay(true).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                upstream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                {
                    let mut sockets = thread_sockets.lock().unwrap();
                    let Some(sockets) = sockets.as_mut() else {
                        break;
                    };
                    sockets.extend([client.try_clone().unwrap(), upstream.try_clone().unwrap()]);
                }
                let fault = thread_fault.clone();
                workers.push(std::thread::spawn(move || {
                    let mut client = BufReader::new(client);
                    let mut upstream = BufReader::new(upstream);
                    while let Ok(request) = frame(&mut client) {
                        if upstream.get_mut().write_all(&request).is_err() {
                            break;
                        }
                        let Ok(reply) = frame(&mut upstream) else {
                            break;
                        };
                        let value = redis::parse_redis_value(&request).unwrap();
                        let args: Vec<Vec<u8>> = redis::from_redis_value(value).unwrap();
                        let drop_reply = {
                            let mut fault = fault.lock().unwrap();
                            if args[0] == fault.command && fault.remaining > 0 {
                                fault.remaining -= 1;
                                fault.hits += 1;
                                true
                            } else {
                                false
                            }
                        };
                        if drop_reply {
                            std::thread::sleep(fault.lock().unwrap().delay);
                        }
                        if drop_reply || client.get_mut().write_all(&reply).is_err() {
                            break;
                        }
                    }
                    let _ = client.get_ref().shutdown(Shutdown::Both);
                    let _ = upstream.get_ref().shutdown(Shutdown::Both);
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
        });
        Ok(Self {
            port,
            fault,
            sockets,
            listener: Some(thread),
        })
    }

    fn arm(&self, command: &str, remaining: usize) {
        *self.fault.lock().unwrap() = Fault {
            command: command.as_bytes().to_vec(),
            remaining,
            hits: 0,
            delay: Duration::ZERO,
        };
    }

    fn hits(&self) -> usize {
        self.fault.lock().unwrap().hits
    }

    fn store(&self, info: &redis::ConnectionInfo) -> RedisStore {
        let info = info
            .clone()
            .set_addr(redis::ConnectionAddr::Tcp("127.0.0.1".into(), self.port));
        RedisStore::with_client(redis::Client::open(info).unwrap(), RedisPoolConfig::new(1))
            .unwrap()
            .with_key_prefix("tenant:")
    }
}

impl Drop for LossProxy {
    fn drop(&mut self) {
        for socket in self.sockets.lock().unwrap().take().unwrap() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.listener.take().unwrap().join().unwrap();
    }
}

fn fixture(variable: &str) -> (LossProxy, RedisStore) {
    let client = redis::Client::open(std::env::var(variable).unwrap()).unwrap();
    let proxy = LossProxy::new(client.get_connection_info()).unwrap();
    let store = proxy.store(client.get_connection_info());
    (proxy, store)
}

fn key() -> String {
    keys::scoped(&format!("test:{}", ulid::Ulid::generate()), "state")
}

#[tokio::test]
#[ignore = "requires isolated REDIS_PREFIX_TEST_URL"]
async fn only_revocations_and_their_reads_retry_lost_replies() -> TestResult {
    let (proxy, store) = fixture("REDIS_PREFIX_TEST_URL");
    let key = key();
    store.set(&key, &1, Some(60)).await?;
    proxy.arm("GET", 1);
    assert!(
        store.get::<i32>(&key).await.is_err(),
        "ordinary reads keep their failure contract"
    );
    proxy.arm("GET", 1);
    assert_eq!(
        with_revocation_retries(store.get::<i32>(&key)).await?,
        Some(1)
    );
    assert_eq!(proxy.hits(), 1);
    proxy.arm("EXISTS", 1);
    assert!(with_revocation_retries(store.exists(&key)).await?);

    let hash = format!("{key}-index");
    store.hset(&hash, "sid", &1, Some(60)).await?;
    proxy.arm("HKEYS", 1);
    assert_eq!(
        with_revocation_retries(store.hkeys(&hash)).await?,
        vec!["sid"]
    );
    proxy.arm("HGETALL", 1);
    assert_eq!(
        with_revocation_retries(store.hgetall::<i32>(&hash)).await?["sid"],
        1
    );
    proxy.arm("HDEL", 1);
    with_revocation_retries(store.hdel(&hash, "sid")).await?;
    assert_eq!(proxy.hits(), 1);
    assert!(!store.hexists(&hash, "sid").await?);

    // GETDEL consumes state and must never inherit the read retry scope.
    proxy.arm("GETDEL", 1);
    assert!(
        with_revocation_retries(store.take::<i32>(&key))
            .await
            .is_err()
    );
    assert!(!store.exists(&key).await?);

    store.set_i64(&key, 0, Some(60)).await?;
    proxy.arm("INCRBY", 1);
    assert!(
        with_revocation_retries(store.incr_i64(&key, 1, None))
            .await
            .is_err()
    );
    assert_eq!(store.get_i64(&key).await?, Some(1));

    store.set(&key, &1, Some(60)).await?;
    // Load the CAS script before dropping an EVALSHA reply.
    assert!(store.compare_and_swap(&key, &1, &2, Some(60)).await?);
    proxy.arm("EVALSHA", 1);
    assert!(
        with_revocation_retries(store.compare_and_swap(&key, &2, &3, Some(60)))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&key).await?, Some(3));

    let conditional = Transaction::new()
        .require_equal(&key, &3)?
        .set(&key, &4, 60)?;
    proxy.arm("EVAL", 1);
    assert!(
        with_revocation_retries(store.commit_confirmed(&conditional))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&key).await?, Some(4));

    let conditional_delete = Transaction::new().require_equal(&key, &4)?.delete(&key);
    proxy.arm("EVAL", 1);
    assert!(
        with_revocation_retries(store.commit_confirmed(&conditional_delete))
            .await
            .is_err()
    );
    assert!(!store.exists(&key).await?);
    let creation = Transaction::new().set(&key, &5, 60)?;
    proxy.arm("EVAL", 1);
    assert!(
        with_revocation_retries(store.commit_confirmed(&creation))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&key).await?, Some(5));

    proxy.arm("SET", 1);
    store.set_confirmed(&key, &true, 60).await?;
    assert_eq!(store.get::<bool>(&key).await?, Some(true));
    proxy.arm("EVAL", 1);
    store.delete_confirmed(&key).await?;
    assert!(!store.exists(&key).await?);
    store.set(&key, &1, Some(60)).await?;
    proxy.arm("EVAL", 1);
    assert!(
        store
            .commit_confirmed(&Transaction::new().delete(&key))
            .await?
    );
    assert!(!store.exists(&key).await?);

    proxy.arm("EVAL", 3);
    assert!(store.delete_confirmed(&key).await.is_err());
    assert_eq!(proxy.hits(), 2, "only one reconnect attempt is allowed");
    proxy.arm("GET", 1);
    assert!(
        with_request_budget(
            Some(Duration::ZERO),
            with_revocation_retries(store.get::<i32>(&key))
        )
        .await
        .is_err()
    );
    assert_eq!(
        proxy.hits(),
        0,
        "an exhausted request budget prevents both attempts"
    );
    proxy.arm("GET", 2);
    proxy.fault.lock().unwrap().delay = Duration::from_millis(40);
    let result = with_request_budget(
        Some(Duration::from_millis(60)),
        with_revocation_retries(store.get::<i32>(&key)),
    )
    .await;
    assert!(
        matches!(result, Err(StoreError::Timeout(_))),
        "reconnection must not restart the request budget: {result:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires REDIS_RECOVERY_TEST_URL with a connected, paused replica; run by the failure bench"]
async fn lost_reply_does_not_confirm_a_stale_replica() -> TestResult {
    let (proxy, store) = fixture("REDIS_RECOVERY_TEST_URL");
    let confirmed = store.clone().with_replication(RedisReplicationConfig {
        replicas: 1.try_into()?,
        timeout_ms: 50.try_into()?,
        fail_on_timeout: true,
        on_timeout: |_| {},
    })?;
    // The negative control proves that the paused replica is still connected:
    // a bare WAIT on a fresh socket counts its old offset as an acknowledgment.
    let acknowledged: u32 = redis::cmd("WAIT")
        .arg(1)
        .arg(50)
        .query_async(&mut store.get_connection())
        .await?;
    assert_eq!(
        acknowledged, 1,
        "the fixture must expose the offset-zero false confirmation"
    );
    let revoked = key();
    proxy.arm("SET", 1);
    assert!(matches!(
        confirmed.set_confirmed(&revoked, &true, 60).await,
        Err(StoreError::ReplicationShortfall { .. })
    ));
    assert_eq!(proxy.hits(), 1);
    assert_eq!(store.get::<bool>(&revoked).await?, Some(true));
    for transaction in [false, true] {
        let key = key();
        store.set(&key, &1, Some(60)).await?;
        let refresh = format!("{key}-refresh");
        let record = format!("{key}-session");
        store.set(&refresh, &1, Some(60)).await?;
        store.set(&record, &1, Some(60)).await?;
        proxy.arm("EVAL", 1);
        let result = if transaction {
            confirmed
                .commit_confirmed(
                    &Transaction::new()
                        .delete(&key)
                        .delete(&refresh)
                        .delete(&record),
                )
                .await
        } else {
            confirmed.delete_confirmed(&key).await
        };
        assert!(
            matches!(result, Err(StoreError::ReplicationShortfall { .. })),
            "a new socket's offset zero must not acknowledge the lost deletion: {result:?}"
        );
        assert_eq!(proxy.hits(), 1);
        assert!(!store.exists(&key).await?);
        if transaction {
            assert!(!store.exists(&refresh).await?);
            assert!(!store.exists(&record).await?);
        }
    }
    Ok(())
}
