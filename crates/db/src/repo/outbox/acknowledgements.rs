use anyhow::{Result, ensure};

use super::OutboxRepository;
use crate::ent::{
    ArchiveAcknowledgement, ArchiveAcknowledgementResult, ArchiveOutcome, OutboxArchiveBacklog,
};

impl OutboxRepository {
    /// Lock every existing target in sequence order before applying the batch.
    /// A later successful archive may replace a rejection; success is final.
    pub async fn acknowledge(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        acknowledgements: &[ArchiveAcknowledgement],
    ) -> Result<ArchiveAcknowledgementResult> {
        let mut result = ArchiveAcknowledgementResult::default();
        if acknowledgements.is_empty() {
            return Ok(result);
        }
        for ack in acknowledgements {
            ensure!(
                ack.reason.as_ref().is_none_or(|s| s.len() <= 128),
                "archive acknowledgement reason exceeds 128 bytes"
            );
        }
        let mut query = sqlx::QueryBuilder::<crate::backend::Db>::new(
            "SELECT event_id, ack_outcome FROM outbox_events WHERE event_id IN (",
        );
        let mut ids = query.separated(", ");
        for ack in acknowledgements {
            ids.push_bind(&ack.event_id);
        }
        query
            .push(") ORDER BY seq ")
            .push(crate::backend::FOR_UPDATE);
        let rows: Vec<(String, Option<ArchiveOutcome>)> =
            query.build_query_as().fetch_all(&mut **tx).await?;
        let known: std::collections::HashSet<_> = rows.iter().map(|(id, _)| id.as_str()).collect();
        result.unknown = acknowledgements
            .iter()
            .filter(|ack| !known.contains(ack.event_id.as_str()))
            .count() as u64;
        for (event_id, mut outcome) in rows {
            for ack in acknowledgements
                .iter()
                .filter(|ack| ack.event_id == event_id)
            {
                if matches!(
                    outcome,
                    Some(ArchiveOutcome::Stored | ArchiveOutcome::Duplicate)
                ) || outcome == Some(ArchiveOutcome::DeadLettered)
                    && ack.outcome == ArchiveOutcome::DeadLettered
                {
                    result.already_final += 1;
                    continue;
                }
                sqlx::query(
                    "UPDATE outbox_events SET ack_outcome = $1, ack_reason = $2,
                    acked_at = $3, published_at = COALESCE(published_at, $3), next_publish_at = NULL
                    WHERE event_id = $4",
                )
                .bind(ack.outcome)
                .bind(if ack.outcome == ArchiveOutcome::DeadLettered {
                    ack.reason.as_deref()
                } else {
                    None
                })
                .bind(ack.acked_at)
                .bind(&event_id)
                .execute(&mut **tx)
                .await?;
                outcome = Some(ack.outcome);
                result.updated += 1;
            }
        }
        Ok(result)
    }

    pub async fn archive_backlog<'c, E>(
        &self,
        ex: E,
        max_attempts: i32,
    ) -> Result<OutboxArchiveBacklog>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        ensure!(
            max_attempts > 0,
            "maximum publish attempts must be positive"
        );
        Ok(sqlx::query_as(
            "SELECT
            COUNT(CASE WHEN ack_outcome IS NULL OR ack_outcome = 'dead_lettered' THEN 1 END) AS unarchived_events,
            MIN(CASE WHEN ack_outcome IS NULL OR ack_outcome = 'dead_lettered' THEN created_at END) AS oldest_unarchived,
            COUNT(CASE WHEN ack_outcome = 'dead_lettered' THEN 1 END) AS dead_lettered_events,
            COUNT(CASE WHEN ack_outcome IS NULL AND published_at IS NOT NULL
                AND CASE WHEN publish_attempts < 1 THEN 1 ELSE publish_attempts END >= $1
                THEN 1 END) AS exhausted_events FROM outbox_events",
        )
        .bind(max_attempts)
        .fetch_one(ex)
        .await?)
    }
}

#[cfg(feature = "postgres")]
impl OutboxRepository {
    pub async fn prune_archived<'c, E>(&self, ex: E, before: crate::Timestamp) -> Result<u64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        Ok(sqlx::query(
            "DELETE FROM outbox_events WHERE seq IN (
            SELECT seq FROM outbox_events WHERE ack_outcome IN ('stored', 'duplicate')
            AND acked_at < $1 ORDER BY acked_at, seq LIMIT 1000 FOR UPDATE SKIP LOCKED
        )",
        )
        .bind(before)
        .execute(ex)
        .await?
        .rows_affected())
    }

    pub async fn claim_republish(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        limit: i64,
        policy: &crate::ent::OutboxPublishPolicy,
        published_before: Option<crate::Timestamp>,
    ) -> Result<Vec<crate::ent::OutboxEventRow>> {
        ensure!(limit > 0, "outbox claim limit must be greater than zero");
        let rows = sqlx::query_as(
            "SELECT * FROM outbox_events
            WHERE published_at IS NOT NULL AND ack_outcome IS NULL
            AND GREATEST(publish_attempts, 1) < $1
            AND COALESCE(next_publish_at, published_at + $2::bigint * INTERVAL '1 millisecond') <= NOW()
            AND ($3::timestamptz IS NULL OR published_at < $3)
            ORDER BY seq LIMIT $4 FOR UPDATE SKIP LOCKED",
        )
        .bind(policy.max_attempts())
        .bind(policy.timeout_millis())
        .bind(published_before)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        for row in &rows {
            super::verify_row_payload_identity(row)?;
        }
        Ok(rows)
    }

    // Transaction start precedes the Redis ID, preserving conservative stream-boundary checks.
    pub async fn mark_published_with_acknowledgements(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        rows: &[crate::ent::OutboxEventRow],
        policy: &crate::ent::OutboxPublishPolicy,
    ) -> Result<()> {
        for row in rows {
            let attempts = if row.published_at.is_some() {
                row.publish_attempts.max(1)
            } else {
                row.publish_attempts
            };
            let attempts = attempts
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("publish attempt overflow"))?;
            sqlx::query("UPDATE outbox_events SET published_at = NOW(), publish_attempts = $1,
                next_publish_at = NOW() + $2::bigint * INTERVAL '1 millisecond' WHERE seq = $3 AND ack_outcome IS NULL")
                .bind(attempts).bind(policy.delay_millis(attempts)).bind(row.seq)
                .execute(&mut **tx).await?;
        }
        Ok(())
    }
}
