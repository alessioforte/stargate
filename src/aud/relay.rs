//! Audit outbox relay (cluster only).
//!
//! A single background task per process tails `outbox_events` and ships each
//! immutable stored payload to Redis Streams. Rows are claimed with `FOR UPDATE
//! SKIP LOCKED`, so several relay nodes can drain the backlog concurrently.
//! Delivery is **at-least-once**: a crash between the stream append and the
//! `published_at` commit re-ships the byte-identical payload, so consumers must
//! deduplicate on the `event_id` inside it.

use super::{
    acknowledgements::{AcknowledgementReader, ArchiveConfig},
    backpressure::{at_capacity, trim_boundary},
    status::{self, AuditStatus, PauseReason},
};
use crate::obs::telemetry;
use db::Timestamp;
use db::ent::{OutboxEventRow, OutboxPublishPolicy};
use db::service::{OutboxClaim, Service};
use jiff::SignedDuration;
use once_cell::sync::OnceCell;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::{RedisStore, StreamEntry, StreamId};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tracing::Instrument;

const DEFAULT_BATCH: i64 = 256;
const DEFAULT_INTERVAL_MS: u64 = 1000;
const DEFAULT_STREAM: &str = "audit.raw";
const DEFAULT_STREAM_MAXLEN: usize = 100_000;

/// Backoff floor applied after a failed batch (DB or broker error).
const BACKOFF_BASE: Duration = Duration::from_millis(500);
/// Backoff ceiling; the relay never sleeps longer than this between retries.
const BACKOFF_MAX: Duration = Duration::from_secs(30);

struct RelayHandle {
    shutdown: Arc<Notify>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

static RELAY: OnceCell<RelayHandle> = OnceCell::new();

#[derive(Debug, Clone)]
pub(super) struct RelayConfig {
    pub(super) stream: String,
    pub(super) maxlen: Option<usize>,
    pub(super) batch: i64,
    pub(super) idle: Duration,
    pub(super) groups: Vec<String>,
    pub(super) retention: Option<SignedDuration>,
    pub(super) archive: Option<ArchiveConfig>,
}

impl RelayConfig {
    fn from_env() -> io::Result<Self> {
        Self::from_lookup(env_value)
    }

    pub(super) fn from_lookup(
        mut lookup: impl FnMut(&str) -> io::Result<Option<String>>,
    ) -> io::Result<Self> {
        let batch = match lookup("AUDIT_RELAY_BATCH")? {
            Some(value) => parse_positive_i64("AUDIT_RELAY_BATCH", &value)?,
            None => DEFAULT_BATCH,
        };
        let interval_ms = match lookup("AUDIT_RELAY_INTERVAL_MS")? {
            Some(value) => parse_positive_u64("AUDIT_RELAY_INTERVAL_MS", &value)?,
            None => DEFAULT_INTERVAL_MS,
        };
        let stream = match lookup("AUDIT_REDIS_STREAM")? {
            Some(value) => parse_stream("AUDIT_REDIS_STREAM", value)?,
            None => DEFAULT_STREAM.to_string(),
        };
        let maxlen = match lookup("AUDIT_STREAM_MAXLEN")? {
            Some(value) => Some(parse_usize("AUDIT_STREAM_MAXLEN", &value)?).filter(|n| *n > 0),
            None => Some(DEFAULT_STREAM_MAXLEN),
        };

        let groups = parse_groups(
            lookup("AUDIT_STREAM_CONSUMER_GROUPS")?
                .as_deref()
                .unwrap_or(""),
        )?;
        let retention_value = lookup("AUDIT_OUTBOX_RETENTION")?.unwrap_or_else(|| "30d".into());
        let retention = if retention_value == "none" {
            None
        } else {
            let duration = tools::parse_duration(&retention_value).map_err(|_| {
                invalid_config(
                    "AUDIT_OUTBOX_RETENTION",
                    &retention_value,
                    "a duration or none",
                )
            })?;
            // Ensure subtracting the configured retention cannot overflow UTC.
            let duration = SignedDuration::try_from(duration)
                .ok()
                .filter(|duration| Timestamp::now().to_jiff().checked_sub(*duration).is_ok())
                .ok_or_else(|| {
                    invalid_config(
                        "AUDIT_OUTBOX_RETENTION",
                        &retention_value,
                        "a representable retention duration",
                    )
                })?;
            Some(duration)
        };
        Ok(Self {
            archive: ArchiveConfig::from_lookup(&mut lookup, &stream)?,
            groups,
            retention,
            stream,
            maxlen,
            batch,
            idle: Duration::from_millis(interval_ms),
        })
    }
}

/// Start the relay task, unless disabled via `AUDIT_RELAY_ENABLED=false`.
pub fn spawn() -> io::Result<()> {
    let config = RelayConfig::from_env()?;
    telemetry::register_audit_observers();
    if !relay_enabled()? {
        tracing::info!("Audit relay disabled (AUDIT_RELAY_ENABLED=false)");
        return Ok(());
    }
    if RELAY.get().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "audit relay already started",
        ));
    }
    if config.archive.is_some() && config.groups.is_empty() {
        tracing::warn!(
            "Audit archive acknowledgements enabled without protected consumer groups; set AUDIT_STREAM_CONSUMER_GROUPS to avoid resending events still queued"
        );
    }

    telemetry::initialize_audit_counters(config.archive.is_some());
    let shutdown = Arc::new(Notify::new());
    let handle = tokio::spawn(run(shutdown.clone(), config));
    let relay = RelayHandle {
        shutdown,
        handle: Mutex::new(Some(handle)),
    };

    if let Err(relay) = RELAY.set(relay) {
        if let Some(handle) = relay.handle.into_inner() {
            handle.abort();
        }
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "audit relay already started",
        ));
    }
    Ok(())
}

