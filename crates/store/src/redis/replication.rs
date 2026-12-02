use super::pool::{RedisConnection, with_request_budget};
use crate::{StoreError, StoreResult};
use redis::{FromRedisValue, Pipeline};

/// Confirm critical writes on replicas before returning to the caller.
#[derive(Clone, Debug)]
pub struct RedisReplicationConfig {
    pub replicas: std::num::NonZeroU32,
    pub timeout_ms: std::num::NonZeroU32,
    pub fail_on_timeout: bool,
    pub on_timeout: fn(bool),
}

#[derive(Clone)]
pub(super) struct Replication {
    // WAIT blocks a Redis socket. Keep ordinary reads and traffic checks on
    // the regular pool while a replica catches up.
    connection: RedisConnection,
    config: RedisReplicationConfig,
}

impl Replication {
    pub(super) fn new(connection: RedisConnection, config: RedisReplicationConfig) -> Self {
        Self { connection, config }
    }

    pub(super) async fn confirm<T: FromRedisValue>(
        &self,
        mut writes: Pipeline,
        retry: bool,
    ) -> StoreResult<T> {
        self.append_wait(&mut writes);
        let mut connection = self.connection.clone();
        if retry {
            connection = connection.retry_idempotent();
        }
        let (result, acknowledged): (T, u32) =
            with_request_budget(None, writes.query_async(&mut connection)).await?;
        self.checked(result, acknowledged)
    }

    pub(super) async fn confirm_rebuilt<T: FromRedisValue>(
        &self,
        mut build: impl FnMut() -> StoreResult<Pipeline>,
    ) -> StoreResult<T> {
        let (result, acknowledged): (T, u32) = with_request_budget(
            None,
            self.connection.query_rebuilt(|| {
                let mut writes = build()?;
                self.append_wait(&mut writes);
                Ok(writes)
            }),
        )
        .await?;
        self.checked(result, acknowledged)
    }

    fn append_wait(&self, writes: &mut Pipeline) {
        // A plain pipeline binds the atomic write and WAIT to the same socket.
        writes
            .cmd("WAIT")
            .arg(self.config.replicas.get())
            .arg(self.config.timeout_ms.get());
    }

    fn checked<T>(&self, result: T, acknowledged: u32) -> StoreResult<T> {
        let config = &self.config;
        if acknowledged < config.replicas.get() {
            let fail = config.fail_on_timeout;
            (config.on_timeout)(fail);
            tracing::warn!(
                acknowledged,
                required = config.replicas.get(),
                fail,
                "Redis write replication timed out"
            );
            if fail {
                return Err(StoreError::ReplicationShortfall {
                    acknowledged,
                    required: config.replicas.get(),
                });
            }
        }
        Ok(result)
    }
}
