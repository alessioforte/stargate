mod capacity;
mod config;
mod expiry;
#[cfg(feature = "test-support")]
pub mod faults;
#[allow(clippy::module_inception)]
mod memory;
mod persistence;
mod stats;

use std::time::{SystemTime, UNIX_EPOCH};

/// Unix time in milliseconds, the unit of every stored deadline. A clock
/// before the epoch reads as zero; a deadline that would overflow saturates.
pub(super) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

pub use config::MemoryStoreConfig;
pub use memory::MemoryStore;
pub use stats::{
    AtomicOperationStats, MemoryEfficiencyStats, MemoryStorePerformanceMetrics, OperationStats,
    StorageStats,
};
