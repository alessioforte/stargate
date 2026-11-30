#![cfg(feature = "redis")]

//! Lua limiters through the production Redis Cluster client.
//!
//! Every script declares all the keys it touches, and those keys carry the
//! entity hash tag, so the master of that slot accepts them. A derived key
//! inside a script would fail here with `non local key`; two cross-slot keys
//! with `CROSSSLOT`.

use lim::{
    CachedClock,
    strategies::{
        RateLimit,
        gcra::{Gcra, Quota},
        quota_tracker::{QuotaTracker, ShortWindow},
        token_bucket::{TokenBucket, TokenBucketConfig},
    },
};
use redis::IntoConnectionInfo;
use std::{sync::Arc, time::Duration};
use store::{RedisClusterNodes, RedisPoolConfig, Store};

#[tokio::test]
#[ignore = "requires a Redis Cluster in REDIS_CLUSTER_NODES"]
async fn all_lua_limiters_keep_their_keys_in_the_entity_slot()
-> Result<(), Box<dyn std::error::Error>> {
    let nodes = std::env::var("REDIS_CLUSTER_NODES")?
        .split(',')
        .map(IntoConnectionInfo::into_connection_info)
        .collect::<Result<Vec<_>, _>>()?;
    let nodes = RedisClusterNodes {
        nodes,
        root_cert: None,
    };
    let store = Arc::new(
        store::RedisStore::with_cluster(nodes, RedisPoolConfig::default())?
            .with_key_prefix("tenant:"),
    );
    let tag = format!("test:{}", ulid::Ulid::generate());
    let clock = CachedClock::new();
    let gcra = Gcra::new(
        store.clone(),
        clock.clone(),
        Quota::per_duration(1, Duration::from_secs(3600)),
    );
    let token = TokenBucket::new(store.clone(), clock.clone(), TokenBucketConfig::new(1, 0));
    let quota = QuotaTracker::new(store.clone(), clock, 1, ShortWindow::Hour);
    for (name, limiter) in [
        ("gcra", &gcra as &dyn RateLimit),
        ("token", &token as &dyn RateLimit),
        ("quota", &quota as &dyn RateLimit),
    ] {
        let key = store::keys::scoped(&tag, name);
        assert!(limiter.check(&key, 1).await?.allowed, "{name}");
        assert!(!limiter.check(&key, 1).await?.allowed, "{name}");
    }

    // A denied request over a cost larger than the limit must not create the
    // bucket: a key without a TTL would live forever.
    let denied = store::keys::scoped(&tag, "quota-denied");
    assert!(!quota.check(&denied, 2).await?.allowed);
    assert!(!store.exists(&denied).await?);
    Ok(())
}
