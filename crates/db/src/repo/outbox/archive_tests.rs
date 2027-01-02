use super::*;
use crate::Timestamp;
use crate::ent::{ArchiveAcknowledgement, ArchiveOutcome, OutboxPublishPolicy, OutboxStatus};
use std::time::Duration;

#[cfg(feature = "sqlite")]
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/sqlite");
#[cfg(feature = "postgres")]
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/postgres");

pub(super) struct Fixture {
    pub(super) pool: crate::backend::Pool,
    #[cfg(feature = "postgres")]
    schema: String,
}

impl Fixture {
    pub(super) async fn new(upgrade: bool) -> Self {
        #[cfg(feature = "sqlite")]
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        #[cfg(feature = "postgres")]
        let (pool, schema) = {
            let (connection, schema) = super::postgres_tests::isolated_connection().await;
            drop(connection);
            let search_path = format!("SET search_path TO \"{schema}\", public");
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(4)
                .after_connect(move |conn, _| {
                    let statement = search_path.clone();
                    Box::pin(async move {
                        sqlx::query(sqlx::AssertSqlSafe(statement))
                            .execute(conn)
                            .await?;
                        Ok(())
                    })
                })
                .connect(&super::postgres_tests::database_url())
                .await
                .unwrap();
            (pool, schema)
        };
        let fixture = Self {
            pool,
            #[cfg(feature = "postgres")]
            schema,
        };
        if upgrade {
            let previous = sqlx::migrate::Migrator {
                migrations: std::borrow::Cow::Owned(
                    MIGRATOR
                        .iter()
                        .take_while(|migration| migration.version < 20261216090000)
                        .cloned()
                        .collect(),
                ),
                ..sqlx::migrate::Migrator::DEFAULT
            };
            previous.run(&fixture.pool).await.unwrap();
            // Fail before seeding if the upgrade fixture already includes acknowledgement columns.
            assert!(
                sqlx::query("SELECT ack_outcome FROM outbox_events")
                    .fetch_all(&fixture.pool)
                    .await
                    .is_err()
            );
            for n in 1..=2 {
                let event = super::tests::validated_event(&format!("{n:026}"), None);
                sqlx::query("INSERT INTO outbox_events (event_id, payload) VALUES ($1, $2)")
                    .bind(event.event_id().as_str())
                    .bind(event.payload())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
            }
            sqlx::query("UPDATE outbox_events SET published_at = created_at WHERE seq = 2")
                .execute(&fixture.pool)
                .await
                .unwrap();
        }
        MIGRATOR.run(&fixture.pool).await.unwrap();
        fixture
    }

