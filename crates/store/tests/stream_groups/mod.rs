use std::time::Duration;
use store::{RedisStore, StoreError, StreamEntry};

pub async fn exercise(store: &RedisStore, stream: &str) -> Result<(), Box<dyn std::error::Error>> {
    let user: String = redis::cmd("ACL")
        .arg("WHOAMI")
        .query_async(&mut store.get_connection())
        .await?;
    assert_eq!(
        user, "stargate",
        "group operations must run under the restricted ACL"
    );
    let group = format!("test-{}", ulid::Ulid::generate());
    let zero = "0-0".parse()?;
    assert!(matches!(
        store.read_stream_group(stream, &group, "first", 1).await,
        Err(StoreError::NoGroup)
    ));
    assert!(matches!(
        store
            .auto_claim_stream(stream, &group, "second", Duration::ZERO, zero, 1)
            .await,
        Err(StoreError::NoGroup)
    ));
    // XACK returns zero for a missing group; reads and recovery return NOGROUP.
    assert_eq!(store.acknowledge_stream(stream, &group, &[zero]).await?, 0);
    // Published before group creation: starting at zero must still deliver it.
    store
        .xadd_batch(
            stream,
            None,
            &[StreamEntry::new(vec![("version".into(), "1".into())])],
        )
        .await?;
    store.create_stream_group(stream, &group).await?;
    store.create_stream_group(stream, &group).await?;
    let batch = store.read_stream_group(stream, &group, "first", 1).await?;
    assert_eq!(batch.len(), 1);
    assert_eq!(
        batch[0]
            .fields
            .iter()
            .find(|(key, _)| key == b"version")
            .unwrap()
            .1,
        b"1"
    );
    let recovered = store
        .auto_claim_stream(stream, &group, "second", Duration::ZERO, zero, 1)
        .await?;
    assert_eq!(recovered.messages.len(), 1);
    assert_eq!(recovered.messages[0].id, batch[0].id);
    assert!(recovered.deleted_ids.is_empty());
    assert_eq!(
        store
            .acknowledge_stream(stream, &group, &[batch[0].id])
            .await?,
        1
    );
    assert_eq!(
        store
            .acknowledge_stream(stream, &group, &[batch[0].id])
            .await?,
        0
    );
    // Drain any earlier fixture entries so an empty read is tested as well.
    loop {
        let batch = store
            .read_stream_group(stream, &group, "first", 100)
            .await?;
        if batch.is_empty() {
            break;
        }
        store
            .acknowledge_stream(
                stream,
                &group,
                &batch.iter().map(|message| message.id).collect::<Vec<_>>(),
            )
            .await?;
    }
    store
        .xadd_batch(
            stream,
            None,
            &[StreamEntry::new(vec![("version".into(), "1".into())])],
        )
        .await?;
    let batch = store.read_stream_group(stream, &group, "first", 1).await?;
    assert_eq!(batch.len(), 1);
    // Trim pending entries to exercise Redis 7+ deleted-ID replies.
    store
        .trim_stream_before(
            stream,
            store::StreamId {
                millis: u64::MAX,
                sequence: 0,
            },
        )
        .await?;
    let recovered = store
        .auto_claim_stream(stream, &group, "second", Duration::ZERO, zero, 100)
        .await?;
    assert!(recovered.messages.is_empty());
    assert_eq!(recovered.deleted_ids, vec![batch[0].id]);
    assert_eq!(recovered.next, zero);
    Ok(())
}
