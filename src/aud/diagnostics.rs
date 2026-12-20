//! Archive backlog sampling is independent of the relay's fast drain loop.
use super::{relay::RelayConfig, status::AuditStatus};
use db::{Timestamp, service::Service};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct ArchiveDiagnostics {
    pub(super) last_sample: Option<Instant>,
}

impl ArchiveDiagnostics {
    pub(super) async fn refresh(
        &mut self,
        svc: &Service,
        config: &RelayConfig,
        state: &mut AuditStatus,
    ) -> anyhow::Result<()> {
        let Some(archive) = &config.archive else {
            return Ok(());
        };
        let interval = Duration::from_secs(30).max(config.idle.saturating_mul(2));
        if self
            .last_sample
            .is_some_and(|last| last.elapsed() < interval)
        {
            return Ok(());
        }
        // Throttle failed queries too; an unavailable archive must not turn a
        // continuous SQL backlog into a continuous stream of expensive counts.
        self.last_sample = Some(Instant::now());
        let backlog = svc
            .outbox_archive_backlog(archive.policy.max_attempts())
            .await?;
        state.unarchived_events = Some(backlog.unarchived_events as u64);
        state.oldest_unarchived_age_secs = Some(backlog.oldest_unarchived.map_or(0.0, |oldest| {
            (Timestamp::now() - oldest).as_millis().max(0) as f64 / 1000.0
        }));
        state.dead_lettered_events = Some(backlog.dead_lettered_events as u64);
        state.exhausted_events = Some(backlog.exhausted_events as u64);
        Ok(())
    }
}
