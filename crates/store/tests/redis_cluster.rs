#![cfg(feature = "redis")]

//! Store operations through the production Redis Cluster client.
//!
//! The client routes every command to the master of its slot. Every key of
//! one entity shares the tag, so an operation that works on a single instance
//! must work here without `CROSSSLOT` or `non local key` errors.

mod stream_groups;
mod transactions;

use redis::IntoConnectionInfo;
use std::num::NonZeroU32;
use store::{
    AtomicStore, RedisClusterNodes, RedisPoolConfig, RedisReplicationConfig, RedisStore, Store,
    StreamEntry, Transaction, keys,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PREFIX: &str = "tenant:";

/// `REDIS_CLUSTER_NODES` lists seed URLs, comma-separated.
fn cluster(config: RedisPoolConfig) -> Result<RedisStore, Box<dyn std::error::Error>> {
    let nodes = std::env::var("REDIS_CLUSTER_NODES")?
        .split(',')
        .map(IntoConnectionInfo::into_connection_info)
        .collect::<Result<Vec<_>, _>>()?;
    let nodes = RedisClusterNodes {
        nodes,
        root_cert: None,
    };
    Ok(RedisStore::with_cluster(nodes, config)?.with_key_prefix(PREFIX))
}

fn test_tag() -> String {
    format!("test:{}", ulid::Ulid::generate())
}

#[tokio::test]
#[ignore = "requires a Redis Cluster in REDIS_CLUSTER_NODES"]
async fn every_state_operation_reaches_the_owner_of_its_slot() -> TestResult {
    let store = cluster(RedisPoolConfig::default())?;
    store.ping().await?;
    let tag = test_tag();
    let alt_tag = loop {
        let candidate = test_tag();
        let route = |tag: &str| {
            redis::cluster_routing::Route::with_key(
                keys::scoped(tag, "batch"),
                redis::cluster_routing::SlotAddr::Master,
            )
        };
        if route(&tag) != route(&candidate) {
            break candidate;
        }
    };
    let key = |name: &str| keys::scoped(&tag, name);

    let value = key("value");
    store.set(&value, &"first", Some(60)).await?;
    assert_eq!(store.get::<String>(&value).await?.as_deref(), Some("first"));
    assert!(store.exists(&value).await?);
    assert!(!store.set_if_absent(&value, &"other", None).await?);
    assert!(
        store
            .compare_and_swap(&value, &"first", &"second", Some(60))
            .await?
    );
    assert_eq!(
        store.take::<String>(&value).await?.as_deref(),
        Some("second")
    );

    let guarded = key("revoked");
    store.set(&value, &"subject", Some(60)).await?;
    assert_eq!(
        store
            .get_unless::<String>(&value, &guarded)
            .await?
            .as_deref(),
        Some("subject")
    );
    store
        .commit(&store::Transaction::new().set(&guarded, &true, 60)?)
        .await?;
    assert!(
        store
            .get_unless::<String>(&value, &guarded)
            .await?
            .is_none()
    );
    store.delete(&guarded).await?;
    assert!(
        store
            .get_unless::<String>(&value, &guarded)
            .await?
            .is_some()
    );
    assert!(matches!(
        store
            .get_unless::<String>(&value, &keys::scoped("other-slot", "guard"))
            .await,
        Err(store::StoreError::InvalidInput(_))
    ));

    let hash = key("hash");
    assert!(store.hset(&hash, "field", &42, Some(60)).await?);
    assert_eq!(store.hget::<i32>(&hash, "field").await?, Some(42));
    assert_eq!(store.hgetall::<i32>(&hash).await?["field"], 42);
    assert!(store.hset(&hash, "persistent", &7, None).await?);
    assert!(store.hdel(&hash, "field").await?);

    let integer = key("integer");
    store.set_i64(&integer, 10, None).await?;
    assert_eq!(store.incr_i64(&integer, 2, None).await?, Some(12));
    assert_eq!(store.decr_i64(&integer, 1, Some(60)).await?, Some(11));
    assert!(
        store
            .compare_and_swap_i64(&integer, 11, 99, Some(60))
            .await?
    );

    // Two tags are two slots, usually on two masters: the store splits each
    // batch by slot.
    let batch = key("batch");
    let alt_batch = keys::scoped(&alt_tag, "batch");
    store
        .batch_set(&[
            (batch.as_str(), &1, None),
            (alt_batch.as_str(), &2, Some(60)),
        ])
        .await?;
    assert_eq!(
        store
            .batch_get::<i32>(&[&batch, &alt_batch, &key("missing")])
            .await?,
        vec![Some(1), Some(2), None]
    );
    assert_eq!(
        store.batch_exists(&[&batch, &alt_batch]).await?,
        vec![true, true]
    );

    // Without that split, a pipeline or a script over two slots is rejected.
    let physical = |key: &str| format!("{PREFIX}{key}");
    let mut connection = store.get_connection();
    let mut crossing = redis::pipe();
    crossing
        .exists(physical(&batch))
        .exists(physical(&alt_batch));
    let error = crossing
        .query_async::<Vec<bool>>(&mut connection)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.to_ascii_lowercase().contains("cross"), "{error}");
    let error = redis::cmd("EVAL")
        .arg("return 1")
        .arg(2)
        .arg(physical(&batch))
        .arg(physical(&alt_batch))
        .query_async::<i64>(&mut connection)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.to_ascii_lowercase().contains("crossslot"), "{error}");

    assert_eq!(
        store.batch_delete(&[&batch, &alt_batch]).await?,
        vec![true, true]
    );
    assert!(store.delete(&integer).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a Redis Cluster in REDIS_CLUSTER_NODES"]
async fn transactions_and_confirmed_writes_follow_their_slot() -> TestResult {
    let store = cluster(RedisPoolConfig::default())?;
    // Every master of the test cluster has one replica.
    let confirmed =
        cluster(RedisPoolConfig::default())?.with_replication(RedisReplicationConfig {
            replicas: NonZeroU32::MIN,
            timeout_ms: NonZeroU32::new(5000).unwrap(),
            fail_on_timeout: true,
            on_timeout: |_| {},
        })?;
    for _ in 0..4 {
        transactions::exercise(&store, &test_tag(), &confirmed).await?;
    }
    let revoked = keys::scoped(&test_tag(), "revoked");
    confirmed
        .commit_confirmed_rebuilt(|| Transaction::new().set(&revoked, &true, 60))
        .await?;
    assert!(confirmed.delete_confirmed(&revoked).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a Redis Cluster in REDIS_CLUSTER_NODES"]
async fn the_audit_stream_is_one_key() -> TestResult {
    let store = cluster(RedisPoolConfig::new(1))?;
    let stream = "audit.raw";
    let entry = StreamEntry::new(vec![("payload".into(), "{}".into())]);
    store
        .xadd_batch(stream, Some(1000), &[entry.clone(), entry])
        .await?;
    assert!(store.stream_length(stream).await? >= 2);
    let zero = "0-0".parse()?;
    assert!(store.first_stream_id_after(stream, zero).await?.is_some());
    assert_eq!(store.stream_groups(stream, &[]).await?, Some(Vec::new()));
    assert_eq!(store.trim_stream_before(stream, zero).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a Redis Cluster in REDIS_CLUSTER_NODES"]
async fn archive_stream_consumer_groups() -> TestResult {
    let store = cluster(RedisPoolConfig::default())?;
    stream_groups::exercise(&store, "audit.acks.stargate").await
}
