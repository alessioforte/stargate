//! Redis Cluster: the redis-rs cluster client routes commands by slot and
//! follows `MOVED`, `ASK`, `TRYAGAIN`, `CLUSTERDOWN` and `READONLY`. Its node
//! connections are [`Slot`]s, so a command is resent only when it never left
//! the client or the server refused it.

use super::link::{Connector, Failure, Slot};
use redis::aio::ConnectionLike;
use redis::cluster::{ClusterClient, ClusterClientBuilder};
use redis::cluster_async::{ClusterConnection, Connect};
use redis::{
    AsyncConnectionConfig, Cmd, ConnectionInfo, ErrorKind, IntoConnectionInfo, Pipeline,
    RedisError, RedisFuture, RedisResult, TlsCertificates, Value,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;

/// Bounds, in milliseconds, of the jittered wait before the cluster client
/// sends a refused command again. They fit request budgets of a few hundred
/// milliseconds: the redis-rs default waits at least 1.28 s.
const MIN_RETRY_WAIT_MS: u64 = 10;
const MAX_RETRY_WAIT_MS: u64 = 250;

/// The seed nodes of a Redis Cluster. Each node carries the credentials;
/// `root_cert` replaces the public TLS roots for `rediss://` nodes.
#[derive(Clone)]
pub struct RedisClusterNodes {
    pub nodes: Vec<ConnectionInfo>,
    pub root_cert: Option<Vec<u8>>,
}

impl RedisClusterNodes {
    /// Use the response timeout for the whole request, retries included.
    pub(super) fn client(
        &self,
        connection_timeout: Option<Duration>,
        response_timeout: Option<Duration>,
    ) -> RedisResult<ClusterClient> {
        let mut builder = ClusterClientBuilder::new(self.nodes.clone())
            .use_protocol(redis::ProtocolVersion::RESP3)
            .min_retry_wait(MIN_RETRY_WAIT_MS)
            .max_retry_wait(MAX_RETRY_WAIT_MS);
        if let Some(timeout) = connection_timeout {
            builder = builder.connection_timeout(timeout);
        }
        if let Some(timeout) = response_timeout {
            builder = builder.response_timeout(timeout);
        }
        if let Some(root_cert) = &self.root_cert {
            builder = builder.certs(TlsCertificates {
                client_tls: None,
                root_cert: Some(root_cert.clone()),
            });
        }
        builder.build()
    }
}

/// One pool entry: a cluster connection, with one socket per node, opened on
/// first use. It discovers the topology from the seeds and keeps following it.
pub(super) struct ClusterEndpoint {
    client: ClusterClient,
    connection: OnceCell<ClusterConnection<NodeConnection>>,
}

impl ClusterEndpoint {
    pub(super) fn new(client: ClusterClient) -> Self {
        Self {
            client,
            connection: OnceCell::new(),
        }
    }

    pub(super) async fn connection(&self) -> RedisResult<ClusterConnection<NodeConnection>> {
        self.connection
            .get_or_try_init(|| self.client.get_async_generic_connection::<NodeConnection>())
            .await
            .cloned()
    }
}

/// A node socket for the cluster client.
#[derive(Clone)]
pub(super) struct NodeConnection {
    connector: Arc<Connector>,
    slot: Arc<Slot>,
}

/// Classify a failure for the cluster client's retry policy.
fn for_cluster(failure: Failure) -> RedisError {
    match failure {
        Failure::Unsent(error) if error.kind() == ErrorKind::InvalidClientConfig => error,
        // Marks the node for reconnection and routes the command again,
        // possibly to a promoted replica.
        Failure::Unsent(error) => {
            std::io::Error::new(std::io::ErrorKind::NotConnected, error).into()
        }
        // The client would resend it on a new socket: a limiter charge or a
        // compare-and-set must not run twice.
        Failure::Unanswered(error) if error.is_io_error() => RedisError::from((
            ErrorKind::Client,
            "Redis connection failed after the command was sent; it is not resent",
            error.to_string(),
        )),
        // A server reply (MOVED, READONLY, TRYAGAIN, ...) means it refused
        // this command, so retain its redirect/retry classification.
        Failure::Unanswered(error) => error,
    }
}

impl ConnectionLike for NodeConnection {
    fn req_packed_command<'a>(&'a mut self, cmd: &'a Cmd) -> RedisFuture<'a, Value> {
        Box::pin(async move {
            self.slot
                .send(&self.connector, async |connection| {
                    connection.req_packed_command(cmd).await
                })
                .await
                .map_err(for_cluster)
        })
    }

    fn req_packed_commands<'a>(
        &'a mut self,
        pipeline: &'a Pipeline,
        offset: usize,
        count: usize,
    ) -> RedisFuture<'a, Vec<Value>> {
        Box::pin(async move {
            self.slot
                .send(&self.connector, async |connection| {
                    connection
                        .req_packed_commands(pipeline, offset, count)
                        .await
                })
                .await
                .map_err(for_cluster)
        })
    }

    fn get_db(&self) -> i64 {
        self.connector.db()
    }
}

impl Connect for NodeConnection {
    /// `config` carries the cluster's connection and response timeouts.
    fn connect_with_config<'a, T>(info: T, config: AsyncConnectionConfig) -> RedisFuture<'a, Self>
    where
        T: IntoConnectionInfo + Send + 'a,
    {
        Box::pin(async move {
            let info = info.into_connection_info()?;
            let node = Self {
                connector: Arc::new(Connector::new(redis::Client::open(info)?, config)),
                slot: Arc::default(),
            };
            node.slot.open(&node.connector).await?;
            Ok(node)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::RetryMethod;

    #[test]
    fn only_unsent_commands_are_routed_again() {
        let closed = || RedisError::from(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        let timed_out = RedisError::from(std::io::Error::from(std::io::ErrorKind::TimedOut));
        assert!(matches!(
            for_cluster(Failure::Unsent(timed_out.clone())).retry_method(),
            RetryMethod::Reconnect
        ));
        for error in [closed(), timed_out] {
            assert!(matches!(
                for_cluster(Failure::Unanswered(error)).retry_method(),
                RetryMethod::NoRetry
            ));
        }
        for (reply, method) in [
            ("MOVED 42 127.0.0.1:6380", RetryMethod::MovedRedirect),
            ("ASK 42 127.0.0.1:6380", RetryMethod::AskRedirect),
            ("READONLY replica", RetryMethod::RefreshSlotsAndRetry),
            ("TRYAGAIN resharding", RetryMethod::WaitAndRetry),
            ("CLUSTERDOWN unavailable", RetryMethod::WaitAndRetry),
        ] {
            let error = redis::parse_redis_value(format!("-{reply}\r\n").as_bytes())
                .unwrap()
                .extract_error()
                .unwrap_err();
            assert_eq!(
                std::mem::discriminant(&for_cluster(Failure::Unanswered(error)).retry_method()),
                std::mem::discriminant(&method)
            );
        }
        let incompatible = RedisError::from((ErrorKind::InvalidClientConfig, "HEXPIRE"));
        assert!(matches!(
            for_cluster(Failure::Unsent(incompatible)).retry_method(),
            RetryMethod::NoRetry
        ));
    }
}
