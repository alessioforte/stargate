use super::cluster::{ClusterEndpoint, RedisClusterNodes};
use super::link::{Connector, Failure, Slot};
use crate::{StoreError, StoreResult};
use redis::aio::ConnectionLike;
use redis::cluster::ClusterClient;
use redis::{AsyncConnectionConfig, Cmd, Pipeline, RedisFuture, RedisResult, Value};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::time::Instant;

/// Configuration for the Redis connection pool.
///
/// The pool keeps several entries, each with its own socket to the server
/// (or, in a cluster, to every node). This enables parallel I/O across
/// sockets rather than multiplexing everything through one.
#[derive(Debug, Clone)]
pub struct RedisPoolConfig {
    /// Number of pool entries.
    ///
    /// A higher value allows more parallel I/O but consumes more file
    /// descriptors and Redis server connections.
    ///
    /// Defaults to `4`.
    pub pool_size: usize,

    /// Maximum time to wait for a command response before failing the
    /// operation. In a cluster it also bounds the retries of a command.
    /// `None` disables the timeout (a hung Redis server will hang callers
    /// indefinitely — not recommended).
    ///
    /// Defaults to 5 seconds.
    pub response_timeout: Option<Duration>,

    /// Maximum time to open a connection: TCP, TLS and authentication.
    /// `None` disables the timeout.
    ///
    /// Defaults to 5 seconds.
    pub connection_timeout: Option<Duration>,
}

impl Default for RedisPoolConfig {
    fn default() -> Self {
        Self {
            pool_size: 4,
            response_timeout: Some(Duration::from_secs(5)),
            connection_timeout: Some(Duration::from_secs(5)),
        }
    }
}

impl RedisPoolConfig {
    /// Create a new pool configuration with the given pool size and default
    /// timeouts (5s response, 5s connection).
    ///
    /// # Panics
    ///
    /// Will not panic here, but a pool size of 0 will be rejected at pool creation time.
    pub fn new(pool_size: usize) -> Self {
        Self {
            pool_size,
            ..Default::default()
        }
    }

    /// Set the per-command response timeout (`None` disables it).
    pub fn with_response_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.response_timeout = timeout;
        self
    }

    /// Set the connection-establishment timeout (`None` disables it).
    pub fn with_connection_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.connection_timeout = timeout;
        self
    }
}

tokio::task_local! {
    static REQUEST_BUDGET: Cell<Option<Duration>>;
}

/// Bound security-state operations, including connection establishment, to
/// the same request budget. Traffic limits and health checks pass `None`.
pub async fn with_request_budget<T>(
    budget: Option<Duration>,
    future: impl Future<Output = T>,
) -> T {
    REQUEST_BUDGET.scope(Cell::new(budget), future).await
}

/// Run `request` within the current request budget.
async fn within_budget<T>(request: impl Future<Output = RedisResult<T>>) -> RedisResult<T> {
    let Some(remaining) = REQUEST_BUDGET.try_with(Cell::get).ok().flatten() else {
        return request.await;
    };
    if !remaining.is_zero() {
        let started = Instant::now();
        let result = tokio::time::timeout(remaining, request).await;
        REQUEST_BUDGET.with(|budget| {
            budget.set(Some(remaining.saturating_sub(started.elapsed())));
        });
        if let Ok(result) = result {
            return result;
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "Redis request budget exhausted",
    )
    .into())
}

enum Endpoint {
    Server { connector: Connector, slot: Slot },
    Cluster(ClusterEndpoint),
}

/// A pool entry that reports application commands to the request's
/// round-trip counter. Validation is part of opening a connection.
#[derive(Clone)]
pub struct RedisConnection(Arc<Endpoint>);

impl ConnectionLike for RedisConnection {
    fn req_packed_command<'a>(&'a mut self, cmd: &'a Cmd) -> RedisFuture<'a, Value> {
        let endpoint = &*self.0;
        Box::pin(within_budget(async move {
            match endpoint {
                Endpoint::Server { connector, slot } => slot
                    .send(connector, async |connection| {
                        crate::observe::command_issued();
                        connection.req_packed_command(cmd).await
                    })
                    .await
                    .map_err(Failure::into_error),
                Endpoint::Cluster(cluster) => {
                    let mut connection = cluster.connection().await?;
                    crate::observe::command_issued();
                    connection.req_packed_command(cmd).await
                }
            }
        }))
    }

