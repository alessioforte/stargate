mod acknowledgements;
#[cfg(test)]
mod archive_tests;
mod recovery;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::ent::{AuditId, OutboxEventFilter, OutboxEventRow, ValidatedAuditEvent};

pub const OUTBOX_EVENT: &str = "outbox_events";

#[derive(Debug, Deserialize)]
struct PayloadIdentity {
    event_id: AuditId,
    operation_id: Option<AuditId>,
}

#[derive(Debug, Clone, Default)]
pub struct OutboxRepository;

impl OutboxRepository {
    pub fn new() -> Self {
        Self
    }

    pub async fn backlog<'c, E>(&self, ex: E) -> Result<crate::ent::OutboxBacklog>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        Ok(sqlx::query_as::<_, crate::ent::OutboxBacklog>(
            "SELECT COUNT(*) AS pending_events, MIN(created_at) AS oldest_pending
             FROM outbox_events WHERE published_at IS NULL",
        )
        .fetch_one(ex)
        .await?)
    }

    pub async fn insert(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        event: &ValidatedAuditEvent,
    ) -> Result<OutboxEventRow> {
        verify_validated_payload_identity(event)?;

        let operation_id = event.operation_id().map(AuditId::as_str);
        let row = sqlx::query_as::<_, OutboxEventRow>(
            r#"
            INSERT INTO outbox_events (
                event_id,
                payload,
                operation_id
            )
            VALUES ($1, $2, $3)
            RETURNING
                event_id,
                payload,
                seq,
                operation_id,
                created_at,
                published_at, ack_outcome, ack_reason, acked_at, publish_attempts, next_publish_at
            "#,
        )
        .bind(event.event_id().as_str())
        .bind(event.payload())
        .bind(operation_id)
        .fetch_one(&mut **tx)
        .await?;

        verify_row_payload_identity(&row)?;
        Ok(row)
    }

    pub async fn get_by_event_id<'c, E>(
        &self,
        ex: E,
        event_id: &str,
    ) -> Result<Option<OutboxEventRow>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, OutboxEventRow>(
            r#"
            SELECT
                event_id,
                payload,
                seq,
                operation_id,
                created_at,
                published_at, ack_outcome, ack_reason, acked_at, publish_attempts, next_publish_at
            FROM outbox_events
            WHERE event_id = $1
            "#,
        )
        .bind(event_id)
        .fetch_optional(ex)
        .await?;

        if let Some(row) = &row {
            verify_row_payload_identity(row)?;
        }
        Ok(row)
    }

    pub async fn query<'c, E>(
        &self,
        ex: E,
        filter: &OutboxEventFilter,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<OutboxEventRow>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        ensure!(limit > 0, "outbox query limit must be greater than zero");
        ensure!(offset >= 0, "outbox query offset cannot be negative");

        let rows = sqlx::query_as::<_, OutboxEventRow>(
            r#"
            SELECT
                event_id,
                payload,
                seq,
                operation_id,
                created_at,
                published_at, ack_outcome, ack_reason, acked_at, publish_attempts, next_publish_at
            FROM outbox_events
            WHERE ($1 IS NULL OR event_id = $1)
              AND ($2 IS NULL OR operation_id = $2)
              AND (
                    $3 IS NULL
                    OR ($3 = 'pending' AND published_at IS NULL AND ack_outcome IS NULL)
                    OR ($3 = 'published' AND published_at IS NOT NULL AND ack_outcome IS NULL)
                    OR ($3 = 'archived' AND ack_outcome IN ('stored', 'duplicate'))
                    OR ($3 = 'dead_lettered' AND ack_outcome = 'dead_lettered')
                  )
            ORDER BY seq DESC
            LIMIT $4 OFFSET $5
            "#,
        )
        .bind(filter.event_id.as_deref())
        .bind(filter.operation_id.as_deref())
        .bind(filter.status.map(crate::ent::OutboxStatus::as_str))
        .bind(limit)
        .bind(offset)
        .fetch_all(ex)
        .await?;

        for row in &rows {
            verify_row_payload_identity(row)?;
        }
        Ok(rows)
    }

    pub async fn count<'c, E>(&self, ex: E, filter: &OutboxEventFilter) -> Result<i64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let count = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT COUNT(*)
            FROM outbox_events
            WHERE ($1 IS NULL OR event_id = $1)
              AND ($2 IS NULL OR operation_id = $2)
              AND (
                    $3 IS NULL
                    OR ($3 = 'pending' AND published_at IS NULL AND ack_outcome IS NULL)
                    OR ($3 = 'published' AND published_at IS NOT NULL AND ack_outcome IS NULL)
                    OR ($3 = 'archived' AND ack_outcome IN ('stored', 'duplicate'))
                    OR ($3 = 'dead_lettered' AND ack_outcome = 'dead_lettered')
                  )
            "#,
        )
        .bind(filter.event_id.as_deref())
        .bind(filter.operation_id.as_deref())
        .bind(filter.status.map(crate::ent::OutboxStatus::as_str))
        .fetch_one(ex)
        .await?;

        Ok(count)
    }
}

