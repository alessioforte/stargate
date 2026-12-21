use super::relay::{ArchiveCycle, RelayConfig, prune, relay_checked_once};
use super::status::{AuditStatus, PauseReason};
use db::ent::{
    ArchiveAcknowledgement, ArchiveOutcome, CredentialType, OutboxEventRow, OutboxStatus, Profile,
    TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
};
use db::{DbStore, Timestamp, service::Service};
use redis::aio::MultiplexedConnection;
use serde_json::Value;
use std::time::Duration;
use store::{RedisStore, StreamEntry, StreamId};

const ARCHIVE_GROUP: &str = "archive";
const CONFIRMATION_STREAM: &str = "audit.acks.stargate";
const TIMEOUT: Duration = Duration::from_millis(1100);

#[derive(Default)]
struct Replica {
    status: AuditStatus,
    archive: ArchiveCycle,
}

struct Fixture {
    svc: Service,
    store: RedisStore,
    redis: MultiplexedConnection,
    config: RelayConfig,
}

impl Fixture {
    async fn new(protected: bool) -> anyhow::Result<Self> {
        let database = std::env::var("AUDIT_RELAY_TEST_DATABASE_URL")?;
        let url = std::env::var("AUDIT_RELAY_TEST_REDIS_URL")?;
        let svc = db::service::init(&database).await?;
        svc.migrate().await?;
        let store = RedisStore::new(&url).await?;
        let redis = redis::Client::open(url)?
            .get_multiplexed_async_connection()
            .await?;
        let config = RelayConfig::from_lookup(|name| {
            Ok(match name {
                "AUDIT_ACK_STREAM" => Some(CONFIRMATION_STREAM),
                "AUDIT_ACK_TIMEOUT_SECS" | "AUDIT_ACK_BACKOFF_MAX_SECS" => Some("1"),
                "AUDIT_RELAY_INTERVAL_MS" => Some("100"),
                "AUDIT_RELAY_BATCH" => Some("50"),
                "AUDIT_PUBLISH_MAX_ATTEMPTS" => Some("2"),
                "AUDIT_STREAM_CONSUMER_GROUPS" if protected => Some(ARCHIVE_GROUP),
                _ => None,
            }
            .map(str::to_owned))
        })?;
        let fixture = Self {
            svc,
            store,
            redis,
            config,
        };
        if protected {
            fixture.create_archive_group().await?;
        }
        Ok(fixture)
    }

    async fn create_archive_group(&self) -> anyhow::Result<()> {
        self.store
            .create_stream_group(&self.config.stream, ARCHIVE_GROUP)
            .await?;
        Ok(())
    }

    async fn event(&self) -> anyhow::Result<String> {
        let email = format!(
            "{}@example.com",
            ulid::Ulid::generate().to_string().to_ascii_lowercase()
        );
        self.svc
            .create_user(
                Profile::new(email.clone(), email),
                CredentialType::Password,
                "test-password-hash",
                None,
                TrustedAuditContext::admin_control_plane(
                    TrustedAdminActor::admin("01JZ000000000000000000000A"),
                    TrustedAuditRequest::from_http(
                        ulid::Ulid::generate().to_string(),
                        None,
                        None,
                        None,
                    ),
                ),
            )
            .await?;
        let rows = self
            .svc
            .query_outbox_events(&Default::default(), 1, 0)
            .await?;
        Ok(rows[0].event_id.clone())
    }