    fn req_packed_commands<'a>(
        &'a mut self,
        pipeline: &'a Pipeline,
        offset: usize,
        count: usize,
    ) -> RedisFuture<'a, Vec<Value>> {
        let endpoint = &*self.0;
        Box::pin(within_budget(async move {
            match endpoint {
                Endpoint::Server { connector, slot } => slot
                    .send(connector, async |connection| {
                        crate::observe::command_issued();
                        connection
                            .req_packed_commands(pipeline, offset, count)
                            .await
                    })
                    .await
                    .map_err(Failure::into_error),
                Endpoint::Cluster(cluster) => {
                    let mut connection = cluster.connection().await?;
                    crate::observe::command_issued();
                    connection
                        .req_packed_commands(pipeline, offset, count)
                        .await
                }
            }
        }))
    }

    fn get_db(&self) -> i64 {
        match &*self.0 {
            Endpoint::Server { connector, .. } => connector.db(),
            Endpoint::Cluster(_) => 0,
        }
    }
}

/// Where the pool connects.
#[derive(Clone)]
enum Target {
    Server(Connector),
    Cluster {
        nodes: RedisClusterNodes,
        client: ClusterClient,
        connection_timeout: Option<Duration>,
    },
}

impl Target {
    fn endpoint(&self) -> RedisConnection {
        RedisConnection(Arc::new(match self {
            Self::Server(connector) => Endpoint::Server {
                connector: connector.clone(),
                slot: Slot::default(),
            },
            Self::Cluster { client, .. } => Endpoint::Cluster(ClusterEndpoint::new(client.clone())),
        }))
    }
}

/// Round-robin pool. Connections are opened on demand and a command whose
/// reply was lost is never sent again.
#[derive(Clone)]
pub(super) struct RedisPool {
    target: Target,
    connections: Arc<[RedisConnection]>,
    next: Arc<AtomicUsize>,
}

impl RedisPool {
    pub(super) fn server(client: redis::Client, config: RedisPoolConfig) -> StoreResult<Self> {
        let settings = AsyncConnectionConfig::new()
            .set_connection_timeout(config.connection_timeout)
            .set_response_timeout(config.response_timeout);
        let info = client.get_connection_info().clone();
        let redis = info
            .redis_settings()
            .clone()
            .set_protocol(redis::ProtocolVersion::RESP3);
        let client = redis::Client::open(info.set_redis_settings(redis))?;
        Self::new(
            Target::Server(Connector::new(client, settings).with_disconnect_notifications()),
            config.pool_size,
        )
    }

    pub(super) fn cluster(nodes: RedisClusterNodes, config: RedisPoolConfig) -> StoreResult<Self> {
        let client = nodes
            .client(config.connection_timeout, config.response_timeout)
            .map_err(|error| {
                StoreError::InvalidInput(format!("Invalid Redis Cluster nodes: {error}"))
            })?;
        Self::new(
            Target::Cluster {
                nodes,
                client,
                connection_timeout: config.connection_timeout,
            },
            config.pool_size,
        )
    }

    fn new(target: Target, size: usize) -> StoreResult<Self> {
        if size == 0 {
            return Err(StoreError::InvalidInput(
                "Pool size must be at least 1".into(),
            ));
        }
        let connections = (0..size).map(|_| target.endpoint()).collect();
        Ok(Self {
            target,
            connections,
            next: Arc::default(),
        })
    }

    pub(super) fn get(&self) -> RedisConnection {
        self.connections[self.next.fetch_add(1, Ordering::Relaxed) % self.size()].clone()
    }

    /// A separate entry, so a blocking `WAIT` holds none of the pool's sockets.
    pub(super) fn replication_connection(&self, timeout: Duration) -> StoreResult<RedisConnection> {
        // Leave time to receive the WAIT reply after the server's timeout.
        let response_timeout = timeout + Duration::from_secs(5);
        let target = match &self.target {
            Target::Server(connector) => {
                Target::Server(connector.with_response_timeout(response_timeout))
            }
            Target::Cluster {
                nodes,
                connection_timeout,
                ..
            } => Target::Cluster {
                client: nodes
                    .client(*connection_timeout, Some(response_timeout))
                    .map_err(|error| {
                        StoreError::InvalidInput(format!("Invalid Redis Cluster nodes: {error}"))
                    })?,
                nodes: nodes.clone(),
                connection_timeout: *connection_timeout,
            },
        };
        Ok(target.endpoint())
    }

    pub(super) fn size(&self) -> usize {
        self.connections.len()
    }
}
