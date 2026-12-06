//! Redis Sentinel client discovery and pool-wide primary replacement.
//! Protocol: https://redis.io/docs/latest/develop/reference/sentinel-clients/

use super::link::{Connector, Link};
use super::pool::RedisPoolConfig;
use futures_util::{StreamExt, stream::FuturesUnordered};
use redis::{AsyncConnectionConfig, ConnectionAddr, RedisError, RedisResult, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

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
    monitor: OnceLock<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct State {
    preferred: usize,
    primary: Option<Announcement>,
    links: Vec<Weak<Link>>,
}

// Polling also recovers missed announcements without a Pub/Sub reconnect loop.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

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
            monitor: OnceLock::new(),
        })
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
                let mut watchers: FuturesUnordered<_> = nodes
                    .sentinels
                    .iter()
                    .enumerate()
                    .map(|(index, client)| {
                        let weak = weak.clone();
                        let config = &config;
                        let service = &nodes.service;
                        async move {
                            let mut ticks = tokio::time::interval(POLL_INTERVAL);
                            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                            loop {
                                ticks.tick().await;
                                let primary =
                                    Self::query_address(client, service, config, timeout).await;
                                let Some(sentinel) = weak.upgrade() else {
                                    break;
                                };
                                if let Ok(Some(primary)) = primary {
                                    sentinel.observe(index, &primary);
                                }
                            }
                        }
                    })
                    .collect();
                while watchers.next().await.is_some() {}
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
                let mut index = (preferred + offset) % self.nodes.sentinels.len();
                let address = self.address(index).await;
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
                    if !self.observe(index, &address) {
                        break;
                    }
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
                        (next_index, next_address) = self.changed_address(&attempted) => {
                            index = next_index;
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

    async fn changed_address(&self, attempted: &HashSet<(String, u16)>) -> (usize, Announcement) {
        // A frozen primary may accept TCP but never answer HELLO. Each seed
        // polls independently so a silent one cannot delay another's announcement.
        let mut queries: FuturesUnordered<_> = (0..self.nodes.sentinels.len())
            .map(|index| async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if let Ok(Some(address)) = self.address(index).await
                        && !attempted.contains(&address.address)
                        && self.observe(index, &address)
                    {
                        return (index, address);
                    }
                }
            })
            .collect();
        queries.next().await.expect("nonempty Sentinel seed list")
    }

    /// Epochs prevent a lagging Sentinel or an in-flight reply from restoring
    /// an isolated old master that still answers ROLE with `master`.
    fn observe(&self, index: usize, primary: &Announcement) -> bool {
        let mut state = self.state.lock().expect("Sentinel topology lock");
        if let Some(current) = &state.primary {
            if primary.epoch < current.epoch
                || (primary.epoch == current.epoch && primary.address != current.address)
            {
                return false;
            }
            if primary.address != current.address {
                // Sentinel client spec, connection pools: invalidate WAIT too.
                for old in state.links.drain(..).filter_map(|link| link.upgrade()) {
                    old.close();
                }
            }
        }
        state.primary = Some(primary.clone());
        state.preferred = index;
        true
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
        // Bound the entire poll, not each phase.
        tokio::time::timeout(timeout, async {
            let mut connection = client
                .get_multiplexed_async_connection_with_config(config)
                .await?;
            let address: Option<(String, u16)> = redis::cmd("SENTINEL")
                .arg("get-master-addr-by-name")
                .arg(service)
                .query_async(&mut connection)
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
                .query_async(&mut connection)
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
        .map_err(|_| unavailable("Redis Sentinel poll timed out"))?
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
