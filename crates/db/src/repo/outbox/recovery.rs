use anyhow::{Context, Result, ensure};
use sqlx::QueryBuilder;

use super::OutboxRepository;
use crate::backend::Db;
use crate::ent::{AuditId, OutboxExportFilter, OutboxStatus, OutboxTimeWindow};

fn push_statuses(query: &mut QueryBuilder<Db>, statuses: &[OutboxStatus]) {
    query.push(" AND (FALSE");
    for status in statuses {
        query.push(match status {
            OutboxStatus::Pending => " OR (published_at IS NULL AND ack_outcome IS NULL)",
            OutboxStatus::Published => " OR (published_at IS NOT NULL AND ack_outcome IS NULL)",
            OutboxStatus::Archived => " OR ack_outcome IN ('stored', 'duplicate')",
            OutboxStatus::DeadLettered => " OR ack_outcome = 'dead_lettered'",
        });
    }
    query.push(")");
}

fn push_window(query: &mut QueryBuilder<Db>, column: &'static str, window: OutboxTimeWindow) {
    if let Some(since) = window.since() {
        query
            .push(" AND ")
            .push(column)
            .push(" >= ")
            .push_bind(since);
    }
    if let Some(until) = window.until() {
        query
            .push(" AND ")
            .push(column)
            .push(" < ")
            .push_bind(until);
    }
}

impl OutboxRepository {
    /// Fetch only IDs and the sequence cursor, never event payloads.
    pub async fn export_ids<'c, E>(
        &self,
        ex: E,
        filter: &OutboxExportFilter,
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<(i64, AuditId)>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        ensure!(limit > 0, "outbox export page size must be positive");
        ensure!(after_seq >= 0, "outbox export cursor cannot be negative");
        let mut query =
            QueryBuilder::<Db>::new("SELECT seq, event_id FROM outbox_events WHERE seq > ");
        query.push_bind(after_seq);
        push_window(&mut query, "created_at", filter.created);
        push_statuses(&mut query, &filter.statuses);
        query.push(" ORDER BY seq LIMIT ").push_bind(limit);
        let rows: Vec<(i64, String)> = query.build_query_as().fetch_all(ex).await?;
        rows.into_iter()
            .map(|(seq, id)| {
                Ok((
                    seq,
                    AuditId::parse(id).context("invalid outbox event ID in export")?,
                ))
            })
            .collect()
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;
    use crate::ent::{OutboxRepublishFilter, OutboxRepublishSelection, OutboxStatusCounts};

    pub(super) fn push_selection(query: &mut QueryBuilder<Db>, filter: &OutboxRepublishFilter) {
        query.push(
            "SELECT seq, CASE WHEN ack_outcome IN ('stored', 'duplicate') THEN 'archived'
             WHEN ack_outcome = 'dead_lettered' THEN 'dead_lettered'
             ELSE 'published' END AS status FROM outbox_events
             WHERE NOT (published_at IS NULL AND ack_outcome IS NULL)",
        );
        match filter.selection() {
            OutboxRepublishSelection::PublishedWindow(window) => {
                push_window(query, "published_at", *window);
            }
            OutboxRepublishSelection::EventIds(ids) => {
                // TEXT compared directly with CHAR(26) casts the indexed column to text.
                // bpchar preserves the primary-key lookup without truncating input.
                let ids: Vec<_> = ids.iter().map(|id| id.as_str().to_owned()).collect();
                query
                    .push(" AND event_id = ANY(")
                    .push_bind(ids)
                    .push("::bpchar[])");
            }
        }
        push_statuses(query, filter.statuses());
    }

    fn counts(rows: Vec<(String, i64)>) -> Result<OutboxStatusCounts> {
        let mut result = OutboxStatusCounts::default();
        for (status, count) in rows {
            match status.as_str() {
                "published" => result.published = count,
                "archived" => result.archived = count,
                "dead_lettered" => result.dead_lettered = count,
                _ => anyhow::bail!("unexpected outbox recovery status {status}"),
            }
        }
        Ok(result)
    }

    impl OutboxRepository {
        pub async fn count_republish<'c, E>(
            &self,
            ex: E,
            filter: &OutboxRepublishFilter,
        ) -> Result<OutboxStatusCounts>
        where
            E: crate::backend::ReadExecutor<'c>,
        {
            let mut query = QueryBuilder::<Db>::new("SELECT status, COUNT(*) FROM (");
            push_selection(&mut query, filter);
            query.push(") selected GROUP BY status");
            counts(query.build_query_as().fetch_all(ex).await?)
        }

        pub async fn reset_for_republish(
            &self,
            tx: &mut crate::backend::Tx<'_>,
            filter: &OutboxRepublishFilter,
        ) -> Result<OutboxStatusCounts> {
            let mut query = QueryBuilder::<Db>::new("WITH selected AS MATERIALIZED (");
            push_selection(&mut query, filter);
            // Same lock order as acknowledgement batches; wait for in-flight relay work.
            query.push(
                " ORDER BY seq FOR UPDATE), reset AS (
                 UPDATE outbox_events AS event SET published_at = NULL, ack_outcome = NULL,
                 ack_reason = NULL, acked_at = NULL, publish_attempts = 0, next_publish_at = NULL
                 FROM selected WHERE event.seq = selected.seq RETURNING selected.status)
                 SELECT status, COUNT(*) FROM reset GROUP BY status",
            );
            counts(query.build_query_as().fetch_all(&mut **tx).await?)
        }
    }
}

#[cfg(test)]
mod tests;
