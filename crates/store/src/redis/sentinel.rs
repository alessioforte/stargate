//! Redis Sentinel client discovery and pool-wide primary replacement.
//! Protocol: https://redis.io/docs/latest/develop/reference/sentinel-clients/

use super::link::{Connector, Link};
use super::pool::RedisPoolConfig;
use redis::{AsyncConnectionConfig, ConnectionAddr, RedisError, RedisResult, Value};
use std::sync::{Arc, Mutex, Weak};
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
}

#[derive(Default)]
struct State {
    preferred: usize,
    generation: u64,
    primary: Option<(String, u16)>,
    links: Vec<Weak<Link>>,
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
        })
    }

    pub(super) fn db(&self) -> i64 {
        self.nodes
            .primary
            .get_connection_info()
            .redis_settings()
            .db()
    }

    pub(super) async fn open(&self, config: AsyncConnectionConfig) -> RedisResult<Arc<Link>> {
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
            let (generation, preferred) = {
                let state = self.state.lock().expect("Sentinel topology lock");
                (state.generation, state.preferred)
            };
            let mut last_error = unavailable("Redis Sentinel is unreachable");
            let mut stale_role = false;
            let mut unknown = 0;
            for offset in 0..self.nodes.sentinels.len() {
                let index = (preferred + offset) % self.nodes.sentinels.len();
                let address = self.address(index).await;
                let address = match address {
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
                // Step 1: try the last responsive Sentinel first next time.
                self.state.lock().expect("Sentinel topology lock").preferred = index;
                let primary = self.primary(&address)?;
                let link = match Connector::open_server(&primary, config.clone(), true).await {
                    Ok(link) => link,
                    Err(error) => {
                        last_error = error;
                        continue;
                    }
                };
                // Step 3: never send application work to a stale replica.
                let role = link
                    .send(async |connection| {
                        redis::cmd("ROLE")
                            .query_async::<Vec<Value>>(connection)
                            .await
                    })
                    .await;
                match role {
                    Ok(role) if role.first() == Some(&Value::BulkString(b"master".to_vec())) => {}
                    Ok(_) => {
                        link.close();
                        stale_role = true;
                        continue;
                    }
                    Err(error) => {
                        link.close();
                        last_error = error;
                        continue;
                    }
                }
                // Connection pools: close every old socket, including WAIT.
                // Closing wakes in-flight waiters; their outcome is unknown, so
                // generic commands are never resent after a lost reply.
                let mut state = self.state.lock().expect("Sentinel topology lock");
                if state.generation != generation && state.primary.as_ref() != Some(&address) {
                    link.close();
                    continue 'discovery;
                }
                if state
                    .primary
                    .as_ref()
                    .is_some_and(|current| current != &address)
                {
                    for old in state.links.drain(..).filter_map(|link| link.upgrade()) {
                        old.close();
                    }
                }
                if state.primary.as_ref() != Some(&address) {
                    state.generation += 1;
                }
                state.primary = Some(address);
                state.links.retain(|link| link.strong_count() > 0);
                state.links.push(Arc::downgrade(&link));
                return Ok(link);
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

    async fn address(&self, index: usize) -> RedisResult<Option<(String, u16)>> {
        let mut connection = self.nodes.sentinels[index]
            .get_multiplexed_async_connection_with_config(&self.discovery_config)
            .await
            .map_err(|error| {
                RedisError::from((
                    redis::ErrorKind::Io,
                    "Redis Sentinel is unreachable",
                    error.to_string(),
                ))
            })?;
        redis::cmd("SENTINEL")
            .arg("get-master-addr-by-name")
            .arg(&self.nodes.service)
            .query_async(&mut connection)
            .await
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