/// Signal the relay to stop and wait for the in-flight batch to finish.
///
/// Stopping mid-backlog is safe: unpublished rows stay in the table and are
/// re-claimed when a relay next runs.
pub async fn shutdown() {
    if let Some(relay) = RELAY.get() {
        relay.shutdown.notify_one();
        let mut guard = relay.handle.lock().await;
        if let Some(handle) = guard.take() {
            let _ = handle.await;
        }
        tracing::info!("Audit relay shut down");
    }
}

async fn run(shutdown: Arc<Notify>, config: RelayConfig) {
    let svc = crate::data::db::service();
    let store = crate::data::store::use_store();

    tracing::info!(
        stream = %config.stream,
        batch = config.batch,
        idle_ms = config.idle.as_millis() as u64,
        maxlen = ?config.maxlen,
        "Audit relay started"
    );

    // `delay` is how long to wait before the next attempt: zero to drain a full
    // backlog as fast as the DB and broker allow, `idle` once caught up, and the
    // current `backoff` after a failure. The `biased` select polls shutdown
    // first every iteration, so even a continuous backlog never starves it.
    let mut delay = Duration::ZERO;
    let mut backoff = BACKOFF_BASE;
    let mut state = AuditStatus {
        relay: "running",
        ..AuditStatus::default()
    };
    status::update(&state);
    let mut last_backlog = None;
    let mut last_prune = None;
    let mut previous_pause = None;
    let mut archive = ArchiveCycle::default();

    loop {
        tokio::select! {
            biased;
            _ = shutdown.notified() => break,
            _ = tokio::time::sleep(delay) => {}
        }

        let started = Instant::now();
        let result = async {
            if last_backlog.is_none_or(|last: Instant| last.elapsed() >= config.idle) {
                let backlog = svc.outbox_backlog().await?;
                state.pending_events = backlog.pending_events as u64;
                state.oldest_pending_age_secs = backlog.oldest_pending.map_or(0.0, |oldest|
                    (Timestamp::now() - oldest).as_millis().max(0) as f64 / 1000.0);
                last_backlog = Some(Instant::now());
            }
            if let Some(retention) = config.retention
                && last_prune.is_none_or(|last: Instant| last.elapsed() >= Duration::from_secs(600)) {
                let before = Timestamp::now().to_jiff().checked_sub(retention)
                    .map(Timestamp::from)
                    .map_err(|_| anyhow::anyhow!("Audit retention is outside the UTC range"))?;
                let mut total = 0;
                loop {
                    let count = tokio::select! {
                        biased;
                        _ = shutdown.notified() => { shutdown.notify_one(); return Ok(None); },
                        result = prune(&svc, &config, before) => result?,
                    };
                    total += count;
                    telemetry::record_audit_outbox_pruned(count);
                    if count < 1000 { break; }
                }
                last_prune = Some(Instant::now());
                if total > 0 { tracing::info!(count = total, "Audit outbox rows pruned"); }
            }
            let result = relay_checked_once(&svc, store, &config, &mut state, &mut archive).await;
            let pause = state.pause_reason;
            if pause != previous_pause {
                if let Some(reason) = pause { tracing::warn!(reason = reason.as_str(), "Audit relay paused"); }
                else if previous_pause.is_some() { tracing::info!("Audit relay resumed"); }
                previous_pause = pause;
            }
            result
        }.instrument(tracing::debug_span!("audit.relay.batch", stream = %config.stream, batch = config.batch)).await;

        match result {
            Ok(None) => {
                delay = config.idle;
                backoff = BACKOFF_BASE;
            }
            Ok(Some(count)) => {
                telemetry::record_audit_relay_batch(
                    telemetry::AuditRelayOutcome::Success,
                    count,
                    started.elapsed(),
                );
                backoff = BACKOFF_BASE;
                delay = if count as i64 >= config.batch {
                    Duration::ZERO
                } else {
                    config.idle
                };
            }
            Err(error) => {
                state.relay = "failing";
                state.pause_reason = None;
                telemetry::record_audit_relay_batch(
                    telemetry::AuditRelayOutcome::Error,
                    0,
                    started.elapsed(),
                );
                tracing::warn!(
                    %error,
                    backoff_ms = backoff.as_millis() as u64,
                    "Audit relay batch failed; backing off"
                );
                delay = backoff;
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
        status::update(&state);
    }

    tracing::info!("Audit relay stopped");
}

pub(super) async fn prune(
    svc: &Service,
    config: &RelayConfig,
    before: Timestamp,
) -> anyhow::Result<u64> {
    if config.archive.is_some() {
        svc.prune_archived_outbox(before).await
    } else {
        svc.prune_published_outbox(before).await
    }
}

#[derive(Default)]
pub(super) struct ArchiveCycle {
    reader: AcknowledgementReader,
    last_republish: Option<Instant>,
    boundary: DelayedBoundary,
    pub(super) diagnostics: super::diagnostics::ArchiveDiagnostics,
}

#[derive(Default)]
struct DelayedBoundary {
    waiting: Option<(Instant, Timestamp)>,
    ready: Option<Timestamp>,
}

impl DelayedBoundary {
    fn observe(&mut self, now: Instant, boundary: Timestamp, delay: Duration) {
        // A group can return to an older entry, or Redis's clock can lag ours.
        // Lower both cutoffs to protect the current queue and keep their age.
        if let Some((_, waiting)) = &mut self.waiting {
            *waiting = (*waiting).min(boundary);
        }
        self.ready = self.ready.map(|ready| ready.min(boundary));
        // Keep two samples regardless of the polling rate during a backlog.
        // Each candidate ages for a full delay before it can permit retries.
        if self
            .waiting
            .is_none_or(|(observed, _)| now.duration_since(observed) >= delay)
        {
            self.ready = self.waiting.map(|(_, previous)| previous);
            self.waiting = Some((now, boundary));
        }
    }
}

/// Do not claim SQL rows until all configured groups permit publication.
pub(super) async fn relay_checked_once(
    svc: &Service,
    store: &RedisStore,
    config: &RelayConfig,
    state: &mut AuditStatus,
    archive: &mut ArchiveCycle,
) -> anyhow::Result<Option<usize>> {
    if let Err(error) = archive.diagnostics.refresh(svc, config, state).await {
        tracing::warn!(%error, "Audit archive diagnostics could not be refreshed");
    }
    let observed_at = (config.archive.is_some() && !config.groups.is_empty()).then(Timestamp::now);
    let check = check_stream(store, config, state).await;
    let caught_up = if let Some(settings) = &config.archive {
        // Observe the raw stream before reading acknowledgements. The archive
        // writes its acknowledgement before releasing the raw entry.
        if let Some(observed_at) = observed_at {
            match &check {
                Ok(check) if check.pause != Some(PauseReason::GroupMissing) => {
                    let delay_ms = settings.policy.timeout_millis().min(60_000);
                    let boundary = check
                        .oldest_unconfirmed
                        .and_then(|id| i64::try_from(id.millis).ok())
                        .and_then(|millis| jiff::Timestamp::from_millisecond(millis).ok())
                        .map_or(observed_at, |at| observed_at.min(at.into()));
                    archive.boundary.observe(
                        Instant::now(),
                        boundary - SignedDuration::from_millis(delay_ms),
                        Duration::from_millis(delay_ms as u64),
                    );
                }
                _ => archive.boundary = DelayedBoundary::default(),
            }
        }
        archive.reader.caught_up(svc, store, settings).await
    } else {
        false
    };

    let pause = check?.pause;
    state.pause_reason = pause;
    state.relay = if pause.is_some() { "paused" } else { "running" };
    if pause.is_some() {
        return Ok(None);
    }
    let maxlen = if config.groups.is_empty() {
        config.maxlen
    } else {
        None
    };
    let claim = svc.claim_unpublished_outbox_events(config.batch).await?;
    let policy = config.archive.as_ref().map(|settings| &settings.policy);
    let published = publish(claim, store, &config.stream, maxlen, policy).await?;
    if caught_up && let Some(settings) = &config.archive {
        let length = state
            .stream_length
            .unwrap_or_default()
            .saturating_add(published as u64);
        let published_before = archive.boundary.ready;
        if (config.groups.is_empty()
            || published_before.is_some()
                && !at_capacity(length, config.maxlen, settings.republish_batch))
            && archive
                .last_republish
                .is_none_or(|last| last.elapsed() >= config.idle)
        {
            archive.last_republish = Some(Instant::now());
            let claim = svc
                .claim_outbox_republish(
                    settings.republish_batch,
                    &settings.policy,
                    published_before,
                )
                .await?;
            let count = publish(claim, store, &config.stream, maxlen, policy).await?;
            telemetry::record_audit_republished(count);
            if count > 0 {
                tracing::debug!(count, "Audit outbox rows republished");
            }
        }
    }
    Ok(Some(published))
}

pub(super) struct StreamCheck {
    pub(super) pause: Option<PauseReason>,
    oldest_unconfirmed: Option<StreamId>,
}

/// Refresh the safe trim boundary even while paused, so acknowledgements allow recovery.
pub(super) async fn check_stream(
    store: &RedisStore,
    config: &RelayConfig,
    state: &mut AuditStatus,
) -> anyhow::Result<StreamCheck> {
    state.oldest_unconfirmed_age_secs = None;
    let mut oldest = None;
    if !config.groups.is_empty() {
        let groups = store.stream_groups(&config.stream, &config.groups).await?;
        let boundary = match trim_boundary(groups.as_deref(), &config.groups) {
            Ok(Some(boundary)) => boundary,
            Err(reason) => {
                state.stream_length = Some(store.stream_length(&config.stream).await?);
                return Ok(StreamCheck {
                    pause: Some(reason),
                    oldest_unconfirmed: None,
                });
            }
            Ok(None) => unreachable!("configured groups always have a boundary"),
        };
        store.trim_stream_before(&config.stream, boundary).await?;
        for group in groups.as_deref().unwrap_or_default() {
            let candidate = match group.oldest_pending {
                Some(id) => Some(id),
                None => {
                    store
                        .first_stream_id_after(&config.stream, group.last_delivered)
                        .await?
                }
            };
            if let Some(id) = candidate {
                oldest = Some(oldest.map_or(id, |old: store::StreamId| old.min(id)));
            }
        }
        let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        state.oldest_unconfirmed_age_secs =
            Some(oldest.map_or(0.0, |id| now.saturating_sub(id.millis) as f64 / 1000.0));
    }
    let length = store.stream_length(&config.stream).await?;
    state.stream_length = Some(length);
    Ok(StreamCheck {
        pause: (!config.groups.is_empty() && at_capacity(length, config.maxlen, config.batch))
            .then_some(PauseReason::ConsumerBacklog),
        oldest_unconfirmed: oldest,
    })
}

fn parse_groups(value: &str) -> io::Result<Vec<String>> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let mut groups = Vec::new();
    for name in value.split(',').map(str::trim) {
        if name.is_empty() || groups.iter().any(|group| group == name) {
            return Err(invalid_config(
                "AUDIT_STREAM_CONSUMER_GROUPS",
                value,
                "distinct non-empty comma-separated group names",
            ));
        }
        groups.push(name.to_owned());
    }
    Ok(groups)
}

/// Claim one batch, ship it, and mark it published. Returns the number of rows
/// relayed (`0` when the backlog is empty).
async fn publish(
    claim: OutboxClaim,
    store: &RedisStore,
    stream: &str,
    maxlen: Option<usize>,
    policy: Option<&OutboxPublishPolicy>,
) -> anyhow::Result<usize> {
    if claim.is_empty() {
        return Ok(0);
    }

    let entries: Vec<StreamEntry> = claim.rows().iter().map(to_entry).collect();
    let count = entries.len();

    // Publish first, commit second. If the publish fails the claim is dropped
    // here (transaction rollback) and nothing is marked published; if the commit
    // fails the rows are simply re-claimed and re-shipped later.
    store.xadd_batch(stream, maxlen, &entries).await?;
    match policy {
        Some(policy) => claim.commit_with_acknowledgements(policy).await?,
        None => claim.commit_published().await?,
    }

    Ok(count)
}

/// Map an outbox row to the shared Redis contract without parsing or rebuilding
/// its immutable raw-event payload.
fn to_entry(row: &OutboxEventRow) -> StreamEntry {
    StreamEntry::new(vec![("payload".to_string(), row.payload.clone())])
}

fn relay_enabled() -> io::Result<bool> {
    match env_value("AUDIT_RELAY_ENABLED")? {
        None => Ok(true),
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(true),
            "false" | "0" | "no" | "off" => Ok(false),
            _ => Err(invalid_config(
                "AUDIT_RELAY_ENABLED",
                &value,
                "a boolean (true/false, 1/0, yes/no, or on/off)",
            )),
        },
    }
}