    pub(super) async fn insert(&self, n: u32) {
        let event = super::tests::validated_event(&format!("{n:026}"), None);
        let mut tx = self.pool.begin().await.unwrap();
        OutboxRepository::new()
            .insert(&mut tx, &event)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn row(&self, n: u32) -> OutboxEventRow {
        OutboxRepository::new()
            .get_by_event_id(&self.pool, &format!("{n:026}"))
            .await
            .unwrap()
            .unwrap()
    }

    pub(super) async fn close(self) {
        #[cfg(feature = "postgres")]
        {
            let mut connection = self.pool.acquire().await.unwrap();
            super::postgres_tests::drop_isolated_schema(&mut connection, &self.schema).await;
        }
        self.pool.close().await;
    }
}

fn ack(n: u32, outcome: ArchiveOutcome) -> ArchiveAcknowledgement {
    ArchiveAcknowledgement {
        event_id: format!("{n:026}"),
        outcome,
        reason: (outcome == ArchiveOutcome::DeadLettered).then(|| "future_reason".to_owned()),
        acked_at: "2026-01-03T00:00:00Z".parse().unwrap(),
    }
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a live PostgreSQL test database"
)]
async fn archive_acknowledgements_preserve_payload_and_success_wins() {
    let fixture = Fixture::new(false).await;
    let repo = OutboxRepository::new();
    for n in 1..=4 {
        fixture.insert(n).await;
    }
    let original = fixture.row(1).await;
    let mut tx = fixture.pool.begin().await.unwrap();
    let mut oversized_id = ack(3, ArchiveOutcome::Stored);
    oversized_id.event_id.push('0');
    assert_eq!(
        repo.acknowledge(&mut tx, &[oversized_id])
            .await
            .unwrap()
            .unknown,
        1
    );
    tx.commit().await.unwrap();
    assert_eq!(fixture.row(3).await.status(), OutboxStatus::Pending);

    sqlx::query(
        "UPDATE outbox_events SET published_at = created_at, publish_attempts = 10 WHERE seq = 2",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    let mut tx = fixture.pool.begin().await.unwrap();
    let result = repo
        .acknowledge(
            &mut tx,
            &[
                ack(4, ArchiveOutcome::DeadLettered),
                ack(2, ArchiveOutcome::Duplicate),
                ack(1, ArchiveOutcome::DeadLettered),
                ack(1, ArchiveOutcome::Stored),
                ack(1, ArchiveOutcome::DeadLettered),
                ack(1, ArchiveOutcome::Duplicate),
                ack(99, ArchiveOutcome::Stored),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        result,
        crate::ent::ArchiveAcknowledgementResult {
            updated: 4,
            already_final: 2,
            unknown: 1,
            dead_lettered: vec![
                (
                    ack(1, ArchiveOutcome::DeadLettered).event_id,
                    Some("future_reason".into())
                ),
                (
                    ack(4, ArchiveOutcome::DeadLettered).event_id,
                    Some("future_reason".into())
                ),
            ],
        }
    );
    tx.commit().await.unwrap();
    let archived = fixture.row(1).await;
    assert_eq!(archived.status(), OutboxStatus::Archived);
    assert!(archived.published_at.is_some());
    assert_eq!(archived.payload, original.payload);
    assert_eq!(archived.ack_reason, None);
    assert_eq!(fixture.row(2).await.status(), OutboxStatus::Archived);
    assert_eq!(fixture.row(3).await.status(), OutboxStatus::Pending);
    assert_eq!(
        fixture.row(4).await.ack_reason.as_deref(),
        Some("future_reason")
    );
    assert_eq!(fixture.row(4).await.status(), OutboxStatus::DeadLettered);
    for (status, count) in [
        (OutboxStatus::Archived, 2),
        (OutboxStatus::Pending, 1),
        (OutboxStatus::Published, 0),
        (OutboxStatus::DeadLettered, 1),
    ] {
        let filter = OutboxEventFilter {
            status: Some(status),
            ..Default::default()
        };
        assert_eq!(repo.count(&fixture.pool, &filter).await.unwrap(), count);
        assert_eq!(
            repo.query(&fixture.pool, &filter, 10, 0)
                .await
                .unwrap()
                .len() as i64,
            count
        );
    }
    let mut tx = fixture.pool.begin().await.unwrap();
    let mut invalid = ack(3, ArchiveOutcome::DeadLettered);
    invalid.reason = Some("x".repeat(129));
    assert!(repo.acknowledge(&mut tx, &[invalid]).await.is_err());
    tx.rollback().await.unwrap();
    assert!(
        sqlx::query("UPDATE outbox_events SET ack_outcome = 'invalid' WHERE seq = 3")
            .execute(&fixture.pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE outbox_events SET ack_reason = $1 WHERE seq = 3")
            .bind("x".repeat(129))
            .execute(&fixture.pool)
            .await
            .is_err()
    );
    let backlog = repo.archive_backlog(&fixture.pool, 10).await.unwrap();
    assert_eq!(backlog.unarchived_events, 1);
    assert_eq!(backlog.dead_lettered_events, 1);
    fixture.close().await;
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a live PostgreSQL test database"
)]
async fn archive_migration_preserves_existing_rows_and_old_queries() {
    let fixture = Fixture::new(true).await;
    assert_eq!(fixture.row(1).await.status(), OutboxStatus::Pending);
    let published = fixture.row(2).await;
    assert_eq!(published.status(), OutboxStatus::Published);
    assert_eq!(published.publish_attempts, 0);
    assert_eq!(published.next_publish_at, None);
    // Previous writers omit all new columns and use only published_at.
    let event = super::tests::validated_event("00000000000000000000000003", None);
    let inserted = sqlx::query("INSERT INTO outbox_events (event_id, payload, operation_id) VALUES ($1, $2, $3) RETURNING event_id, payload, seq, operation_id, created_at, published_at")
        .bind(event.event_id().as_str())
        .bind(event.payload())
        .bind(None::<String>)
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::Row::get::<String, _>(&inserted, "payload"),
        event.payload()
    );
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT event_id FROM outbox_events WHERE published_at IS NULL ORDER BY seq",
    )
    .fetch_all(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(ids.len(), 2);
    #[cfg(feature = "postgres")]
    {
        let mut tx = fixture.pool.begin().await.unwrap();
        let seqs: Vec<i64> = sqlx::query_scalar("SELECT seq FROM outbox_events WHERE published_at IS NULL ORDER BY seq LIMIT $1 FOR UPDATE SKIP LOCKED")
            .bind(10_i64).fetch_all(&mut *tx).await.unwrap();
        sqlx::query("UPDATE outbox_events SET published_at = NOW() WHERE seq = ANY($1)")
            .bind(&seqs)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let listed: Vec<(String, Option<Timestamp>)> = sqlx::query_as(
            "SELECT event_id, published_at FROM outbox_events
             WHERE ($1::text IS NULL OR event_id = $1)
               AND ($2::text IS NULL OR operation_id = $2)
               AND ($3::boolean IS NULL OR ($3 = TRUE AND published_at IS NOT NULL)
                    OR ($3 = FALSE AND published_at IS NULL))
             ORDER BY seq DESC LIMIT $4 OFFSET $5",
        )
        .bind(None::<String>)
        .bind(None::<String>)
        .bind(Some(true))
        .bind(20_i64)
        .bind(0_i64)
        .fetch_all(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(listed.len(), 3);
        assert!(listed.iter().all(|(_, published)| published.is_some()));
        sqlx::query("DELETE FROM outbox_events WHERE seq IN (SELECT seq FROM outbox_events WHERE published_at IS NOT NULL AND published_at < $1 ORDER BY published_at LIMIT 1000 FOR UPDATE SKIP LOCKED)")
            .bind(Timestamp::now() + jiff::SignedDuration::from_secs(60)).execute(&fixture.pool).await.unwrap();
        assert_eq!(
            OutboxRepository::new()
                .count(&fixture.pool, &Default::default())
                .await
                .unwrap(),
            0
        );
    }
    fixture.close().await;
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a live PostgreSQL test database"
)]
async fn admin_filters_count_each_state_and_match_whole_ids() {
    let fixture = Fixture::new(false).await;
    let repo = OutboxRepository::new();
    for n in 1..=10 {
        fixture.insert(n).await;
    }
    let operation = format!("{:026}", 99);
    let correlated = super::tests::validated_event(&format!("{:026}", 11), Some(&operation));
    let mut tx = fixture.pool.begin().await.unwrap();
    repo.insert(&mut tx, &correlated).await.unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE outbox_events SET published_at = created_at, publish_attempts = 1
         WHERE seq IN (2, 3)",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    let mut acknowledgements = vec![
        ack(4, ArchiveOutcome::Stored),
        ack(5, ArchiveOutcome::Duplicate),
        ack(6, ArchiveOutcome::Stored),
    ];
    acknowledgements.extend((7..=10).map(|n| ack(n, ArchiveOutcome::DeadLettered)));
    let mut tx = fixture.pool.begin().await.unwrap();
    repo.acknowledge(&mut tx, &acknowledgements).await.unwrap();
    tx.commit().await.unwrap();

    let ids =
        |numbers: &[u32]| -> Vec<String> { numbers.iter().map(|n| format!("{n:026}")).collect() };
    for (status, expected) in [
        (OutboxStatus::Pending, ids(&[11, 1])),
        (OutboxStatus::Published, ids(&[3, 2])),
        (OutboxStatus::Archived, ids(&[6, 5, 4])),
        (OutboxStatus::DeadLettered, ids(&[10, 9, 8, 7])),
    ] {
        let filter = OutboxEventFilter {
            status: Some(status),
            ..Default::default()
        };
        assert_eq!(
            repo.count(&fixture.pool, &filter).await.unwrap(),
            expected.len() as i64,
            "{status:?}"
        );
        let rows = repo.query(&fixture.pool, &filter, 20, 0).await.unwrap();
        assert!(rows.iter().all(|row| row.status() == status), "{status:?}");
        let listed: Vec<_> = rows.into_iter().map(|row| row.event_id).collect();
        assert_eq!(listed, expected, "{status:?}");
    }

    let count = async |filter: OutboxEventFilter| repo.count(&fixture.pool, &filter).await.unwrap();
    let by_event = |id: &str, status| OutboxEventFilter {
        event_id: Some(id.to_owned()),
        status,
        ..Default::default()
    };
    let by_operation = |id: &str, status| OutboxEventFilter {
        operation_id: Some(id.to_owned()),
        status,
        ..Default::default()
    };
    let archived = format!("{:026}", 5);
    assert_eq!(count(by_event(&archived, None)).await, 1);
    assert_eq!(
        count(by_event(&archived, Some(OutboxStatus::Archived))).await,
        1
    );
    assert_eq!(
        count(by_event(&archived, Some(OutboxStatus::Pending))).await,
        0
    );
    assert_eq!(count(by_operation(&operation, None)).await, 1);
    assert_eq!(
        count(by_operation(&operation, Some(OutboxStatus::Published))).await,
        0
    );
    // A `char(26)` cast would truncate these to existing IDs.
    let longer = format!("{archived}0");
    assert_eq!(count(by_event(&longer, None)).await, 0);
    assert_eq!(count(by_operation(&format!("{operation}0"), None)).await, 0);
    assert!(
        repo.get_by_event_id(&fixture.pool, &longer)
            .await
            .unwrap()
            .is_none()
    );
    fixture.close().await;
}

