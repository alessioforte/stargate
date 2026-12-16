mod error;
mod store;
mod transaction;

pub mod keys;
pub mod observe;

pub use error::{StoreError, StoreResult};
pub use store::{AtomicStore, DeserializeValue, SerializeValue, Store};
pub use transaction::Transaction;

#[cfg(feature = "memory")]
pub mod memory;
#[cfg(feature = "memory")]
pub use memory::MemoryStore;

#[cfg(feature = "redis")]
mod redis;
#[cfg(feature = "redis")]
pub use redis::RedisScript;
#[cfg(feature = "redis")]
pub use redis::RedisStore;
#[cfg(feature = "redis")]
pub use redis::StreamEntry;
#[cfg(feature = "redis")]
pub use redis::{Compression, CompressionConfig};
#[cfg(feature = "redis")]
pub use redis::{
    RedisClusterNodes, RedisPoolConfig, RedisReplicationConfig, RedisSentinelNodes,
    incompatible_connections,
};
#[cfg(feature = "redis")]
pub use redis::{RedisConnection, with_request_budget, with_revocation_retries};

#[cfg(feature = "redis")]
pub use redis::{StreamAutoClaim, StreamGroupState, StreamId, StreamMessage};
