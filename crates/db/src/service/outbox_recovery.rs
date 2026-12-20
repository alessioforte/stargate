use super::Service;
use crate::ent::{AuditId, OutboxExportFilter};
use anyhow::Result;

impl Service {
    pub async fn export_outbox_ids(
        &self,
        filter: &OutboxExportFilter,
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<(i64, AuditId)>> {
        self.outbox
            .export_ids(&self.pool, filter, after_seq, limit)
            .await
    }
}

#[cfg(feature = "postgres")]
impl Service {
    /// Reset delivery state and append the control event in one transaction.
    /// A preview is a read-only count and never emits an event.
    pub async fn republish_outbox_events(
        &self,
        filter: &crate::ent::OutboxRepublishFilter,
        dry_run: bool,
    ) -> Result<crate::ent::OutboxStatusCounts> {
        use crate::ent::{
            AuditOperation, AuditResource, OutboxRepublishSelection, TrustedAuditContext,
        };
        use serde_json::json;

        if dry_run {
            return self.outbox.count_republish(&self.pool, filter).await;
        }
        let mut tx = self.pool.begin().await?;
        let counts = self.outbox.reset_for_republish(&mut tx, filter).await?;
        if counts.total() > 0 {
            let selection = match filter.selection() {
                OutboxRepublishSelection::PublishedWindow(window) => json!({
                    "published_since": window.since(), "published_until": window.until(),
                }),
                OutboxRepublishSelection::EventIds(ids) => json!({"event_id_count": ids.len()}),
            };
            let event = super::build_outbox_event(
                &TrustedAuditContext::system_control_plane(),
                crate::Timestamp::now(),
                AuditResource::new("audit_outbox", "outbox_events"),
                "audit_outbox.republished",
                AuditOperation::Update,
                None,
                None,
                json!({"selection": selection, "statuses": filter.statuses(),
                    "count": counts.total(), "counts": counts}),
            )?;
            self.outbox.insert(&mut tx, &event).await?;
        }
        tx.commit().await?;
        Ok(counts)
    }
}