pub(super) fn enabled() -> bool {
    relay_enabled().unwrap_or(false)
}

fn env_value(name: &str) -> io::Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must contain valid Unicode data"),
        )),
    }
}

pub(super) fn parse_positive_i64(name: &str, value: &str) -> io::Result<i64> {
    value
        .parse::<i64>()
        .ok()
        .filter(|parsed| *parsed > 0)
        .ok_or_else(|| invalid_config(name, value, "a positive integer"))
}

fn parse_positive_u64(name: &str, value: &str) -> io::Result<u64> {
    value
        .parse::<u64>()
        .ok()
        .filter(|parsed| *parsed > 0)
        .ok_or_else(|| invalid_config(name, value, "a positive integer"))
}

fn parse_usize(name: &str, value: &str) -> io::Result<usize> {
    value
        .parse::<usize>()
        .map_err(|_| invalid_config(name, value, "a non-negative integer"))
}

fn parse_stream(name: &str, value: String) -> io::Result<String> {
    if value.trim().is_empty() {
        Err(invalid_config(name, &value, "a non-empty Redis stream key"))
    } else {
        Ok(value)
    }
}

pub(super) fn invalid_config(name: &str, value: &str, expected: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{name} must be {expected}; got {value:?}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn older_stream_boundary_lowers_samples_without_restarting_the_delay() {
        let start = Instant::now();
        let delay = Duration::from_secs(60);
        let latest = Timestamp::from_second(100).unwrap();
        let earlier = Timestamp::from_second(99).unwrap();
        let earliest = Timestamp::from_second(98).unwrap();
        let mut samples = DelayedBoundary::default();

        samples.observe(start, latest, delay);
        samples.observe(start + delay - Duration::from_millis(1), earlier, delay);
        assert_eq!(samples.ready, None);

        samples.observe(start + delay, latest, delay);
        assert_eq!(samples.ready, Some(earlier));

        samples.observe(start + delay + Duration::from_millis(1), earliest, delay);
        assert_eq!(samples.ready, Some(earliest));
        assert_eq!(samples.waiting, Some((start + delay, earliest)));
    }

    fn row(payload: &str) -> OutboxEventRow {
        OutboxEventRow {
            event_id: "01JZ0000000000000000000001".to_string(),
            payload: payload.to_string(),
            seq: 42,
            operation_id: Some("01JZ000000000000000000000X".to_string()),
            created_at: Timestamp::now(),
            published_at: None,
            ack_outcome: None,
            ack_reason: None,
            acked_at: None,
            publish_attempts: 0,
            next_publish_at: None,
        }
    }

    fn config(values: &[(&str, &str)]) -> io::Result<RelayConfig> {
        let values = values
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect::<HashMap<_, _>>();
        RelayConfig::from_lookup(|name| Ok(values.get(name).cloned()))
    }

    #[test]
    fn audit_relay_entry_contains_only_the_unchanged_payload() {
        let payload = "{ \"event_id\" : \"01JZ0000000000000000000001\", \"x\": [1,2] }\n";
        let entry = to_entry(&row(payload));
        assert_eq!(
            entry.fields,
            vec![("payload".to_string(), payload.to_string())]
        );
    }

    #[test]
    fn audit_relay_retry_reuses_the_same_entry_without_local_metadata() {
        let row = row(r#"{"event_id":"01JZ0000000000000000000001"}"#);
        let first = to_entry(&row);
        let retry = to_entry(&row);
        assert_eq!(retry.fields, first.fields);
        assert_eq!(retry.fields.len(), 1);
        assert!(!retry.fields[0].1.contains("\"seq\""));
    }

    #[test]
    fn groups_and_retention_are_validated_at_startup() {
        assert_eq!(
            config(&[("AUDIT_STREAM_CONSUMER_GROUPS", "archive, search")])
                .unwrap()
                .groups,
            ["archive", "search"]
        );
        for groups in [",", "archive,", ",archive", "archive, archive", "  "] {
            assert!(config(&[("AUDIT_STREAM_CONSUMER_GROUPS", groups)]).is_err());
        }
        assert_eq!(
            config(&[("AUDIT_OUTBOX_RETENTION", "none")])
                .unwrap()
                .retention,
            None
        );
        assert_eq!(
            config(&[("AUDIT_OUTBOX_RETENTION", "2h")])
                .unwrap()
                .retention,
            Some(SignedDuration::from_hours(2))
        );
        for value in [
            "",
            "forever",
            "-1d",
            "9223372036854775807w",
            "9223372036854775807ms",
        ] {
            assert!(config(&[("AUDIT_OUTBOX_RETENTION", value)]).is_err());
        }
    }

    #[test]
    fn audit_relay_config_defaults_to_the_shared_stream_contract() {
        let config = config(&[]).unwrap();
        assert_eq!(config.stream, "audit.raw");
        assert_eq!(config.maxlen, Some(100_000));
        assert_eq!(config.batch, 256);
        assert_eq!(config.idle, Duration::from_secs(1));
        assert!(config.groups.is_empty());
        assert_eq!(config.retention, Some(SignedDuration::from_hours(30 * 24)));
        assert!(config.archive.is_none());
    }

    #[test]
    fn audit_relay_config_uses_the_configured_redis_stream() {
        assert_eq!(
            config(&[("AUDIT_REDIS_STREAM", "audit.configured")])
                .unwrap()
                .stream,
            "audit.configured"
        );
    }

    #[test]
    fn archive_settings_validate_at_startup() {
        let archive = config(&[("AUDIT_ACK_STREAM", "audit.acks.stargate")])
            .unwrap()
            .archive
            .unwrap();
        assert_eq!(archive.group, "stargate-relay");
        assert_eq!(archive.policy.timeout_millis(), 900_000);
        assert_eq!(archive.policy.delay_millis(10), 21_600_000);
        assert_eq!(archive.policy.max_attempts(), 10);
        assert_eq!(archive.republish_batch, 100);
        assert!(
            config(&[("AUDIT_ACK_STREAM", "")])
                .unwrap()
                .archive
                .is_none()
        );

        for (variable, value) in [
            ("AUDIT_ACK_STREAM", "audit.acks.other"),
            ("AUDIT_ACK_STREAM", " "),
            ("AUDIT_ACK_GROUP", ""),
            ("AUDIT_ACK_TIMEOUT_SECS", "0"),
            ("AUDIT_ACK_TIMEOUT_SECS", "9223372036854775807"),
            ("AUDIT_ACK_BACKOFF_MAX_SECS", "0"),
            ("AUDIT_ACK_BACKOFF_MAX_SECS", "899"),
            ("AUDIT_ACK_BACKOFF_MAX_SECS", "9223372036854775807"),
            ("AUDIT_REPUBLISH_BATCH", "-1"),
            ("AUDIT_PUBLISH_MAX_ATTEMPTS", "2147483648"),
            ("AUDIT_PUBLISH_MAX_ATTEMPTS", "0"),
        ] {
            let error = config(&[(variable, value)]).unwrap_err();
            assert!(error.to_string().contains(variable), "{error}");
        }
        let error = config(&[
            ("AUDIT_REDIS_STREAM", "audit.acks.stargate"),
            ("AUDIT_ACK_STREAM", "audit.acks.stargate"),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("AUDIT_ACK_STREAM"));
    }

    #[test]
    fn audit_relay_config_validates_batch_interval_stream_and_trimming() {
        for values in [
            vec![("AUDIT_RELAY_BATCH", "0")],
            vec![("AUDIT_RELAY_BATCH", "many")],
            vec![("AUDIT_RELAY_INTERVAL_MS", "0")],
            vec![("AUDIT_RELAY_INTERVAL_MS", "soon")],
            vec![("AUDIT_REDIS_STREAM", "  ")],
            vec![("AUDIT_STREAM_MAXLEN", "unbounded")],
        ] {
            assert!(config(&values).is_err(), "accepted {values:?}");
        }
        assert_eq!(
            config(&[("AUDIT_STREAM_MAXLEN", "0")]).unwrap().maxlen,
            None
        );
    }

    #[tokio::test]
    #[ignore = "requires dedicated AUDIT_RELAY_TEST_DATABASE_URL and AUDIT_RELAY_TEST_REDIS_URL services"]
    async fn audit_relay_live_redis_contract_failure_and_duplicate_retry() -> anyhow::Result<()> {
        use db::DbStore;
        use db::ent::{
            CredentialType, Profile, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
        };

        let database_url = std::env::var("AUDIT_RELAY_TEST_DATABASE_URL")
            .expect("AUDIT_RELAY_TEST_DATABASE_URL must name a dedicated PostgreSQL database");
        let redis_url = std::env::var("AUDIT_RELAY_TEST_REDIS_URL")
            .expect("AUDIT_RELAY_TEST_REDIS_URL must name a dedicated Redis service");
        let svc = db::service::init(&database_url)
            .await
            .expect("initialize relay test database");
        svc.migrate().await.expect("apply relay test migrations");
        let store = RedisStore::new(&redis_url)
            .await
            .expect("initialize relay test Redis store");
        let suffix = ulid::Ulid::generate().to_string().to_ascii_lowercase();
        let stream = format!("audit.raw.test.{suffix}");
        let failure_stream = format!("audit.raw.test.failure.{suffix}");

        let client = redis::Client::open(redis_url.as_str()).expect("open Redis test client");
        let mut redis = client
            .get_multiplexed_async_connection()
            .await
            .expect("connect Redis test client");
        let _: usize = redis::cmd("DEL")
            .arg(&stream)
            .arg(&failure_stream)
            .query_async(&mut redis)
            .await
            .expect("clear relay test keys");

        async fn create_event(svc: &Service, tag: &str, request_id: &str) -> anyhow::Result<()> {
            let context = TrustedAuditContext::admin_control_plane(
                TrustedAdminActor::admin("01JZ000000000000000000000A"),
                TrustedAuditRequest::from_http(request_id.to_string(), None, None, None),
            );
            svc.create_user(
                Profile::new(format!("{tag}@example.com"), tag.to_string()),
                CredentialType::Password,
                "AUDIT_RELAY_LIVE_TEST_PASSWORD_HASH",
                None,
                context,
            )
            .await?;
            Ok(())
        }

        fn has_request_id(row: &OutboxEventRow, request_id: &str) -> bool {
            serde_json::from_str::<serde_json::Value>(&row.payload)
                .ok()
                .is_some_and(|payload| {
                    payload["request"]["request_id"].as_str() == Some(request_id)
                })
        }

        async fn expected_row(svc: &Service, request_id: &str) -> OutboxEventRow {
            let claim = svc
                .claim_unpublished_outbox_events(100_000)
                .await
                .expect("claim relay test event");
            let row = claim
                .rows()
                .iter()
                .find(|row| has_request_id(row, request_id))
                .cloned()
                .expect("find relay test event in claim");
            drop(claim);
            row
        }

        async fn xrange(
            connection: &mut redis::aio::MultiplexedConnection,
            stream: &str,
        ) -> Vec<(String, Vec<(String, String)>)> {
            redis::cmd("XRANGE")
                .arg(stream)
                .arg("-")
                .arg("+")
                .query_async(connection)
                .await
                .expect("read relay test stream")
        }

        let success_request = ulid::Ulid::generate().to_string();
        create_event(&svc, &format!("relay-success-{suffix}"), &success_request)
            .await
            .expect("create success event");
        let success_row = expected_row(&svc, &success_request).await;
        let claim = svc.claim_unpublished_outbox_events(100_000).await?;
        assert!(publish(claim, &store, &stream, None, None).await? > 0);
        let success_entries = xrange(&mut redis, &stream).await;
        assert!(success_entries.iter().any(|(_, fields)| {
            fields.len() == 1 && fields[0].0 == "payload" && fields[0].1 == success_row.payload
        }));

        let retry_request = ulid::Ulid::generate().to_string();
        create_event(&svc, &format!("relay-retry-{suffix}"), &retry_request)
            .await
            .expect("create retry event");
        let first_claim = svc
            .claim_unpublished_outbox_events(100_000)
            .await
            .expect("claim first retry attempt");
        let retry_row = first_claim
            .rows()
            .iter()
            .find(|row| has_request_id(row, &retry_request))
            .cloned()
            .expect("find retry event");
        let first_entries = first_claim.rows().iter().map(to_entry).collect::<Vec<_>>();
        store
            .xadd_batch(&stream, None, &first_entries)
            .await
            .expect("publish first retry attempt");
        drop(first_claim);

        let retry_claim = svc
            .claim_unpublished_outbox_events(100_000)
            .await
            .expect("claim duplicate retry attempt");
        let retried_row = retry_claim
            .rows()
            .iter()
            .find(|row| row.event_id == retry_row.event_id)
            .expect("retry must reclaim the same event");
        assert_eq!(retried_row.payload, retry_row.payload);
        let retry_entries = retry_claim.rows().iter().map(to_entry).collect::<Vec<_>>();
        store
            .xadd_batch(&stream, None, &retry_entries)
            .await
            .expect("publish duplicate retry attempt");
        retry_claim
            .commit_published()
            .await
            .expect("mark successful retry published");
        let entries = xrange(&mut redis, &stream).await;
        assert_eq!(
            entries
                .iter()
                .filter(|(_, fields)| {
                    fields.len() == 1
                        && fields[0].0 == "payload"
                        && fields[0].1 == retry_row.payload
                })
                .count(),
            2
        );

        let failure_request = ulid::Ulid::generate().to_string();
        create_event(&svc, &format!("relay-failure-{suffix}"), &failure_request)
            .await
            .expect("create failure event");
        let failure_row = expected_row(&svc, &failure_request).await;
        let failure_claim = svc
            .claim_unpublished_outbox_events(100_000)
            .await
            .expect("claim failure event");
        let failure_entries = failure_claim
            .rows()
            .iter()
            .map(to_entry)
            .collect::<Vec<_>>();
        let _: () = redis::cmd("SET")
            .arg(&failure_stream)
            .arg("wrong-type")
            .query_async(&mut redis)
            .await
            .expect("create wrong-type Redis destination");
        assert!(
            store
                .xadd_batch(&failure_stream, None, &failure_entries)
                .await
                .is_err(),
            "Redis WRONGTYPE must fail the handoff"
        );
        drop(failure_claim);
        let pending_claim = svc
            .claim_unpublished_outbox_events(100_000)
            .await
            .expect("reclaim event after Redis failure");
        assert!(
            pending_claim
                .rows()
                .iter()
                .any(|row| row.event_id == failure_row.event_id),
            "Redis failure must leave the row pending"
        );
        drop(pending_claim);

        let _: usize = redis::cmd("DEL")
            .arg(&stream)
            .arg(&failure_stream)
            .query_async(&mut redis)
            .await
            .expect("remove relay test keys");
        Ok(())
    }
}