    async fn row(&self, id: &str) -> anyhow::Result<OutboxEventRow> {
        self.svc
            .get_outbox_event_by_id(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing outbox event {id}"))
    }

    async fn cycle(&self, replica: &mut Replica) -> anyhow::Result<Option<usize>> {
        relay_checked_once(
            &self.svc,
            &self.store,
            &self.config,
            &mut replica.status,
            &mut replica.archive,
        )
        .await
    }

    async fn raw(&self) -> anyhow::Result<Vec<(StreamId, String)>> {
        type Entries = Vec<(String, Vec<(String, String)>)>;
        let entries: Entries = redis::cmd("XRANGE")
            .arg(&self.config.stream)
            .arg("-")
            .arg("+")
            .query_async(&mut self.redis.clone())
            .await?;
        entries
            .into_iter()
            .map(|(id, fields)| {
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].0, "payload");
                Ok((id.parse()?, fields.into_iter().next().unwrap().1))
            })
            .collect()
    }

    async fn consume_raw(&self, count: usize) -> anyhow::Result<Vec<(StreamId, String)>> {
        self.store
            .read_stream_group(&self.config.stream, ARCHIVE_GROUP, "writer", count)
            .await?
            .into_iter()
            .map(|message| {
                let [(field, payload)] = message.fields.as_slice() else {
                    panic!("expected only a payload field")
                };
                assert_eq!(field, b"payload");
                let payload: Value = serde_json::from_slice(payload)?;
                Ok((message.id, payload["event_id"].as_str().unwrap().to_owned()))
            })
            .collect()
    }

    async fn confirm_raw(
        &self,
        entries: &[(StreamId, String)],
        outcome: &str,
    ) -> anyhow::Result<()> {
        let acknowledgements: Vec<_> = entries
            .iter()
            .map(|(_, id)| ack(id, outcome, None))
            .collect();
        self.store
            .xadd_batch(CONFIRMATION_STREAM, None, &acknowledgements)
            .await?;
        let ids: Vec<_> = entries.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            self.store
                .acknowledge_stream(&self.config.stream, ARCHIVE_GROUP, &ids)
                .await?,
            ids.len() as u64
        );
        Ok(())
    }

    async fn confirm(&self, id: &str, outcome: &str, reason: Option<&str>) -> anyhow::Result<()> {
        self.store
            .xadd_batch(CONFIRMATION_STREAM, None, &[ack(id, outcome, reason)])
            .await?;
        Ok(())
    }

    async fn delete(&self, key: &str) -> anyhow::Result<()> {
        redis::cmd("DEL")
            .arg(key)
            .query_async::<u64>(&mut self.redis.clone())
            .await?;
        Ok(())
    }

    /// A reachable database without the outbox: every outbox query fails.
    async fn database_without_outbox(&self) -> anyhow::Result<Service> {
        let options = std::env::var("AUDIT_RELAY_TEST_DATABASE_URL")?
            .parse::<db::PgConnectOptions>()?
            .options([("search_path", "pg_catalog")]);
        db::service::init_with_options(options).await
    }

    async fn pending_acknowledgements(&self) -> anyhow::Result<u64> {
        let settings = self.config.archive.as_ref().unwrap();
        let groups = self
            .store
            .stream_groups(&settings.stream, std::slice::from_ref(&settings.group))
            .await?
            .unwrap();
        Ok(groups[0].pending)
    }
}