/// The IDs are `CHAR(26)` columns while clients bind `text`; without the
/// `bpchar` cast PostgreSQL compares `event_id::text` and scans the table.
#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn id_lookups_use_their_indexes_with_text_parameters() {
    let fixture = Fixture::new(false).await;
    let template =
        super::tests::validated_event(&format!("{:026}", 1), Some(&format!("{:026}", 0)));
    sqlx::query(
        "INSERT INTO outbox_events (event_id, operation_id, payload)
         SELECT id, operation_id, jsonb_set(jsonb_set($1::jsonb, '{event_id}', to_jsonb(id)),
             '{operation_id}', to_jsonb(operation_id))::text
         FROM (
             SELECT lpad(i::text, 26, '0') AS id, lpad((i / 10)::text, 26, '0') AS operation_id
             FROM generate_series(1, 50000) i
         ) generated",
    )
    .bind(template.payload())
    .execute(&fixture.pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE outbox_events")
        .execute(&fixture.pool)
        .await
        .unwrap();

    let id = format!("{:026}", 4242);
    for (filter, index) in [
        (
            OutboxEventFilter {
                event_id: Some(id.clone()),
                ..Default::default()
            },
            "outbox_events_pkey",
        ),
        (
            OutboxEventFilter {
                operation_id: Some(id.clone()),
                ..Default::default()
            },
            "idx_outbox_events_operation_id",
        ),
    ] {
        for (statement, paged) in [
            (filtered(OutboxEventRow::COLUMNS, &filter), false),
            (filtered("COUNT(*)", &filter), false),
            (listing(&filter, 20, 0), true),
        ] {
            let explain = format!("EXPLAIN {}", statement.into_string());
            let mut query = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(explain.clone()))
                .bind(id.as_str());
            if paged {
                query = query.bind(20_i64).bind(0_i64);
            }
            let plan = query.fetch_all(&fixture.pool).await.unwrap().join("\n");
            assert!(
                plan.contains(index) && !plan.contains("Seq Scan"),
                "{explain}\n{plan}"
            );
        }
    }
    fixture.close().await;
}

