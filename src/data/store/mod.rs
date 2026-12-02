#[cfg(feature = "memory")]
mod memory;
#[cfg(feature = "redis")]
mod redis;
#[cfg(feature = "redis")]
mod settings;

#[cfg(feature = "memory")]
pub use memory::{init, init_settings, save, use_store};
#[cfg(feature = "redis")]
pub use redis::{init, ping, save, use_store};

#[cfg(all(test, feature = "redis"))]
pub(crate) use redis::connect;
#[cfg(feature = "redis")]
pub(crate) use redis::with_security_budget;

#[cfg(feature = "memory")]
pub(crate) async fn with_security_budget<T>(
    _elapsed: std::time::Duration,
    future: impl Future<Output = T>,
) -> T {
    future.await
}

/// Bulk operations run after authentication and use the pool's timeouts.
pub(crate) async fn without_security_budget<T>(future: impl Future<Output = T>) -> T {
    #[cfg(feature = "redis")]
    {
        store::with_request_budget(None, future).await
    }
    #[cfg(feature = "memory")]
    {
        future.await
    }
}

pub(crate) async fn delete_confirmed(key: &str) -> store::StoreResult<bool> {
    #[cfg(feature = "redis")]
    {
        use_store().delete_confirmed(key).await
    }
    #[cfg(feature = "memory")]
    {
        use store::Store;
        use_store().delete(key).await
    }
}

/// Commit a transaction and wait for the configured replicas.
pub(crate) async fn commit_confirmed(transaction: &store::Transaction) -> store::StoreResult<bool> {
    #[cfg(feature = "redis")]
    {
        use_store().commit_confirmed(transaction).await
    }
    #[cfg(feature = "memory")]
    {
        use store::Store;
        use_store().commit(transaction).await
    }
}

/// Each attempt constructs a fresh, explicitly repeatable atomic write.
pub(crate) async fn commit_confirmed_rebuilt(
    build: impl FnMut() -> store::StoreResult<store::Transaction>,
) -> store::StoreResult<bool> {
    #[cfg(feature = "redis")]
    {
        use_store().commit_confirmed_rebuilt(build).await
    }
    #[cfg(feature = "memory")]
    {
        use store::Store;
        let mut build = build;
        use_store().commit(&build()?).await
    }
}

pub(crate) async fn set_confirmed<T: store::SerializeValue>(
    key: &str,
    value: &T,
    ttl: u64,
) -> store::StoreResult<()> {
    #[cfg(feature = "redis")]
    {
        use_store().set_confirmed(key, value, ttl).await
    }
    #[cfg(feature = "memory")]
    {
        use store::Store;
        use_store().set(key, value, Some(ttl)).await
    }
}

/// Revocation reads and index cleanup may reconnect once after a lost reply.
pub(crate) async fn with_revocation_retries<T>(future: impl Future<Output = T>) -> T {
    #[cfg(feature = "redis")]
    {
        store::with_revocation_retries(future).await
    }
    #[cfg(feature = "memory")]
    {
        future.await
    }
}
