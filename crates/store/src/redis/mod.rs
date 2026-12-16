mod cluster;
mod link;
mod pool;
#[allow(clippy::module_inception)]
mod redis;
mod replication;
mod scripts;
mod sentinel;
mod streams;

pub use replication::RedisReplicationConfig;
pub use streams::{StreamAutoClaim, StreamGroupState, StreamId, StreamMessage};

pub use cluster::RedisClusterNodes;
pub use link::incompatible_connections;
pub use pool::{RedisConnection, RedisPoolConfig, with_request_budget, with_revocation_retries};
pub use redis::{Compression, CompressionConfig, RedisScript, RedisStore, StreamEntry};
pub use sentinel::RedisSentinelNodes;
