//! Drop a reply only after the real Redis server has executed the command.

use std::time::Duration;
use store::{AtomicStore, RedisReplicationConfig, RedisStore, Store, StoreError, Transaction};
use store::{keys, with_request_budget, with_revocation_retries};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[path = "../support/loss_proxy.rs"]
mod loss_proxy;
use loss_proxy::LossProxy;

fn fixture(variable: &str) -> (LossProxy, RedisStore) {
    let client = redis::Client::open(std::env::var(variable).unwrap()).unwrap();
    let proxy = LossProxy::new(client.get_connection_info()).unwrap();
    let store = proxy.store(client.get_connection_info());
    (proxy, store)
}

fn key() -> String {
    keys::scoped(&format!("test:{}", ulid::Ulid::generate()), "state")
}

#[tokio::test]
#[ignore = "requires isolated REDIS_PREFIX_TEST_URL"]
async fn only_revocations_and_their_reads_retry_lost_replies() -> TestResult {
    let (proxy, store) = fixture("REDIS_PREFIX_TEST_URL");
    let store = store.with_key_prefix("tenant:");
    let key = key();
    store.set(&key, &1, Some(60)).await?;
    proxy.arm("GET", 1);
    assert!(
        store.get::<i32>(&key).await.is_err(),
        "ordinary reads keep their failure contract"
    );
    proxy.arm("GET", 1);
    assert_eq!(
        with_revocation_retries(store.get::<i32>(&key)).await?,
        Some(1)
    );
    assert_eq!(proxy.hits(), 1);
    proxy.arm("EXISTS", 1);
    assert!(with_revocation_retries(store.exists(&key)).await?);

    let hash = format!("{key}-index");
    store.hset(&hash, "sid", &1, Some(60)).await?;
    proxy.arm("HKEYS", 1);
    assert_eq!(
        with_revocation_retries(store.hkeys(&hash)).await?,
        vec!["sid"]
    );
    proxy.arm("HGETALL", 1);
    assert_eq!(
        with_revocation_retries(store.hgetall::<i32>(&hash)).await?["sid"],
        1
    );
    proxy.arm("HDEL", 1);
    with_revocation_retries(store.hdel(&hash, "sid")).await?;
    assert_eq!(proxy.hits(), 1);
    assert!(!store.hexists(&hash, "sid").await?);

    // GETDEL consumes state and must never inherit the read retry scope.
    proxy.arm("GETDEL", 1);
    assert!(
        with_revocation_retries(store.take::<i32>(&key))
            .await
            .is_err()
    );
    assert!(!store.exists(&key).await?);

    store.set_i64(&key, 0, Some(60)).await?;
    proxy.arm("INCRBY", 1);
    assert!(
        with_revocation_retries(store.incr_i64(&key, 1, None))
            .await
            .is_err()
    );
    assert_eq!(store.get_i64(&key).await?, Some(1));

    store.set(&key, &1, Some(60)).await?;
    // Load the CAS script before dropping an EVALSHA reply.
    assert!(store.compare_and_swap(&key, &1, &2, Some(60)).await?);
    proxy.arm("EVALSHA", 1);
    assert!(
        with_revocation_retries(store.compare_and_swap(&key, &2, &3, Some(60)))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&key).await?, Some(3));

    let conditional = Transaction::new()
        .require_equal(&key, &3)?
        .set(&key, &4, 60)?;
    proxy.arm("EVAL", 1);
    assert!(
        with_revocation_retries(store.commit_confirmed(&conditional))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&key).await?, Some(4));

    let conditional_delete = Transaction::new().require_equal(&key, &4)?.delete(&key);
    proxy.arm("EVAL", 1);
    assert!(
        with_revocation_retries(store.commit_confirmed(&conditional_delete))
            .await
            .is_err()
    );
    assert!(!store.exists(&key).await?);
    let creation = Transaction::new().set(&key, &5, 60)?;
    proxy.arm("EVAL", 1);
    assert!(
        with_revocation_retries(store.commit_confirmed(&creation))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&key).await?, Some(5));

    let generation = keys::account::login_generation("recovery-user");
    let known = keys::account::login_known("recovery-user");
    store.hset(&known, "network", &true, None).await?;
    proxy.arm("EVAL", 1);
    assert!(
        store
            .commit_confirmed(&Transaction::new().persist(&generation, &0)?)
            .await
            .is_err()
    );
    assert_eq!(
        proxy.hits(),
        1,
        "ordinary persist transactions do not opt in to retries"
    );
    assert_eq!(store.get::<i32>(&generation).await?, Some(0));
    let mut builds = 0;
    proxy.arm("EVAL", 1);
    assert!(
        store
            .commit_confirmed_rebuilt(|| {
                builds += 1;
                Transaction::new()
                    .persist(&generation, &builds)
                    .map(|transaction| transaction.delete(&known))
            })
            .await?
    );
    assert_eq!(proxy.hits(), 1);
    assert_eq!(builds, 2);
    assert_eq!(store.get::<i32>(&generation).await?, Some(2));
    assert!(!store.exists(&known).await?);
    assert!(
        store
            .commit_confirmed_rebuilt(|| Transaction::new()
                .require_equal(&generation, &2)
                .map(|transaction| transaction.delete(&generation)))
            .await
            .is_err()
    );
    assert_eq!(store.get::<i32>(&generation).await?, Some(2));
    store.delete(&generation).await?;

    proxy.arm("EVAL", 1);
    store
        .commit_confirmed_rebuilt(|| Transaction::new().set(&key, &true, 60))
        .await?;
    assert_eq!(store.get::<bool>(&key).await?, Some(true));
    proxy.arm("EVAL", 1);
    store.delete_confirmed(&key).await?;
    assert!(!store.exists(&key).await?);
    store.set(&key, &1, Some(60)).await?;
    proxy.arm("EVAL", 1);
    assert!(
        store
            .commit_confirmed(&Transaction::new().delete(&key))
            .await?
    );
    assert!(!store.exists(&key).await?);

    proxy.arm("EVAL", 3);
    assert!(store.delete_confirmed(&key).await.is_err());
    assert_eq!(proxy.hits(), 2, "only one reconnect attempt is allowed");
    proxy.arm("GET", 1);
    assert!(
        with_request_budget(
            Some(Duration::ZERO),
            with_revocation_retries(store.get::<i32>(&key))
        )
        .await
        .is_err()
    );
    assert_eq!(
        proxy.hits(),
        0,
        "an exhausted request budget prevents both attempts"
    );
    proxy.arm("GET", 2);
    proxy.delay(Duration::from_millis(40));
    let result = with_request_budget(
        Some(Duration::from_millis(60)),
        with_revocation_retries(store.get::<i32>(&key)),
    )
    .await;
    assert!(
        matches!(result, Err(StoreError::Timeout(_))),
        "reconnection must not restart the request budget: {result:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires REDIS_RECOVERY_TEST_URL with a connected, paused replica; run by the failure bench"]