#[cfg(feature = "postgres")]
impl OutboxRepository {
    /// Delete only published rows, without waiting on another maintenance task.
    pub async fn prune_published<'c, E>(&self, ex: E, before: crate::Timestamp) -> Result<u64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        Ok(sqlx::query(
            "DELETE FROM outbox_events WHERE seq IN (
                SELECT seq FROM outbox_events
                WHERE published_at IS NOT NULL AND published_at < $1
                  AND (ack_outcome IS NULL OR ack_outcome IN ('stored', 'duplicate'))
                ORDER BY published_at LIMIT 1000 FOR UPDATE SKIP LOCKED
             )",
        )
        .bind(before)
        .execute(ex)
        .await?
        .rows_affected())
    }

    pub async fn claim_unpublished(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        limit: i64,
    ) -> Result<Vec<OutboxEventRow>> {
        ensure!(limit > 0, "outbox claim limit must be greater than zero");

        let rows = sqlx::query_as::<_, OutboxEventRow>(
            r#"
            SELECT
                event_id,
                payload,
                seq,
                operation_id,
                created_at,
                published_at, ack_outcome, ack_reason, acked_at, publish_attempts, next_publish_at
            FROM outbox_events
            WHERE published_at IS NULL AND ack_outcome IS NULL
            ORDER BY seq
            LIMIT $1
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;

        for row in &rows {
            verify_row_payload_identity(row)?;
        }
        Ok(rows)
    }

    pub async fn mark_published(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        seqs: &[i64],
    ) -> Result<()> {
        if seqs.is_empty() {
            return Ok(());
        }

        sqlx::query("UPDATE outbox_events SET published_at = NOW() WHERE seq = ANY($1)")
            .bind(seqs)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }
}

fn verify_validated_payload_identity(event: &ValidatedAuditEvent) -> Result<()> {
    let identity = payload_identity(event.payload())?;
    ensure!(
        &identity.event_id == event.event_id(),
        "validated event_id does not match payload event_id"
    );
    ensure!(
        identity.operation_id.as_ref() == event.operation_id(),
        "validated operation_id does not match payload operation_id"
    );
    Ok(())
}

fn verify_row_payload_identity(row: &OutboxEventRow) -> Result<()> {
    let row_event_id =
        AuditId::parse(&row.event_id).context("outbox row contains an invalid event_id")?;
    let row_operation_id = row
        .operation_id
        .as_deref()
        .map(AuditId::parse)
        .transpose()
        .context("outbox row contains an invalid operation_id")?;
    let identity = payload_identity(&row.payload)?;

    ensure!(
        identity.event_id == row_event_id,
        "outbox row event_id does not match payload event_id"
    );
    ensure!(
        identity.operation_id == row_operation_id,
        "outbox row operation_id does not match payload operation_id"
    );
    Ok(())
}

