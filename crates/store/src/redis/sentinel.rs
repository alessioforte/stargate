//! Redis Sentinel client discovery and pool-wide primary replacement.
//! Protocol: https://redis.io/docs/latest/develop/reference/sentinel-clients/

use super::link::{Connector, Link};
use super::pool::RedisPoolConfig;
use futures_util::{StreamExt, stream::FuturesUnordered};
use redis::aio::MultiplexedConnection;
use redis::{AsyncConnectionConfig, ConnectionAddr, RedisError, RedisResult, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Sentinel endpoints have their own authentication and TLS settings. `primary`
/// is a connection template: its host/port are replaced by the discovered
/// address; its database, credentials and verified TLS settings are retained.
#[derive(Clone)]
pub struct RedisSentinelNodes {
    pub sentinels: Vec<redis::Client>,
    pub service: String,
    pub primary: redis::Client,
}

pub(super) struct Sentinel {
    nodes: RedisSentinelNodes,
    state: Mutex<State>,
    discovery_config: AsyncConnectionConfig,
    timeout: Option<Duration>,
    poll_timeout: Duration,
    reset_confirmation: Duration,
    monitor: OnceLock<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct State {
    preferred: usize,
    era: u64,
    primary: Option<Announcement>,
    links: Vec<Weak<Link>>,
    pending_reset: Option<PendingReset>,
}

struct PendingReset {
    announcement: Announcement,
    since: Instant,
}

// Polling also recovers missed announcements without a Pub/Sub reconnect loop.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

// Sentinel sends HELLO every two seconds after a configuration change. A lower
// epoch must persist in every monitor round for longer than that, so a lagging
// majority cannot undo a promotion while the leading Sentinel is briefly
// unreachable.
const EPOCH_RESET_CONFIRMATION: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Announcement {
    address: (String, u16),
    epoch: u64,
}

impl Drop for Sentinel {
    fn drop(&mut self) {
        if let Some(task) = self.monitor.get() {
            task.abort();
        }
    }
}

fn unavailable(message: &'static str) -> RedisError {
    std::io::Error::new(std::io::ErrorKind::NotConnected, message).into()
}

impl Sentinel {
    pub(super) fn new(nodes: RedisSentinelNodes, config: &RedisPoolConfig) -> RedisResult<Self> {
        if nodes.sentinels.is_empty() || nodes.service.trim().is_empty() {
            return Err((
                redis::ErrorKind::InvalidClientConfig,
                "Sentinel endpoints and service name are required",
            )
                .into());
        }
        // Step 1: a silent Sentinel must not prevent trying the other seeds.
        let discovery_config = AsyncConnectionConfig::new()
            .set_connection_timeout(config.connection_timeout)
            .set_response_timeout(config.connection_timeout);
        Ok(Self {
            nodes,
            state: Mutex::default(),
            discovery_config,
            timeout: config.response_timeout,
            poll_timeout: config.connection_timeout.unwrap_or(Duration::from_secs(5)),
            reset_confirmation: EPOCH_RESET_CONFIRMATION,
            monitor: OnceLock::new(),
        })
    }

    #[cfg(test)]
    fn with_reset_confirmation(mut self, confirmation: Duration) -> Self {
        self.reset_confirmation = confirmation;
        self
    }

    pub(super) fn db(&self) -> i64 {
        self.nodes
            .primary
            .get_connection_info()
            .redis_settings()
            .db()
    }

    fn start_monitor(self: &Arc<Self>) {
        self.monitor.get_or_init(|| {
            let nodes = self.nodes.clone();
            let config = self.discovery_config.clone();
            let timeout = self.poll_timeout;
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                let mut connections = vec![None; nodes.sentinels.len()];
                let mut ticks = tokio::time::interval(POLL_INTERVAL);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticks.tick().await;
                    let Some(sentinel) = weak.upgrade() else {
                        break;
                    };
                    let (era, primary) = sentinel.snapshot();
                    drop(sentinel);
                    let mut replies = vec![None; nodes.sentinels.len()];
                    let mut polls: FuturesUnordered<_> = connections
                        .iter_mut()
                        .enumerate()
                        .map(|(index, connection)| {
                            let client = &nodes.sentinels[index];
                            let config = &config;
                            let service = &nodes.service;
                            async move {
                                (
                                    index,
                                    Self::poll_address(
                                        client, service, config, timeout, connection,
                                    )
                                    .await,
                                )
                            }
                        })
                        .collect();
                    while let Some((index, result)) = polls.next().await {
                        if let Ok(Some(primary)) = result {
                            let Some(sentinel) = weak.upgrade() else {
                                return;
                            };
                            sentinel.observe(index, &primary, era);
                            replies[index] = Some(primary);
                        }
                    }
                    if let Some(sentinel) = weak.upgrade()
                        && let Some(primary) = primary
                    {
                        sentinel.confirm_reset(era, &primary, &replies);
                    }
                }
            })
            .abort_handle()
        });
    }

    pub(super) async fn open(
        self: &Arc<Self>,
        config: AsyncConnectionConfig,
    ) -> RedisResult<Arc<Link>> {
        self.start_monitor();
        let discover = self.discover(config);
        match self.timeout {
            Some(timeout) => tokio::time::timeout(timeout, discover).await.map_err(|_| {
                RedisError::from(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Redis Sentinel discovery timed out",
                ))
            })?,
            None => discover.await,
        }
    }

    async fn discover(&self, config: AsyncConnectionConfig) -> RedisResult<Arc<Link>> {
        'discovery: loop {
            // Openings are shared by slot waiters and may stop being polled
            // when their request is cancelled. Hold no lock across I/O.
            let preferred = self.state.lock().expect("Sentinel topology lock").preferred;
            let mut last_error = unavailable("Redis Sentinel is unreachable");
            let mut stale_role = false;
            let mut unknown = 0;
            let mut attempted = HashSet::new();
            for offset in 0..self.nodes.sentinels.len() {
                let index = (preferred + offset) % self.nodes.sentinels.len();
                let address = self.accepted_address(index).await;
                let mut address = match address {
                    Ok(Some(address)) => address,
                    Ok(None) => {
                        unknown += 1;
                        continue;
                    }
                    Err(error) => {
                        last_error = error;
                        continue;
                    }
                };
                // Do not spend another connect timeout on the same failed address
                // just because several Sentinels still announce it.
                while attempted.insert(address.address.clone()) {
                    let link = tokio::select! {
                        result = self.open_primary(&address.address, config.clone()) => match result {
                            Ok(Some(link)) => link,
                            Ok(None) => {
                                stale_role = true;
                                break;
                            }
                            Err(error) => {
                                last_error = error;
                                break;
                            }
                        },
                        next_address = self.changed_address(&attempted) => {
                            address = next_address;
                            continue;
                        }
                    };
                    let mut state = self.state.lock().expect("Sentinel topology lock");
                    if state.primary.as_ref() != Some(&address) {
                        link.close();
                        continue 'discovery;
                    }
                    state.links.retain(|link| link.strong_count() > 0);
                    state.links.push(Arc::downgrade(&link));
                    return Ok(link);
                }
            }
            if unknown == self.nodes.sentinels.len() {
                return Err(unavailable("Redis Sentinels do not know the service name"));
            }
            if !stale_role {
                return Err(last_error);
            }
            // Step 3: let Sentinels converge, then resolve from the start.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn open_primary(
        &self,
        address: &(String, u16),
        config: AsyncConnectionConfig,
    ) -> RedisResult<Option<Arc<Link>>> {
        let primary = self.primary(address)?;
        let link = Connector::open_server(&primary, config, true).await?;
        // Sentinel client spec, step 3: never send work to a stale replica.
        let role = link
            .send(async |connection| {
                redis::cmd("ROLE")
                    .query_async::<Vec<Value>>(connection)
                    .await
            })
            .await;
        match role {
            Ok(role) if role.first() == Some(&Value::BulkString(b"master".to_vec())) => {
                Ok(Some(link))
            }
            result => {
                link.close();
                result.map(|_| None)
            }
        }
    }

    async fn changed_address(&self, attempted: &HashSet<(String, u16)>) -> Announcement {
        // A frozen primary may accept TCP but never answer HELLO. Each seed
        // polls independently so a silent one cannot delay another's announcement.
        let mut queries: FuturesUnordered<_> = (0..self.nodes.sentinels.len())
            .map(|index| async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if let Ok(Some(address)) = self.accepted_address(index).await
                        && !attempted.contains(&address.address)
                    {
                        return address;
                    }
                }
            })
            .collect();
        queries.next().await.expect("nonempty Sentinel seed list")
    }

    fn snapshot(&self) -> (u64, Option<Announcement>) {
        let state = self.state.lock().expect("Sentinel topology lock");
        (state.era, state.primary.clone())
    }

    /// Epochs prevent a lagging Sentinel or an in-flight reply from restoring
    /// an isolated old master that still answers ROLE with `master`.
    fn observe(&self, index: usize, primary: &Announcement, era: u64) -> bool {
        let mut state = self.state.lock().expect("Sentinel topology lock");
        // Replies started before a confirmed reset belong to the old era.
        if era != state.era {
            return false;
        }
        if let Some(current) = &state.primary
            && (primary.epoch < current.epoch
                || (primary.epoch == current.epoch && primary.address != current.address))
        {
            return false;
        }
        Self::publish(&mut state, index, primary);
        true
    }

    fn publish(state: &mut State, index: usize, primary: &Announcement) {
        // Any announcement at or above the current epoch restarts a pending
        // confirmation, even when it comes from discovery rather than a round.
        state.pending_reset = None;
        if state
            .primary
            .as_ref()
            .is_some_and(|current| current.address != primary.address)
        {
            // Sentinel client spec, connection pools: invalidate WAIT too.
            for old in state.links.drain(..).filter_map(|link| link.upgrade()) {
                old.close();
            }
        }
        state.primary = Some(primary.clone());
        state.preferred = index;
    }

    /// A lower epoch replaces the current one only after every monitor round
    /// for `reset_confirmation` agrees: more than half of the configured seeds
    /// reply with a lower epoch, none with an equal or higher one, and the same
    /// announcement wins throughout. A round without that condition restarts
    /// the wait, so a majority that is merely still propagating a promotion
    /// cannot restore the retired primary. Missing seeds supply no vote.
    fn confirm_reset(
        &self,
        era: u64,
        previous: &Announcement,
        replies: &[Option<Announcement>],
    ) -> Option<Announcement> {
        self.confirm_reset_at(Instant::now(), era, previous, replies)
    }

    fn confirm_reset_at(
        &self,
        now: Instant,
        era: u64,
        previous: &Announcement,
        replies: &[Option<Announcement>],
    ) -> Option<Announcement> {
        let mut state = self.state.lock().expect("Sentinel topology lock");
        // A round that moved to another announcement is never a reset round.
        if state.era != era || state.primary.as_ref() != Some(previous) {
            state.pending_reset = None;
            return None;
        }
        let known: Vec<_> = replies
            .iter()
            .enumerate()
            .filter_map(|(index, reply)| reply.as_ref().map(|reply| (index, reply)))
            .collect();
        let lower = known.len() > self.nodes.sentinels.len() / 2
            && known.iter().all(|(_, reply)| reply.epoch < previous.epoch);
        let candidate = lower
            .then(|| {
                known
                    .into_iter()
                    .max_by_key(|(_, reply)| reply.epoch)
                    .map(|(index, reply)| (index, reply.clone()))
            })
            .flatten();
        let Some((index, candidate)) = candidate else {
            state.pending_reset = None;
            return None;
        };
        let confirmed = state
            .pending_reset
            .as_ref()
            .is_some_and(|pending| pending.announcement == candidate);
        if !confirmed {
            state.pending_reset = Some(PendingReset {
                announcement: candidate,
                since: now,
            });
            return None;
        }
        let since = state
            .pending_reset
            .as_ref()
            .expect("confirmed pending reset")
            .since;
        if now.duration_since(since) < self.reset_confirmation {
            return None;
        }
        state.pending_reset = None;
        state.era += 1;
        Self::publish(&mut state, index, &candidate);
        Some(candidate)
    }

    async fn accepted_address(&self, index: usize) -> RedisResult<Option<Announcement>> {
        let (era, _) = self.snapshot();
        let Some(primary) = self.address(index).await? else {
            return Ok(None);
        };
        if self.observe(index, &primary, era) {
            return Ok(Some(primary));
        }
        // A lower epoch waits for the monitor's confirmation: discovery never
        // lowers it on its own.
        if self.snapshot().1.as_ref() == Some(&primary) {
            return Ok(Some(primary));
        }
        Err(unavailable(
            "Redis Sentinel announcement awaits a confirmed epoch reset",
        ))
    }

    async fn address(&self, index: usize) -> RedisResult<Option<Announcement>> {
        Self::query_address(
            &self.nodes.sentinels[index],
            &self.nodes.service,
            &self.discovery_config,
            self.poll_timeout,
        )
        .await
    }

    async fn query_address(
        client: &redis::Client,
        service: &str,
        config: &AsyncConnectionConfig,
        timeout: Duration,
    ) -> RedisResult<Option<Announcement>> {
        Self::poll_address(client, service, config, timeout, &mut None).await
    }

    async fn poll_address(
        client: &redis::Client,
        service: &str,
        config: &AsyncConnectionConfig,
        timeout: Duration,
        connection: &mut Option<MultiplexedConnection>,
    ) -> RedisResult<Option<Announcement>> {
        // Bound the entire poll, including a reconnect, not each phase.
        let result = tokio::time::timeout(timeout, async {
            if connection.is_none() {
                *connection = Some(
                    client
                        .get_multiplexed_async_connection_with_config(config)
                        .await?,
                );
            }
            let connection = connection.as_mut().expect("opened Sentinel connection");
            let address: Option<(String, u16)> = redis::cmd("SENTINEL")
                .arg("get-master-addr-by-name")
                .arg(service)
                .query_async(connection)
                .await?;
            let Some(address) = address else {
                return Ok(None);
            };
            let (fields, checked): (
                std::collections::HashMap<String, String>,
                Option<(String, u16)>,
            ) = redis::pipe()
                .cmd("SENTINEL")
                .arg("master")
                .arg(service)
                .cmd("SENTINEL")
                .arg("get-master-addr-by-name")
                .arg(service)
                .query_async(connection)
                .await?;
            let epoch = fields
                .get("config-epoch")
                .and_then(|value| value.parse().ok());
            // Sentinel's leader announces the promoted address while MASTER
            // can still display the old one (sentinelGetCurrentMasterAddress).
            // Bracket the epoch with discovery reads instead of using MASTER's
            // address. A promotion between those reads must be tried again.
            if checked.as_ref() != Some(&address) || epoch.is_none() {
                return Err(unavailable(
                    "Redis Sentinel returned inconsistent primary metadata",
                ));
            }
            Ok(Some(Announcement {
                address,
                epoch: epoch.expect("validated epoch"),
            }))
        })
        .await
        .unwrap_or_else(|_| Err(unavailable("Redis Sentinel poll timed out")));
        if result.is_err() {
            *connection = None;
        }
        result
    }

    fn primary(&self, (host, port): &(String, u16)) -> RedisResult<redis::Client> {
        let info = self.nodes.primary.get_connection_info().clone();
        let mut address = info.addr().clone();
        match &mut address {
            ConnectionAddr::Tcp(name, number)
            | ConnectionAddr::TcpTls {
                host: name,
                port: number,
                ..
            } => {
                *name = host.clone();
                *number = *port;
            }
            _ => {
                return Err((
                    redis::ErrorKind::InvalidClientConfig,
                    "Sentinel requires a TCP Redis connection",
                )
                    .into());
            }
        }
        let settings = info
            .redis_settings()
            .clone()
            .set_protocol(redis::ProtocolVersion::RESP3);
        redis::Client::open(info.set_addr(address).set_redis_settings(settings))
    }
}

#[cfg(test)]
mod tests;