async fn lost_reply_does_not_confirm_a_stale_replica() -> TestResult {
    let (proxy, store) = fixture("REDIS_RECOVERY_TEST_URL");
    let confirmed = store.clone().with_replication(RedisReplicationConfig {
        replicas: 1.try_into()?,
        timeout_ms: 50.try_into()?,
        fail_on_timeout: true,
        on_timeout: |_| {},
    })?;
    // The negative control proves that the paused replica is still connected:
    // a bare WAIT on a fresh socket counts its old offset as an acknowledgment.
    let acknowledged: u32 = redis::cmd("WAIT")
        .arg(1)
        .arg(50)
        .query_async(&mut store.get_connection())
        .await?;
    assert_eq!(
        acknowledged, 1,
        "the fixture must expose the offset-zero false confirmation"
    );
    let revoked = key();
    proxy.arm("EVAL", 1);
    assert!(matches!(
        confirmed
            .commit_confirmed_rebuilt(|| Transaction::new().set(&revoked, &true, 60))
            .await,
        Err(StoreError::ReplicationShortfall { .. })
    ));
    assert_eq!(proxy.hits(), 1);
    assert_eq!(store.get::<bool>(&revoked).await?, Some(true));
    let generation = keys::account::login_generation("replica-rebuilt-user");
    let mut builds = 0;
    proxy.arm("EVAL", 1);
    assert!(matches!(
        confirmed
            .commit_confirmed_rebuilt(|| {
                builds += 1;
                Transaction::new().persist(&generation, &builds)
            })
            .await,
        Err(StoreError::ReplicationShortfall { .. })
    ));
    assert_eq!(builds, 2);
    assert_eq!(proxy.hits(), 1);
    assert_eq!(store.get::<i32>(&generation).await?, Some(2));
    store.delete(&generation).await?;
    for transaction in [false, true] {
        let key = key();
        store.set(&key, &1, Some(60)).await?;
        let refresh = format!("{key}-refresh");
        let record = format!("{key}-session");
        store.set(&refresh, &1, Some(60)).await?;
        store.set(&record, &1, Some(60)).await?;
        proxy.arm("EVAL", 1);
        let result = if transaction {
            confirmed
                .commit_confirmed(
                    &Transaction::new()
                        .delete(&key)
                        .delete(&refresh)
                        .delete(&record),
                )
                .await
        } else {
            confirmed.delete_confirmed(&key).await
        };
        assert!(
            matches!(result, Err(StoreError::ReplicationShortfall { .. })),
            "a new socket's offset zero must not acknowledge the lost deletion: {result:?}"
        );
        assert_eq!(proxy.hits(), 1);
        assert!(!store.exists(&key).await?);
        if transaction {
            assert!(!store.exists(&refresh).await?);
            assert!(!store.exists(&record).await?);
        }
    }
    Ok(())
}