#[test]
fn publication_backoff_saturates_at_maximum() {
    let policy =
        OutboxPublishPolicy::new(Duration::from_secs(900), Duration::from_secs(21600), 10).unwrap();
    for (attempts, seconds) in [
        (1, 900),
        (2, 1800),
        (5, 14400),
        (6, 21600),
        (63, 21600),
        (i32::MAX, 21600),
    ] {
        assert_eq!(policy.delay_millis(attempts), seconds * 1000);
    }
    assert!(OutboxPublishPolicy::new(Duration::ZERO, Duration::from_secs(1), 1).is_err());
    assert!(OutboxPublishPolicy::new(Duration::from_secs(2), Duration::from_secs(1), 1).is_err());
    assert!(OutboxPublishPolicy::new(Duration::from_secs(1), Duration::from_secs(1), 0).is_err());
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn republish_claims_enforce_deadlines_attempts_and_stream_boundary() {
    let fixture = Fixture::new(false).await;
    let repo = OutboxRepository::new();
    let policy =
        OutboxPublishPolicy::new(Duration::from_secs(900), Duration::from_secs(1800), 3).unwrap();
    for n in 1..=6 {
        fixture.insert(n).await;
    }
    let old: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let recent: Timestamp = Timestamp::now();
    sqlx::query("UPDATE outbox_events SET published_at = $1 WHERE seq IN (1, 2, 4, 5, 6)")
        .bind(old)
        .execute(&fixture.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_events SET published_at = $1 WHERE seq = 4")
        .bind(recent)
        .execute(&fixture.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_events SET publish_attempts = 3 WHERE seq = 5")
        .execute(&fixture.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_events SET next_publish_at = $1 WHERE seq = 6")
        .bind(recent + jiff::SignedDuration::from_secs(3600))
        .execute(&fixture.pool)
        .await
        .unwrap();
    let mut first = fixture.pool.begin().await.unwrap();
    assert!(
        repo.claim_republish(&mut first, 10, &policy, Some(old))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.claim_republish(
            &mut first,
            10,
            &policy,
            Some(old - jiff::SignedDuration::from_secs(1))
        )
        .await
        .unwrap()
        .is_empty()
    );
    let claimed = repo
        .claim_republish(&mut first, 1, &policy, Some(recent))
        .await
        .unwrap();
    assert_eq!(claimed.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![1]);
    let mut second = fixture.pool.begin().await.unwrap();
    let other = repo
        .claim_republish(&mut second, 10, &policy, None)
        .await
        .unwrap();
    assert_eq!(other.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![2]);
    repo.mark_published_with_acknowledgements(&mut first, &claimed, &policy)
        .await
        .unwrap();
    first.commit().await.unwrap();
    second.rollback().await.unwrap();
    let sent = fixture.row(1).await;
    assert_eq!(
        sent.publish_attempts, 2,
        "a legacy published row counts as one previous send"
    );
    assert!(sent.published_at.unwrap() > old);
    assert_eq!(
        (sent.next_publish_at.unwrap() - sent.published_at.unwrap()).as_secs(),
        1800
    );
    assert_eq!(sent.payload, claimed[0].payload);
    let mut tx = fixture.pool.begin().await.unwrap();
    let pending = repo.claim_unpublished(&mut tx, 10).await.unwrap();
    assert_eq!(pending.len(), 1);
    repo.mark_published_with_acknowledgements(&mut tx, &pending, &policy)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let initial = fixture.row(3).await;
    assert_eq!(initial.publish_attempts, 1);
    assert_eq!(
        (initial.next_publish_at.unwrap() - initial.published_at.unwrap()).as_secs(),
        900
    );
    // Force the second deadline into the past; the third send reaches the cap.
    sqlx::query("UPDATE outbox_events SET next_publish_at = $1 WHERE seq = 1")
        .bind(old)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let mut tx = fixture.pool.begin().await.unwrap();
    let claimed = repo
        .claim_republish(&mut tx, 1, &policy, None)
        .await
        .unwrap();
    assert_eq!(claimed[0].seq, 1);
    repo.mark_published_with_acknowledgements(&mut tx, &claimed, &policy)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let last = fixture.row(1).await;
    assert_eq!(last.publish_attempts, 3);
    assert_eq!(
        (last.next_publish_at.unwrap() - last.published_at.unwrap()).as_secs(),
        1800
    );
    let mut tx = fixture.pool.begin().await.unwrap();
    assert!(
        !repo
            .claim_republish(&mut tx, 10, &policy, None)
            .await
            .unwrap()
            .iter()
            .any(|r| r.seq == 1)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        fixture.row(4).await.publish_attempts,
        0,
        "waiting behind the stream boundary consumes no attempt"
    );
    let backlog = repo.archive_backlog(&fixture.pool, 3).await.unwrap();
    assert_eq!(backlog.exhausted_events, 2);
    assert_eq!(backlog.unarchived_events, 6);
    let oldest: Option<Timestamp> = sqlx::query_scalar("SELECT MIN(created_at) FROM outbox_events")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(backlog.oldest_unarchived, oldest);
    fixture.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn archive_retention_keeps_pending_published_and_dead_lettered_rows() {
    let fixture = Fixture::new(false).await;
    let repo = OutboxRepository::new();
    for n in 1..=6 {
        fixture.insert(n).await;
    }
    let mut tx = fixture.pool.begin().await.unwrap();
    repo.acknowledge(
        &mut tx,
        &[
            ack(1, ArchiveOutcome::Stored),
            ack(2, ArchiveOutcome::Duplicate),
            ack(3, ArchiveOutcome::DeadLettered),
        ],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE outbox_events SET published_at = $1 WHERE seq IN (4, 6)")
        .bind("2026-01-01T00:00:00Z".parse::<Timestamp>().unwrap())
        .execute(&fixture.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_events SET acked_at = $1 WHERE seq = 2")
        .bind("2026-03-01T00:00:00Z".parse::<Timestamp>().unwrap())
        .execute(&fixture.pool)
        .await
        .unwrap();
    let cutoff = "2026-02-01T00:00:00Z".parse().unwrap();
    assert_eq!(repo.prune_archived(&fixture.pool, cutoff).await.unwrap(), 1);
    assert_eq!(
        repo.count(&fixture.pool, &Default::default())
            .await
            .unwrap(),
        5
    );
    assert_eq!(fixture.row(3).await.status(), OutboxStatus::DeadLettered);
    assert_eq!(fixture.row(4).await.status(), OutboxStatus::Published);
    assert_eq!(fixture.row(5).await.status(), OutboxStatus::Pending);
    assert_eq!(fixture.row(2).await.status(), OutboxStatus::Archived);
    // Turning acknowledgements off still preserves every rejected row.
    assert_eq!(
        repo.prune_published(&fixture.pool, cutoff).await.unwrap(),
        3
    );
    assert_eq!(fixture.row(3).await.status(), OutboxStatus::DeadLettered);
    assert_eq!(fixture.row(5).await.status(), OutboxStatus::Pending);
    fixture.close().await;
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a live PostgreSQL test database"
)]
async fn archive_backlog_ignores_old_rejections_and_tracks_both_waiting_states() {
    let fixture = Fixture::new(false).await;
    let repo = OutboxRepository::new();
    let empty = repo.archive_backlog(&fixture.pool, 10).await.unwrap();
    assert_eq!(empty.unarchived_events, 0);
    assert_eq!(empty.oldest_unarchived, None);
    for n in 1..=3 {
        fixture.insert(n).await;
        sqlx::query("UPDATE outbox_events SET created_at = $1 WHERE seq = $2")
            .bind(
                format!("2026-01-0{n}T00:00:00Z")
                    .parse::<Timestamp>()
                    .unwrap(),
            )
            .bind(i64::from(n))
            .execute(&fixture.pool)
            .await
            .unwrap();
    }
    let mut tx = fixture.pool.begin().await.unwrap();
    repo.acknowledge(&mut tx, &[ack(1, ArchiveOutcome::DeadLettered)])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE outbox_events SET published_at = created_at, publish_attempts = 10 WHERE seq = 3",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    let backlog = repo.archive_backlog(&fixture.pool, 10).await.unwrap();
    assert_eq!(backlog.unarchived_events, 2);
    assert_eq!(
        backlog.oldest_unarchived,
        Some(fixture.row(2).await.created_at)
    );
    assert_eq!(backlog.dead_lettered_events, 1);
    assert_eq!(backlog.exhausted_events, 1);
    let mut tx = fixture.pool.begin().await.unwrap();
    repo.acknowledge(&mut tx, &[ack(2, ArchiveOutcome::Stored)])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let backlog = repo.archive_backlog(&fixture.pool, 10).await.unwrap();
    assert_eq!(backlog.unarchived_events, 1);
    assert_eq!(
        backlog.oldest_unarchived,
        Some(fixture.row(3).await.created_at)
    );
    let mut tx = fixture.pool.begin().await.unwrap();
    repo.acknowledge(&mut tx, &[ack(3, ArchiveOutcome::Duplicate)])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let backlog = repo.archive_backlog(&fixture.pool, 10).await.unwrap();
    assert_eq!(backlog.unarchived_events, 0);
    assert_eq!(backlog.oldest_unarchived, None);
    assert_eq!(backlog.dead_lettered_events, 1);
    fixture.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn prepared_republish_claim_survives_an_additive_table_change() {
    use sqlx::Acquire;
    let fixture = Fixture::new(false).await;
    fixture.insert(1).await;
    let repo = OutboxRepository::new();
    let policy =
        OutboxPublishPolicy::new(Duration::from_secs(900), Duration::from_secs(21600), 10).unwrap();
    let mut connection = fixture.pool.acquire().await.unwrap();
    sqlx::query("UPDATE outbox_events SET published_at = '2026-01-01'::timestamptz")
        .execute(&mut *connection)
        .await
        .unwrap();
    let mut tx = connection.begin().await.unwrap();
    assert_eq!(
        repo.claim_republish(&mut tx, 10, &policy, None)
            .await
            .unwrap()
            .len(),
        1
    );
    tx.rollback().await.unwrap();
    sqlx::query("ALTER TABLE outbox_events ADD COLUMN additional_metadata TEXT")
        .execute(&mut *connection)
        .await
        .unwrap();
    let mut tx = connection.begin().await.unwrap();
    assert_eq!(
        repo.claim_republish(&mut tx, 10, &policy, None)
            .await
            .unwrap()
            .len(),
        1
    );
    tx.rollback().await.unwrap();
    drop(connection);
    fixture.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn bulk_publication_preserves_each_rows_attempt_count_and_delay() {
    let fixture = Fixture::new(false).await;
    let repo = OutboxRepository::new();
    let policy =
        OutboxPublishPolicy::new(Duration::from_secs(900), Duration::from_secs(21600), 10).unwrap();
    for n in 1..=3 {
        fixture.insert(n).await;
    }
    sqlx::query(
        "UPDATE outbox_events SET published_at = '2026-01-01'::timestamptz,
        publish_attempts = CASE seq WHEN 1 THEN 0 WHEN 2 THEN 2 ELSE 5 END,
        next_publish_at = CASE WHEN seq = 3 THEN '2026-01-02'::timestamptz ELSE NULL END",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    let mut tx = fixture.pool.begin().await.unwrap();
    let rows = repo
        .claim_republish(&mut tx, 10, &policy, None)
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    repo.mark_published_with_acknowledgements(&mut tx, &rows, &policy)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for (n, attempts, seconds) in [(1, 2, 1800), (2, 3, 3600), (3, 6, 21600)] {
        let row = fixture.row(n).await;
        assert_eq!(row.publish_attempts, attempts);
        assert_eq!(
            (row.next_publish_at.unwrap() - row.published_at.unwrap()).as_secs(),
            seconds
        );
        assert_eq!(row.payload, rows[n as usize - 1].payload);
    }
    fixture.close().await;
}