fn ack(id: &str, outcome: &str, reason: Option<&str>) -> StreamEntry {
    let mut fields = vec![
        ("version".into(), "1".into()),
        ("event_id".into(), id.into()),
        ("outcome".into(), outcome.into()),
        ("acked_at".into(), Timestamp::now().to_string()),
    ];
    if let Some(reason) = reason {
        fields.push(("reason".into(), reason.into()));
    }
    StreamEntry::new(fields)
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn outcomes_and_lost_acknowledgements() -> anyhow::Result<()> {
    let mut fixture = Fixture::new(false).await?;
    fixture.config.idle = Duration::from_secs(1);
    fixture.config.archive.as_mut().unwrap().republish_batch = 1;
    let mut replica = Replica::default();
    let stored = fixture.event().await?;
    let duplicate = fixture.event().await?;
    let rejected = fixture.event().await?;
    let lost = fixture.event().await?;
    let second_lost = fixture.event().await?;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(5));
    let lost_payload = fixture.row(&lost).await?.payload;
    assert_eq!(fixture.row(&lost).await?.publish_attempts, 1);

    fixture.confirm(&stored, "stored", None).await?;
    fixture.confirm(&duplicate, "duplicate", None).await?;
    fixture
        .confirm(&rejected, "dead_lettered", Some(&"new_reason".repeat(20)))
        .await?;
    let mut wrong_version = ack(&lost, "stored", None);
    wrong_version.fields[0].1 = "2".into();
    fixture
        .store
        .xadd_batch(CONFIRMATION_STREAM, None, &[wrong_version])
        .await?;
    fixture
        .confirm(&ulid::Ulid::generate().to_string(), "stored", None)
        .await?;
    let _: String = redis::cmd("XADD")
        .arg(CONFIRMATION_STREAM)
        .arg("*")
        .arg("event_id")
        .arg(&lost)
        .arg("version")
        .arg("1")
        .arg("outcome")
        .arg("stored")
        .arg(&[0xffu8][..])
        .arg("invalid field name")
        .query_async(&mut fixture.redis.clone())
        .await?;

    tokio::time::sleep(TIMEOUT).await;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(0));
    assert_eq!(
        fixture.row(&stored).await?.ack_outcome,
        Some(ArchiveOutcome::Stored)
    );
    assert_eq!(
        fixture.row(&duplicate).await?.ack_outcome,
        Some(ArchiveOutcome::Duplicate)
    );
    let rejected_row = fixture.row(&rejected).await?;
    assert_eq!(rejected_row.status(), OutboxStatus::DeadLettered);
    assert_eq!(rejected_row.ack_reason.unwrap().len(), 128);
    assert_eq!(fixture.row(&lost).await?.publish_attempts, 2);
    assert_eq!(fixture.row(&lost).await?.status(), OutboxStatus::Published);
    assert_eq!(
        fixture
            .raw()
            .await?
            .iter()
            .filter(|(_, payload)| payload == &lost_payload)
            .count(),
        2
    );

    fixture.cycle(&mut replica).await?;
    assert_eq!(fixture.row(&second_lost).await?.publish_attempts, 1);
    assert_eq!(fixture.raw().await?.len(), 6);

    tokio::time::sleep(TIMEOUT).await;
    fixture.cycle(&mut replica).await?;
    assert_eq!(fixture.raw().await?.len(), 7);
    assert_eq!(fixture.row(&second_lost).await?.publish_attempts, 2);
    fixture.confirm(&lost, "duplicate", None).await?;
    fixture.confirm(&second_lost, "duplicate", None).await?;
    fixture.cycle(&mut replica).await?;
    assert_eq!(fixture.row(&lost).await?.status(), OutboxStatus::Archived);
    assert_eq!(
        fixture.row(&second_lost).await?.status(),
        OutboxStatus::Archived
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn waits_for_queued_events_and_recovers_after_stream_loss() -> anyhow::Result<()> {
    let fixture = Fixture::new(true).await?;
    let mut replica = Replica::default();
    let first = fixture.event().await?;
    let second = fixture.event().await?;
    fixture.cycle(&mut replica).await?;
    let pending = fixture.consume_raw(1).await?;
    assert_eq!(pending.len(), 1);

    for _ in 0..2 {
        tokio::time::sleep(TIMEOUT).await;
        fixture.cycle(&mut replica).await?;
        assert_eq!(fixture.raw().await?.len(), 2);
        for id in [&first, &second] {
            assert_eq!(fixture.row(id).await?.publish_attempts, 1);
        }
    }

    fixture.delete(&fixture.config.stream).await?;
    fixture.delete(CONFIRMATION_STREAM).await?;
    assert_eq!(fixture.cycle(&mut replica).await?, None);
    assert_eq!(replica.status.pause_reason, Some(PauseReason::GroupMissing));
    fixture.create_archive_group().await?;
    fixture.cycle(&mut replica).await?;
    assert!(fixture.raw().await?.is_empty());
    tokio::time::sleep(TIMEOUT).await;
    fixture.cycle(&mut replica).await?;
    let recovered = fixture.consume_raw(10).await?;
    assert_eq!(recovered.len(), 2);
    fixture.confirm_raw(&recovered, "stored").await?;
    fixture.cycle(&mut replica).await?;
    for id in [&first, &second] {
        assert_eq!(fixture.row(id).await?.status(), OutboxStatus::Archived);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn concurrent_relays_drain_archive_backlog_without_resending() -> anyhow::Result<()> {
    let fixture = Fixture::new(true).await?;
    let mut first = Replica::default();
    let mut second = Replica::default();
    for _ in 0..450 {
        fixture.event().await?;
    }
    for _ in 0..5 {
        let (one, two) = tokio::try_join!(fixture.cycle(&mut first), fixture.cycle(&mut second))?;
        assert!(one.is_some() && two.is_some());
    }
    assert_eq!(fixture.raw().await?.len(), 450);
    tokio::time::sleep(TIMEOUT).await;
    tokio::try_join!(fixture.cycle(&mut first), fixture.cycle(&mut second))?;

    let mut entries = Vec::new();
    loop {
        let batch = fixture.consume_raw(50).await?;
        if batch.is_empty() {
            break;
        }
        fixture.confirm_raw(&batch, "stored").await?;
        entries.extend(batch);
    }
    assert_eq!(entries.len(), 450);
    let config = fixture.config.archive.as_ref().unwrap();
    let claimed = fixture
        .store
        .read_stream_group(&config.stream, &config.group, "interrupted", 50)
        .await?;
    assert_eq!(claimed.len(), 50);

    // Keep an acknowledgement in a stopped replica's PEL and its SQL row
    // locked while the active replicas are reading the backlog.
    let locked = fixture
        .svc
        .claim_outbox_republish(450, &config.policy, None)
        .await?;
    assert_eq!(locked.rows().len(), 450);
    let drain = async {
        for _ in 0..3 {
            tokio::try_join!(fixture.cycle(&mut first), fixture.cycle(&mut second))?;
        }
        anyhow::Ok(())
    };
    let release = async {
        tokio::time::sleep(TIMEOUT).await;
        drop(locked);
        anyhow::Ok(())
    };
    tokio::try_join!(drain, release)?;

    for (_, id) in entries {
        let row = fixture.row(&id).await?;
        assert_eq!(row.status(), OutboxStatus::Archived);
        assert_eq!(row.publish_attempts, 1);
    }
    assert!(fixture.consume_raw(500).await?.is_empty());
    let groups = fixture
        .store
        .stream_groups(&config.stream, std::slice::from_ref(&config.group))
        .await?
        .unwrap();
    assert_eq!(groups[0].pending, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn acknowledgement_errors_and_pauses_keep_republication_closed() -> anyhow::Result<()> {
    let mut fixture = Fixture::new(false).await?;
    let mut replica = Replica::default();
    let due = fixture.event().await?;
    fixture.cycle(&mut replica).await?;
    tokio::time::sleep(TIMEOUT).await;
    fixture.delete(CONFIRMATION_STREAM).await?;
    let _: () = redis::cmd("SET")
        .arg(CONFIRMATION_STREAM)
        .arg("wrong type")
        .query_async(&mut fixture.redis.clone())
        .await?;
    let new = fixture.event().await?;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(1));
    assert_eq!(fixture.row(&new).await?.publish_attempts, 1);
    assert_eq!(fixture.row(&due).await?.publish_attempts, 1);

    fixture.delete(CONFIRMATION_STREAM).await?;
    let unknown = ack(&ulid::Ulid::generate().to_string(), "stored", None);
    fixture
        .store
        .xadd_batch(CONFIRMATION_STREAM, None, &vec![unknown; 401])
        .await?;
    let later = fixture.event().await?;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(1));
    assert_eq!(fixture.row(&later).await?.publish_attempts, 1);
    assert_eq!(fixture.row(&due).await?.publish_attempts, 1);

    fixture.confirm(&new, "stored", None).await?;
    fixture.create_archive_group().await?;
    fixture.config.groups.push(ARCHIVE_GROUP.into());
    fixture.config.maxlen = Some(1);
    assert_eq!(fixture.cycle(&mut replica).await?, None);
    assert_eq!(
        replica.status.pause_reason,
        Some(PauseReason::ConsumerBacklog)
    );
    assert_eq!(fixture.row(&new).await?.status(), OutboxStatus::Archived);
    assert_eq!(fixture.row(&due).await?.publish_attempts, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn acknowledgements_read_before_a_sql_failure_apply_on_the_next_cycle() -> anyhow::Result<()>
{
    let fixture = Fixture::new(false).await?;
    let mut replica = Replica::default();
    let stored = fixture.event().await?;
    let duplicate = fixture.event().await?;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(2));
    fixture.confirm(&stored, "stored", None).await?;
    fixture.confirm(&duplicate, "duplicate", None).await?;

    // The relay reads both acknowledgements, then SQL fails before recording
    // them. They must stay pending in the group rather than being acknowledged.
    let unavailable = fixture.database_without_outbox().await?;
    assert!(
        relay_checked_once(
            &unavailable,
            &fixture.store,
            &fixture.config,
            &mut replica.status,
            &mut replica.archive,
        )
        .await
        .is_err()
    );
    assert_eq!(fixture.pending_acknowledgements().await?, 2);
    for id in [&stored, &duplicate] {
        assert_eq!(fixture.row(id).await?.status(), OutboxStatus::Published);
    }

    assert_eq!(fixture.cycle(&mut replica).await?, Some(0));
    assert_eq!(fixture.pending_acknowledgements().await?, 0);
    assert_eq!(
        fixture.row(&stored).await?.ack_outcome,
        Some(ArchiveOutcome::Stored)
    );
    assert_eq!(
        fixture.row(&duplicate).await?.ack_outcome,
        Some(ArchiveOutcome::Duplicate)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn disabled_acknowledgements_keep_the_legacy_publication() -> anyhow::Result<()> {
    let mut fixture = Fixture::new(false).await?;
    fixture.config.archive = None;
    let mut replica = Replica::default();
    let id = fixture.event().await?;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(1));
    assert_eq!(fixture.cycle(&mut replica).await?, Some(0));
    let row = fixture.row(&id).await?;
    assert_eq!(row.status(), OutboxStatus::Published);
    assert_eq!(row.publish_attempts, 0);
    assert_eq!(row.next_publish_at, None);

    let stats: String = redis::cmd("INFO")
        .arg("commandstats")
        .query_async(&mut fixture.redis)
        .await?;
    let mut stream_commands: Vec<_> = stats
        .lines()
        .filter_map(|line| line.strip_prefix("cmdstat_x"))
        .filter_map(|line| line.split_once(',').map(|(calls, _)| calls))
        .collect();
    stream_commands.sort_unstable();
    assert_eq!(stream_commands, ["add:calls=1", "len:calls=2"]);
    assert_eq!(fixture.raw().await?[0].1, row.payload);
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn manual_republication_recovers_stream_and_group_loss_without_acknowledgements()
-> anyhow::Result<()> {
    use db::ent::{AuditId, OutboxRepublishFilter, OutboxRepublishSelection};

    let mut fixture = Fixture::new(true).await?;
    fixture.config.archive = None;
    let mut replica = Replica::default();
    for _ in 0..4 {
        fixture.event().await?;
    }
    assert_eq!(fixture.cycle(&mut replica).await?, Some(4));
    let original = fixture.raw().await?;
    fixture.delete(&fixture.config.stream).await?;
    let selection = OutboxRepublishSelection::EventIds(
        original
            .iter()
            .map(|(_, payload)| {
                let value: Value = serde_json::from_str(payload).unwrap();
                AuditId::parse(value["event_id"].as_str().unwrap()).unwrap()
            })
            .collect(),
    );
    let filter = OutboxRepublishFilter::new(selection, vec![])?;
    assert_eq!(
        fixture
            .svc
            .republish_outbox_events(&filter, true)
            .await?
            .published,
        4
    );
    assert_eq!(
        fixture
            .svc
            .republish_outbox_events(&filter, false)
            .await?
            .published,
        4
    );
    fixture.create_archive_group().await?;
    assert_eq!(fixture.cycle(&mut replica).await?, Some(5));
    let recovered = fixture.raw().await?;
    assert_eq!(recovered.len(), 5);
    for (_, payload) in original {
        assert_eq!(
            recovered
                .iter()
                .filter(|(_, restored)| *restored == payload)
                .count(),
            1
        );
        let value: Value = serde_json::from_str(&payload)?;
        let row = fixture.row(value["event_id"].as_str().unwrap()).await?;
        assert_eq!(row.payload, payload);
        assert_eq!(row.status(), OutboxStatus::Published);
        assert_eq!(row.publish_attempts, 0);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn manual_republication_of_rejected_event_can_be_archived() -> anyhow::Result<()> {
    use db::ent::{AuditId, OutboxRepublishFilter, OutboxRepublishSelection};

    let fixture = Fixture::new(false).await?;
    let mut replica = Replica::default();
    let id = fixture.event().await?;
    fixture.cycle(&mut replica).await?;
    let original = fixture.row(&id).await?;
    fixture
        .confirm(&id, "dead_lettered", Some("validation_error"))
        .await?;
    fixture.cycle(&mut replica).await?;
    assert_eq!(fixture.row(&id).await?.status(), OutboxStatus::DeadLettered);
    let filter = OutboxRepublishFilter::new(
        OutboxRepublishSelection::EventIds(vec![AuditId::parse(&id)?]),
        vec![],
    )?;
    assert_eq!(
        fixture
            .svc
            .republish_outbox_events(&filter, false)
            .await?
            .dead_lettered,
        1
    );
    assert_eq!(fixture.row(&id).await?.status(), OutboxStatus::Pending);
    fixture.cycle(&mut replica).await?;
    fixture.confirm(&id, "stored", None).await?;
    fixture.cycle(&mut replica).await?;
    let archived = fixture.row(&id).await?;
    assert_eq!(archived.status(), OutboxStatus::Archived);
    assert_eq!(archived.payload, original.payload);
    assert_eq!(archived.seq, original.seq);
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn retention_keeps_unarchived_and_rejected_rows() -> anyhow::Result<()> {
    let fixture = Fixture::new(false).await?;
    let mut replica = Replica::default();
    let archived = fixture.event().await?;
    let recent_ack = fixture.event().await?;
    let rejected = fixture.event().await?;
    let unarchived = fixture.event().await?;
    fixture.cycle(&mut replica).await?;
    let before = Timestamp::now();
    for (event_id, outcome, reason, acked_at) in [
        (
            archived.clone(),
            ArchiveOutcome::Stored,
            None,
            "2025-01-01T00:00:00Z".parse()?,
        ),
        (
            recent_ack.clone(),
            ArchiveOutcome::Duplicate,
            None,
            before + jiff::SignedDuration::from_secs(60),
        ),
        (
            rejected.clone(),
            ArchiveOutcome::DeadLettered,
            Some("validation_error".into()),
            "2025-01-01T00:00:00Z".parse()?,
        ),
    ] {
        fixture
            .svc
            .acknowledge_outbox_events(&[ArchiveAcknowledgement {
                event_id,
                outcome,
                reason,
                acked_at,
            }])
            .await?;
    }
    let pending = fixture.event().await?;
    assert_eq!(prune(&fixture.svc, &fixture.config, before).await?, 1);
    assert!(
        fixture
            .svc
            .get_outbox_event_by_id(&archived)
            .await?
            .is_none()
    );
    assert_eq!(
        fixture.row(&recent_ack).await?.status(),
        OutboxStatus::Archived
    );
    assert_eq!(
        fixture.row(&rejected).await?.status(),
        OutboxStatus::DeadLettered
    );
    assert_eq!(
        fixture.row(&unarchived).await?.status(),
        OutboxStatus::Published
    );
    assert_eq!(fixture.row(&pending).await?.status(), OutboxStatus::Pending);

    let mut disabled = fixture.config.clone();
    disabled.archive = None;
    assert_eq!(prune(&fixture.svc, &disabled, before).await?, 2);
    assert_eq!(
        fixture.row(&rejected).await?.status(),
        OutboxStatus::DeadLettered
    );
    assert_eq!(fixture.row(&pending).await?.status(), OutboxStatus::Pending);
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
async fn archive_diagnostics_count_states_and_sample_independently_of_drain() -> anyhow::Result<()>
{
    let mut fixture = Fixture::new(false).await?;
    fixture.config.batch = 1;
    fixture.config.archive.as_mut().unwrap().policy =
        db::ent::OutboxPublishPolicy::new(Duration::from_secs(3600), Duration::from_secs(3600), 2)?;
    let exhausted = fixture.event().await?;
    let oldest = fixture.row(&exhausted).await?.created_at;
    let fast_policy =
        db::ent::OutboxPublishPolicy::new(Duration::from_millis(1), Duration::from_millis(1), 10)?;
    fixture
        .svc
        .claim_unpublished_outbox_events(10)
        .await?
        .commit_with_acknowledgements(&fast_policy)
        .await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let claim = fixture
            .svc
            .claim_outbox_republish(10, &fast_policy, None)
            .await?;
        assert_eq!(claim.rows().len(), 1);
        claim.commit_with_acknowledgements(&fast_policy).await?;
    }
    let _published = fixture.event().await?;
    let archived = fixture.event().await?;
    let rejected = fixture.event().await?;
    fixture
        .svc
        .claim_unpublished_outbox_events(10)
        .await?
        .commit_with_acknowledgements(&fixture.config.archive.as_ref().unwrap().policy)
        .await?;
    fixture
        .svc
        .acknowledge_outbox_events(&[
            ArchiveAcknowledgement {
                event_id: archived,
                outcome: ArchiveOutcome::Stored,
                reason: None,
                acked_at: Timestamp::now(),
            },
            ArchiveAcknowledgement {
                event_id: rejected,
                outcome: ArchiveOutcome::DeadLettered,
                reason: Some("validation_error".into()),
                acked_at: Timestamp::now(),
            },
        ])
        .await?;
    fixture.event().await?;
    let mut replica = Replica::default();
    fixture.cycle(&mut replica).await?;
    assert_eq!(replica.status.unarchived_events, Some(3));
    assert_eq!(replica.status.dead_lettered_events, Some(1));
    assert_eq!(replica.status.exhausted_events, Some(1));
    let age = replica.status.oldest_unarchived_age_secs.unwrap();
    let expected_age = (Timestamp::now() - oldest).as_millis() as f64 / 1000.0;
    assert!(
        age >= 0.05 && (age - expected_age).abs() < 0.25,
        "unexpected age {age}"
    );
    replica.archive.diagnostics.last_sample =
        Some(std::time::Instant::now() - Duration::from_secs(29));
    let sampled = replica.archive.diagnostics.last_sample;
    for _ in 0..5 {
        fixture.event().await?;
    }
    for _ in 0..5 {
        assert_eq!(fixture.cycle(&mut replica).await?, Some(1));
    }
    assert_eq!(replica.archive.diagnostics.last_sample, sampled);
    assert_eq!(replica.status.unarchived_events, Some(3));
    assert_eq!(replica.status.oldest_unarchived_age_secs, Some(age));
    replica.archive.diagnostics.last_sample =
        Some(std::time::Instant::now() - Duration::from_secs(30));
    fixture.cycle(&mut replica).await?;
    assert_eq!(replica.status.unarchived_events, Some(8));
    assert_eq!(replica.status.dead_lettered_events, Some(1));
    assert_eq!(replica.status.exhausted_events, Some(1));

    // A reachable database without the outbox proves that a skipped sample
    // really performs no query, rather than producing the same result again.
    let unavailable = fixture.database_without_outbox().await?;
    replica
        .archive
        .diagnostics
        .refresh(&unavailable, &fixture.config, &mut replica.status)
        .await?;
    replica.archive.diagnostics.last_sample =
        Some(std::time::Instant::now() - Duration::from_secs(30));
    assert!(
        replica
            .archive
            .diagnostics
            .refresh(&unavailable, &fixture.config, &mut replica.status)
            .await
            .is_err()
    );
    replica
        .archive
        .diagnostics
        .refresh(&unavailable, &fixture.config, &mut replica.status)
        .await?;
    assert_eq!(replica.status.unarchived_events, Some(8));
    fixture.config.archive = None;
    let mut disabled = super::diagnostics::ArchiveDiagnostics::default();
    let mut status = AuditStatus::default();
    disabled
        .refresh(&unavailable, &fixture.config, &mut status)
        .await?;
    assert!(disabled.last_sample.is_none());
    let value = serde_json::to_value(&status)?;
    for key in [
        "unarchivedEvents",
        "oldestUnarchivedAgeSecs",
        "deadLetteredEvents",
        "exhaustedEvents",
    ] {
        assert!(value.get(key).is_none(), "unexpected archive field {key}");
    }
    let lifecycle = crate::srv::health::Lifecycle::default();
    lifecycle.mark_ready();
    super::status::update(&replica.status);
    assert!(
        lifecycle
            .check_ready(async { fixture.svc.ping().await.is_ok() })
            .await
    );
    Ok(())
}