fn payload_identity(payload: &str) -> Result<PayloadIdentity> {
    serde_json::from_str(payload).context("outbox payload identity is invalid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Timestamp;
    use crate::ent::{
        AuditActor, AuditOperation, AuditResource, AuditScopeSelector, AuditService,
        RawAuditEventBuilder,
    };

    pub(super) fn validated_event(
        event_id: &str,
        operation_id: Option<&str>,
    ) -> ValidatedAuditEvent {
        validated_event_in_scope(event_id, operation_id, AuditScopeSelector::control_plane())
    }

    fn validated_event_in_scope(
        event_id: &str,
        operation_id: Option<&str>,
        scope: AuditScopeSelector,
    ) -> ValidatedAuditEvent {
        let mut builder = RawAuditEventBuilder::new()
            .event_id(AuditId::parse(event_id).expect("test event id must be valid"))
            .occurred_at(
                "2026-07-19T10:00:00Z"
                    .parse()
                    .expect("test timestamp must be valid"),
            )
            .scope(scope)
            .actor(AuditActor::new("system"))
            .service(AuditService::stargate())
            .resource(AuditResource::new("user", "user-123"))
            .action("user.updated")
            .operation(AuditOperation::Update);
        if let Some(operation_id) = operation_id {
            builder = builder.operation_id(
                AuditId::parse(operation_id).expect("test operation id must be valid"),
            );
        }
        builder.build().expect("test event must validate")
    }

    #[test]
    fn audit_outbox_payload_identity_rejects_mismatched_event_id() {
        let event = validated_event("01JZ0000000000000000000001", None);
        let mismatched = event.payload().replacen(
            "01JZ0000000000000000000001",
            "01JZ0000000000000000000002",
            1,
        );
        let row = OutboxEventRow {
            event_id: event.event_id().to_string(),
            payload: mismatched,
            seq: 1,
            operation_id: None,
            created_at: Timestamp::now(),
            published_at: None,
            ack_outcome: None,
            ack_reason: None,
            acked_at: None,
            publish_attempts: 0,
            next_publish_at: None,
        };

        let error = verify_row_payload_identity(&row)
            .expect_err("mismatched row and payload ids must fail");
        assert!(error.to_string().contains("event_id does not match"));
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod sqlite_tests {
    use sqlx::Row;

    use super::*;
    use crate::ent::{
        AuditActor, AuditOperation, AuditResource, AuditScopeSelector, AuditService,
        RawAuditEventBuilder,
    };

    static SQLITE_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/sqlite");

    pub(super) fn validated_event(
        event_id: &str,
        operation_id: Option<&str>,
    ) -> ValidatedAuditEvent {
        let mut builder = RawAuditEventBuilder::new()
            .event_id(AuditId::parse(event_id).expect("test event id must be valid"))
            .occurred_at(
                "2026-07-19T10:00:00Z"
                    .parse()
                    .expect("test timestamp must be valid"),
            )
            .scope(AuditScopeSelector::control_plane())
            .actor(AuditActor::new("system"))
            .service(AuditService::stargate())
            .resource(AuditResource::new("user", "user-123"))
            .action("user.updated")
            .operation(AuditOperation::Update);
        if let Some(operation_id) = operation_id {
            builder = builder.operation_id(
                AuditId::parse(operation_id).expect("test operation id must be valid"),
            );
        }
        builder.build().expect("test event must validate")
    }

    async fn migrated_pool() -> crate::backend::Pool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory SQLite pool must connect");
        SQLITE_MIGRATOR
            .run(&pool)
            .await
            .expect("SQLite migrations must apply");
        pool
    }

    #[tokio::test]
    async fn backlog_counts_only_unpublished_rows_and_their_oldest_creation() {
        let pool = migrated_pool().await;
        let repo = OutboxRepository::new();
        assert_eq!(repo.backlog(&pool).await.unwrap().pending_events, 0);
        assert_eq!(repo.backlog(&pool).await.unwrap().oldest_pending, None);
        let mut tx = pool.begin().await.unwrap();
        for id in [
            "01JZ0000000000000000000001",
            "01JZ0000000000000000000002",
            "01JZ0000000000000000000003",
        ] {
            repo.insert(&mut tx, &validated_event(id, None))
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        sqlx::query("UPDATE outbox_events SET created_at = '2026-01-01T00:00:00Z'")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE outbox_events SET published_at = created_at WHERE seq = 1")
            .execute(&pool)
            .await
            .unwrap();
        let backlog = repo.backlog(&pool).await.unwrap();
        assert_eq!(backlog.pending_events, 2);
        assert_eq!(
            backlog.oldest_pending.unwrap().to_string(),
            "2026-01-01T00:00:00Z"
        );
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_migrates_blank_schema() {
        let pool = migrated_pool().await;

        let columns = sqlx::query("PRAGMA table_info('outbox_events')")
            .fetch_all(&pool)
            .await
            .expect("outbox table info must be readable")
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        assert_eq!(
            columns,
            vec![
                "seq",
                "event_id",
                "payload",
                "operation_id",
                "created_at",
                "published_at",
                "ack_outcome",
                "ack_reason",
                "acked_at",
                "publish_attempts",
                "next_publish_at",
            ]
        );

        let indexes = sqlx::query_scalar::<_, String>(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'outbox_events'",
        )
        .fetch_all(&pool)
        .await
        .expect("outbox indexes must be readable");
        assert!(
            indexes
                .iter()
                .any(|name| name == "idx_outbox_events_unpublished")
        );
        assert!(
            indexes
                .iter()
                .any(|name| name == "idx_outbox_events_operation_id")
        );
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_insert_preserves_exact_payload_and_pending_state() {
        let pool = migrated_pool().await;
        let repository = OutboxRepository::new();
        let event = validated_event("01JZ0000000000000000000001", None);
        let mut tx = pool.begin().await.expect("transaction must begin");

        let row = repository
            .insert(&mut tx, &event)
            .await
            .expect("validated event must insert");
        tx.commit().await.expect("transaction must commit");

        assert_eq!(row.event_id, event.event_id().as_str());
        assert_eq!(row.payload, event.payload());
        assert_eq!(row.seq, 1);
        assert_eq!(row.operation_id, None);
        assert_eq!(row.published_at, None);

        let stored = sqlx::query_as::<_, OutboxEventRow>(
            r#"
            SELECT
                event_id,
                payload,
                seq,
                operation_id,
                created_at,
                published_at, ack_outcome, ack_reason, acked_at, publish_attempts, next_publish_at
            FROM outbox_events
            WHERE event_id = $1
            "#,
        )
        .bind(event.event_id().as_str())
        .fetch_one(&pool)
        .await
        .expect("stored event must be readable");
        assert_eq!(stored.payload, event.payload());
        assert_eq!(stored.published_at, None);
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_enforces_payload_identity_and_size() {
        let pool = migrated_pool().await;
        let event = validated_event("01JZ0000000000000000000001", None);
        let mismatched = event.payload().replacen(
            "01JZ0000000000000000000001",
            "01JZ0000000000000000000002",
            1,
        );
        let mismatch_result =
            sqlx::query("INSERT INTO outbox_events (event_id, payload) VALUES ($1, $2)")
                .bind(event.event_id().as_str())
                .bind(mismatched)
                .execute(&pool)
                .await;
        assert!(mismatch_result.is_err());

        let oversized = serde_json::json!({
            "event_id": event.event_id().as_str(),
            "operation_id": null,
            "padding": "x".repeat(65_536),
        })
        .to_string();
        let oversized_result =
            sqlx::query("INSERT INTO outbox_events (event_id, payload) VALUES ($1, $2)")
                .bind(event.event_id().as_str())
                .bind(oversized)
                .execute(&pool)
                .await;
        assert!(oversized_result.is_err());
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_allows_multiple_events_per_operation() {
        let pool = migrated_pool().await;
        let repository = OutboxRepository::new();
        let operation_id = "01JZ000000000000000000000X";
        let first = validated_event("01JZ0000000000000000000001", Some(operation_id));
        let second = validated_event("01JZ0000000000000000000002", Some(operation_id));
        let mut tx = pool.begin().await.expect("transaction must begin");

        repository
            .insert(&mut tx, &first)
            .await
            .expect("first correlated event must insert");
        repository
            .insert(&mut tx, &second)
            .await
            .expect("second correlated event must insert");
        tx.commit().await.expect("transaction must commit");

        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM outbox_events WHERE operation_id = $1",
        )
        .bind(operation_id)
        .fetch_one(&pool)
        .await
        .expect("correlated events must be countable");
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_pending_rows_are_ordered_by_sequence() {
        let pool = migrated_pool().await;
        let repository = OutboxRepository::new();
        let ids = [
            "01JZ0000000000000000000003",
            "01JZ0000000000000000000001",
            "01JZ0000000000000000000002",
        ];
        let mut tx = pool.begin().await.expect("transaction must begin");
        for id in ids {
            let event = validated_event(id, None);
            repository
                .insert(&mut tx, &event)
                .await
                .expect("pending event must insert");
        }
        tx.commit().await.expect("transaction must commit");

        let pending = sqlx::query_scalar::<_, String>(
            "SELECT event_id FROM outbox_events WHERE published_at IS NULL ORDER BY seq",
        )
        .fetch_all(&pool)
        .await
        .expect("pending rows must be readable");
        assert_eq!(pending, ids);
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_admin_queries_filter_count_and_paginate_without_claiming() {
        let pool = migrated_pool().await;
        let repository = OutboxRepository::new();
        let first_id = "01JZ0000000000000000000001";
        let second_id = "01JZ0000000000000000000002";
        let third_id = "01JZ0000000000000000000003";
        let operation_id = "01JZ000000000000000000000X";
        let mut tx = pool.begin().await.expect("transaction must begin");

        repository
            .insert(&mut tx, &validated_event(first_id, None))
            .await
            .expect("first event must insert");
        repository
            .insert(&mut tx, &validated_event(second_id, None))
            .await
            .expect("second event must insert");
        repository
            .insert(&mut tx, &validated_event(third_id, Some(operation_id)))
            .await
            .expect("correlated event must insert");
        tx.commit().await.expect("transaction must commit");

        sqlx::query(
            "UPDATE outbox_events
             SET published_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE event_id = $1",
        )
        .bind(second_id)
        .execute(&pool)
        .await
        .expect("second event must be marked published");

        let all = repository
            .query(&pool, &OutboxEventFilter::default(), 10, 0)
            .await
            .expect("events must be queryable");
        assert_eq!(
            all.iter()
                .map(|row| row.event_id.as_str())
                .collect::<Vec<_>>(),
            vec![third_id, second_id, first_id]
        );

        let published_filter = OutboxEventFilter {
            status: Some(crate::ent::OutboxStatus::Published),
            ..OutboxEventFilter::default()
        };
        let published = repository
            .query(&pool, &published_filter, 10, 0)
            .await
            .expect("published events must be queryable");
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].event_id, second_id);
        assert_eq!(
            repository
                .count(&pool, &published_filter)
                .await
                .expect("published events must be countable"),
            1
        );

        let operation_filter = OutboxEventFilter {
            operation_id: Some(operation_id.to_string()),
            status: Some(crate::ent::OutboxStatus::Pending),
            ..OutboxEventFilter::default()
        };
        let correlated = repository
            .query(&pool, &operation_filter, 10, 0)
            .await
            .expect("correlated pending events must be queryable");
        assert_eq!(correlated.len(), 1);
        assert_eq!(correlated[0].event_id, third_id);

        let page = repository
            .query(&pool, &OutboxEventFilter::default(), 1, 1)
            .await
            .expect("events must support offset pagination");
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].event_id, second_id);

        let by_id = repository
            .get_by_event_id(&pool, first_id)
            .await
            .expect("event lookup must succeed")
            .expect("event must exist");
        assert_eq!(by_id.event_id, first_id);
        assert_eq!(by_id.published_at, None);
    }

    #[tokio::test]
    async fn audit_outbox_sqlite_rollback_leaves_no_event() {
        let pool = migrated_pool().await;
        let repository = OutboxRepository::new();
        let event = validated_event("01JZ0000000000000000000001", None);
        let mut tx = pool.begin().await.expect("transaction must begin");
        repository
            .insert(&mut tx, &event)
            .await
            .expect("event must insert before rollback");
        tx.rollback().await.expect("transaction must roll back");

        let count =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM outbox_events WHERE event_id = $1")
                .bind(event.event_id().as_str())
                .fetch_one(&pool)
                .await
                .expect("outbox count must be readable");
        assert_eq!(count, 0);
    }
}

#[cfg(all(test, feature = "postgres"))]
mod postgres_tests {
    use sqlx::Connection;

    use super::*;
    use crate::ent::{
        AuditActor, AuditOperation, AuditResource, AuditScopeSelector, AuditService,
        RawAuditEventBuilder,
    };

    static POSTGRES_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/postgres");

    pub(super) fn database_url() -> String {
        dotenvy::dotenv().ok();
        std::env::var("TEST_DATABASE_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .expect("TEST_DATABASE_URL or DATABASE_URL must be set")
    }

    pub(super) fn validated_event(event_id: &str) -> ValidatedAuditEvent {
        RawAuditEventBuilder::new()
            .event_id(AuditId::parse(event_id).expect("test event id must be valid"))
            .occurred_at(
                "2026-07-19T10:00:00Z"
                    .parse()
                    .expect("test timestamp must be valid"),
            )
            .scope(AuditScopeSelector::control_plane())
            .actor(AuditActor::new("system"))
            .service(AuditService::stargate())
            .resource(AuditResource::new("user", "user-123"))
            .action("user.updated")
            .operation(AuditOperation::Update)
            .build()
            .expect("test event must validate")
    }

    pub(super) async fn isolated_connection() -> (sqlx::PgConnection, String) {
        let mut connection = sqlx::PgConnection::connect(&database_url())
            .await
            .expect("PostgreSQL test connection must open");
        let schema = format!(
            "audit_a2_{}",
            ulid::Ulid::generate().to_string().to_ascii_lowercase()
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA \"{schema}\"")))
            .execute(&mut connection)
            .await
            .expect("isolated PostgreSQL schema must be created");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET search_path TO \"{schema}\", public"
        )))
        .execute(&mut connection)
        .await
        .expect("isolated PostgreSQL search path must be selected");
        // The historical init migration checks enum names database-wide rather
        // than per schema. Shadow them locally so the final DROP TYPE can never
        // resolve and remove a type from `public` when this test runs against a
        // shared developer database.
        sqlx::query(
            "CREATE TYPE action_type AS ENUM ('create', 'update', 'delete', 'read', 'login', 'logout')",
        )
        .execute(&mut connection)
        .await
        .expect("isolated action_type must be created");
        sqlx::query(
            "CREATE TYPE actor_type AS ENUM ('admin', 'admin_key', 'user', 'api_key', 'system', 'anonymous')",
        )
        .execute(&mut connection)
        .await
        .expect("isolated actor_type must be created");
        (connection, schema)
    }

    pub(super) async fn drop_isolated_schema(connection: &mut sqlx::PgConnection, schema: &str) {
        sqlx::query("SET search_path TO public")
            .execute(&mut *connection)
            .await
            .expect("PostgreSQL search path must reset");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA \"{schema}\" CASCADE"
        )))
        .execute(connection)
        .await
        .expect("isolated PostgreSQL schema must be removed");
    }

    #[tokio::test]
    #[ignore = "requires a live PostgreSQL test database"]
    async fn backlog_and_retention_are_bounded_and_skip_locked_published_rows() {
        let (mut connection, schema) = isolated_connection().await;
        POSTGRES_MIGRATOR
            .run_direct(None, &mut connection, false)
            .await
            .unwrap();
        let repo = OutboxRepository::new();
        assert_eq!(
            repo.backlog(&mut connection).await.unwrap().pending_events,
            0
        );
        assert_eq!(
            repo.backlog(&mut connection).await.unwrap().oldest_pending,
            None
        );
        let event = validated_event("01JZ0000000000000000000001");
        sqlx::query(
            "INSERT INTO outbox_events (event_id, payload, created_at, published_at)
            SELECT lpad(i::text, 26, '0'),
                jsonb_set($1::jsonb, '{event_id}', to_jsonb(lpad(i::text, 26, '0')))::text,
                '2026-01-01'::timestamptz,
                CASE WHEN i <= 1002 THEN '2026-01-02'::timestamptz
                     WHEN i = 1003 THEN '2026-11-01'::timestamptz ELSE NULL END
            FROM generate_series(1, 1004) i",
        )
        .bind(event.payload())
        .execute(&mut connection)
        .await
        .unwrap();
        let backlog = repo.backlog(&mut connection).await.unwrap();
        assert_eq!(backlog.pending_events, 1);
        assert_eq!(
            backlog.oldest_pending.unwrap().to_string(),
            "2026-01-01T00:00:00Z"
        );
        let mut locker = sqlx::PgConnection::connect(&database_url()).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET search_path TO \"{schema}\", public"
        )))
        .execute(&mut locker)
        .await
        .unwrap();
        let mut lock = locker.begin().await.unwrap();
        sqlx::query("SELECT seq FROM outbox_events WHERE seq = 1 FOR UPDATE")
            .fetch_one(&mut *lock)
            .await
            .unwrap();
        let before = "2026-10-01T00:00:00Z".parse().unwrap();
        assert_eq!(
            repo.prune_published(&mut connection, before).await.unwrap(),
            1000
        );
        assert_eq!(
            repo.prune_published(&mut connection, before).await.unwrap(),
            1
        );
        assert_eq!(
            repo.prune_published(&mut connection, before).await.unwrap(),
            0
        );
        lock.rollback().await.unwrap();
        assert_eq!(
            repo.prune_published(&mut connection, before).await.unwrap(),
            1
        );
        assert_eq!(repo.backlog(&mut connection).await.unwrap(), backlog);
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(remaining, 2);
        drop(locker);
        drop_isolated_schema(&mut connection, &schema).await;
    }

    #[tokio::test]
    #[ignore = "requires a live PostgreSQL test database"]
    async fn audit_outbox_postgres_migrates_blank_schema() {
        let (mut connection, schema) = isolated_connection().await;
        POSTGRES_MIGRATOR
            .run_direct(None, &mut connection, false)
            .await
            .expect("PostgreSQL migrations must apply to a blank schema");

        let columns = sqlx::query_scalar::<_, String>(
            r#"
            SELECT column_name::text
            FROM information_schema.columns
            WHERE table_schema = current_schema()
              AND table_name = 'outbox_events'
            ORDER BY ordinal_position
            "#,
        )
        .fetch_all(&mut connection)
        .await
        .expect("PostgreSQL outbox columns must be readable");
        assert_eq!(
            columns,
            vec![
                "event_id",
                "payload",
                "seq",
                "operation_id",
                "created_at",
                "published_at",
                "ack_outcome",
                "ack_reason",
                "acked_at",
                "publish_attempts",
                "next_publish_at",
            ]
        );
        drop_isolated_schema(&mut connection, &schema).await;
    }

    #[tokio::test]
    #[ignore = "requires a live PostgreSQL test database"]
    async fn audit_outbox_postgres_claims_in_order_and_marks_published() {
        let _guard = crate::OUTBOX_CLAIM_LOCK.lock().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database_url())
            .await
            .expect("PostgreSQL test pool must connect");
        POSTGRES_MIGRATOR
            .run(&pool)
            .await
            .expect("PostgreSQL migrations must apply");
        let repository = OutboxRepository::new();
        let first_id = AuditId::new().to_string();
        let second_id = AuditId::new().to_string();
        let first = validated_event(&first_id);
        let second = validated_event(&second_id);
        let mut insert_tx = pool.begin().await.expect("insert transaction must begin");
        let first_row = repository
            .insert(&mut insert_tx, &first)
            .await
            .expect("first PostgreSQL event must insert");
        let second_row = repository
            .insert(&mut insert_tx, &second)
            .await
            .expect("second PostgreSQL event must insert");
        insert_tx
            .commit()
            .await
            .expect("insert transaction must commit");
        assert!(first_row.seq < second_row.seq);

        let mut claim_tx = pool.begin().await.expect("claim transaction must begin");
        let claimed = repository
            .claim_unpublished(&mut claim_tx, 100_000)
            .await
            .expect("PostgreSQL pending events must claim");
        let own_rows = claimed
            .iter()
            .filter(|row| row.event_id == first_id || row.event_id == second_id)
            .collect::<Vec<_>>();
        assert_eq!(own_rows.len(), 2);
        assert!(own_rows[0].seq < own_rows[1].seq);
        let own_seqs = own_rows.iter().map(|row| row.seq).collect::<Vec<_>>();
        repository
            .mark_published(&mut claim_tx, &own_seqs)
            .await
            .expect("claimed PostgreSQL events must mark published");
        claim_tx
            .commit()
            .await
            .expect("claim transaction must commit");

        let published = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM outbox_events WHERE event_id = ANY($1) AND published_at IS NOT NULL",
        )
        .bind(&[first_id.as_str(), second_id.as_str()][..])
        .fetch_one(&pool)
        .await
        .expect("published PostgreSQL rows must be countable");
        assert_eq!(published, 2);

        sqlx::query("DELETE FROM outbox_events WHERE event_id = ANY($1)")
            .bind(&[first_id.as_str(), second_id.as_str()][..])
            .execute(&pool)
            .await
            .expect("PostgreSQL test rows must be removed");
        pool.close().await;
    }
}
