use super::relay::{invalid_config, parse_positive_i64};
use crate::obs::telemetry;
use db::Timestamp;
use db::ent::{ArchiveAcknowledgement, ArchiveOutcome, AuditId, OutboxPublishPolicy};
use db::service::Service;
use jiff::SignedDuration;
use std::io;
use std::time::Duration;
use store::{RedisStore, StoreError, StreamId, StreamMessage};

const CONSUMER: &str = "relay";
const START: StreamId = StreamId {
    millis: 0,
    sequence: 0,
};
const BATCH: usize = 100;
const ROUNDS: usize = 4;
const MAX_REASON_BYTES: usize = 128;

/// Bounded metric values; archive-provided reasons never become attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcknowledgementOutcome {
    Updated,
    AlreadyFinal,
    UnknownEvent,
    UnknownVersion,
    Invalid,
    SqlError,
    Deleted,
}

impl AcknowledgementOutcome {
    pub(crate) const ALL: [Self; 7] = [
        Self::Updated,
        Self::AlreadyFinal,
        Self::UnknownEvent,
        Self::UnknownVersion,
        Self::Invalid,
        Self::SqlError,
        Self::Deleted,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::AlreadyFinal => "already_final",
            Self::UnknownEvent => "unknown_event",
            Self::UnknownVersion => "unknown_version",
            Self::Invalid => "invalid",
            Self::SqlError => "sql_error",
            Self::Deleted => "deleted",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ArchiveConfig {
    pub stream: String,
    pub group: String,
    pub policy: OutboxPublishPolicy,
    pub republish_batch: i64,
}

impl ArchiveConfig {
    pub(super) fn from_lookup(
        lookup: &mut impl FnMut(&str) -> io::Result<Option<String>>,
        raw_stream: &str,
    ) -> io::Result<Option<Self>> {
        let stream = lookup("AUDIT_ACK_STREAM")?.unwrap_or_default();
        if !stream.is_empty() && (!stream.ends_with(".stargate") || stream == raw_stream) {
            return Err(invalid_config(
                "AUDIT_ACK_STREAM",
                &stream,
                "a key ending in .stargate and different from AUDIT_REDIS_STREAM",
            ));
        }
        let group = lookup("AUDIT_ACK_GROUP")?.unwrap_or_else(|| "stargate-relay".into());
        if group.trim().is_empty() {
            return Err(invalid_config(
                "AUDIT_ACK_GROUP",
                &group,
                "a non-empty group name",
            ));
        }
        let timeout = seconds(lookup, "AUDIT_ACK_TIMEOUT_SECS", "900")?;
        let backoff = seconds(lookup, "AUDIT_ACK_BACKOFF_MAX_SECS", "21600")?;
        if backoff < timeout {
            return Err(invalid_config(
                "AUDIT_ACK_BACKOFF_MAX_SECS",
                &backoff.as_secs().to_string(),
                "at least AUDIT_ACK_TIMEOUT_SECS",
            ));
        }
        let batch = lookup("AUDIT_REPUBLISH_BATCH")?.unwrap_or_else(|| "100".into());
        let republish_batch = parse_positive_i64("AUDIT_REPUBLISH_BATCH", &batch)?;
        let attempts = lookup("AUDIT_PUBLISH_MAX_ATTEMPTS")?.unwrap_or_else(|| "10".into());
        let max_attempts = attempts
            .parse::<i32>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                invalid_config(
                    "AUDIT_PUBLISH_MAX_ATTEMPTS",
                    &attempts,
                    "a positive 32-bit integer",
                )
            })?;
        let policy =
            OutboxPublishPolicy::new(timeout, backoff, max_attempts).map_err(io::Error::other)?;
        Ok((!stream.is_empty()).then_some(Self {
            stream,
            group,
            policy,
            republish_batch,
        }))
    }
}

fn seconds(
    lookup: &mut impl FnMut(&str) -> io::Result<Option<String>>,
    name: &str,
    default: &str,
) -> io::Result<Duration> {
    let value = lookup(name)?.unwrap_or_else(|| default.into());
    let seconds = parse_positive_i64(name, &value)?;
    if Timestamp::now()
        .to_jiff()
        .checked_add(SignedDuration::from_secs(seconds))
        .is_err()
    {
        return Err(invalid_config(
            name,
            &value,
            "a representable timeout in seconds",
        ));
    }
    Ok(Duration::from_secs(seconds as u64))
}

#[derive(Default)]
pub(super) struct AcknowledgementReader {
    group_created: bool,
    failing: bool,
}

impl AcknowledgementReader {
    /// Publication of new events is independent of the acknowledgement stream.
    pub(super) async fn caught_up(
        &mut self,
        svc: &Service,
        store: &RedisStore,
        config: &ArchiveConfig,
    ) -> bool {
        let result = self.read(svc, store, config).await;
        match result {
            Ok(()) if self.failing => {
                tracing::info!("Audit archive acknowledgement reader caught up")
            }
            Err(ref error) if !self.failing => {
                tracing::warn!(%error, "Audit republication deferred while archive acknowledgements are incomplete");
            }
            _ => {}
        }
        self.failing = result.is_err();
        result.is_ok()
    }

    async fn read(
        &mut self,
        svc: &Service,
        store: &RedisStore,
        config: &ArchiveConfig,
    ) -> anyhow::Result<()> {
        if !self.group_created {
            store
                .create_stream_group(&config.stream, &config.group)
                .await?;
            self.group_created = true;
        }

        let result = drain(svc, store, config).await;
        if matches!(
            result.as_ref().err().and_then(|error| error.downcast_ref()),
            Some(StoreError::NoGroup)
        ) {
            self.group_created = false;
            store
                .create_stream_group(&config.stream, &config.group)
                .await?;
            self.group_created = true;
            return drain(svc, store, config).await;
        }
        result
    }
}

async fn drain(svc: &Service, store: &RedisStore, config: &ArchiveConfig) -> anyhow::Result<()> {
    let mut fresh_exhausted = false;
    for _ in 0..ROUNDS {
        let messages = store
            .read_stream_group(&config.stream, &config.group, CONSUMER, BATCH)
            .await?;
        if messages.is_empty() {
            fresh_exhausted = true;
            break;
        }
        apply(svc, store, config, messages).await?;
    }

    // After draining new entries, replay the shared consumer's pending list.
    // Another replica can have read an acknowledgement but still be waiting
    // for SQL. Zero idle recovers it immediately, and SQL serializes duplicate
    // acknowledgements. A nonzero idle would hide it from the republish guard.
    let mut cursor = START;
    for _ in 0..ROUNDS {
        let claimed = store
            .auto_claim_stream(
                &config.stream,
                &config.group,
                CONSUMER,
                Duration::ZERO,
                cursor,
                BATCH,
            )
            .await?;
        telemetry::record_audit_acknowledgements(
            AcknowledgementOutcome::Deleted,
            claimed.deleted_ids.len() as u64,
        );
        cursor = claimed.next;
        apply(svc, store, config, claimed.messages).await?;
        if cursor == START {
            break;
        }
    }

    anyhow::ensure!(
        fresh_exhausted && cursor == START,
        "audit acknowledgement read limit reached"
    );
    Ok(())
}

async fn apply(
    svc: &Service,
    store: &RedisStore,
    config: &ArchiveConfig,
    messages: Vec<StreamMessage>,
) -> anyhow::Result<()> {
    if messages.is_empty() {
        return Ok(());
    }

    let mut acknowledgements = Vec::with_capacity(messages.len());
    let mut invalid = 0;
    for message in &messages {
        match parse(message) {
            Ok(acknowledgement) => acknowledgements.push(acknowledgement),
            Err(outcome) => {
                invalid += 1;
                telemetry::record_audit_acknowledgements(outcome, 1);
            }
        }
    }
    let result = if acknowledgements.is_empty() {
        Default::default()
    } else {
        match svc.acknowledge_outbox_events(&acknowledgements).await {
            Ok(result) => result,
            Err(error) => {
                telemetry::record_audit_acknowledgements(
                    AcknowledgementOutcome::SqlError,
                    acknowledgements.len() as u64,
                );
                return Err(error);
            }
        }
    };
    for (outcome, count) in [
        (AcknowledgementOutcome::Updated, result.updated),
        (AcknowledgementOutcome::AlreadyFinal, result.already_final),
        (AcknowledgementOutcome::UnknownEvent, result.unknown),
    ] {
        telemetry::record_audit_acknowledgements(outcome, count);
    }
    for (event_id, reason) in result.dead_lettered {
        tracing::warn!(%event_id, reason = reason.as_deref().unwrap_or("unknown"), "Audit event was dead-lettered by the archive");
    }
    if invalid > 0 || result.unknown > 0 {
        tracing::debug!(
            invalid,
            unknown = result.unknown,
            "Discarded audit archive acknowledgements"
        );
    }

    let ids: Vec<_> = messages.into_iter().map(|message| message.id).collect();
    store
        .acknowledge_stream(&config.stream, &config.group, &ids)
        .await?;
    Ok(())
}

fn parse(message: &StreamMessage) -> Result<ArchiveAcknowledgement, AcknowledgementOutcome> {
    let version = message
        .fields
        .iter()
        .find(|(name, _)| name == b"version")
        .and_then(|(_, value)| std::str::from_utf8(value).ok())
        .ok_or(AcknowledgementOutcome::Invalid)?;
    if version != "1" {
        return Err(AcknowledgementOutcome::UnknownVersion);
    }
    parse_v1(message).ok_or(AcknowledgementOutcome::Invalid)
}

fn parse_v1(message: &StreamMessage) -> Option<ArchiveAcknowledgement> {
    let field = |key: &[u8]| {
        let (_, value) = message.fields.iter().find(|(name, _)| name == key)?;
        std::str::from_utf8(value).ok()
    };
    let event_id = AuditId::parse(field(b"event_id")?).ok()?.to_string();
    let (outcome, reason) = match (field(b"outcome")?, message.fields.len()) {
        ("stored", 4) => (ArchiveOutcome::Stored, None),
        ("duplicate", 4) => (ArchiveOutcome::Duplicate, None),
        ("dead_lettered", 5) => (
            ArchiveOutcome::DeadLettered,
            Some(safe_reason(field(b"reason")?)),
        ),
        _ => return None,
    };
    let acked_at = utc_timestamp(field(b"acked_at")?)?;
    Some(ArchiveAcknowledgement {
        event_id,
        outcome,
        reason,
        acked_at,
    })
}

fn utc_timestamp(value: &str) -> Option<Timestamp> {
    // The archive contract uses RFC 3339 in UTC. Jiff also accepts broader
    // ISO 8601 forms, so check the wire shape before parsing the instant.
    let utc = value
        .strip_suffix(['Z', 'z'])
        .or_else(|| value.strip_suffix("+00:00"))
        .or_else(|| value.strip_suffix("-00:00"))?;
    let (datetime, fraction) = utc.split_at_checked(19)?;
    let bytes = datetime.as_bytes();
    for (index, byte) in bytes.iter().copied().enumerate() {
        let valid = match index {
            4 | 7 => byte == b'-',
            10 => matches!(byte, b'T' | b't'),
            13 | 16 => byte == b':',
            _ => byte.is_ascii_digit(),
        };
        if !valid {
            return None;
        }
    }
    if !fraction.is_empty() {
        let digits = fraction.strip_prefix('.')?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    value.parse().ok()
}

fn safe_reason(reason: &str) -> String {
    if reason.is_empty()
        || !reason
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return "unknown".into();
    }
    reason[..reason.len().min(MAX_REASON_BYTES)].into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledgement_classification_distinguishes_versions_from_invalid_entries() {
        let mut message = StreamMessage {
            id: START,
            fields: [
                ("version", "1"),
                ("event_id", "01JZ0000000000000000000001"),
                ("outcome", "stored"),
                ("acked_at", "2026-12-01T10:00:00Z"),
            ]
            .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .to_vec(),
        };
        assert_eq!(parse(&message).unwrap().outcome, ArchiveOutcome::Stored);
        message.fields[0].1 = b"2".to_vec();
        assert_eq!(
            parse(&message).unwrap_err(),
            AcknowledgementOutcome::UnknownVersion
        );
        message.fields[0].1 = vec![255];
        assert_eq!(
            parse(&message).unwrap_err(),
            AcknowledgementOutcome::Invalid
        );
        message.fields.remove(0);
        assert_eq!(
            parse(&message).unwrap_err(),
            AcknowledgementOutcome::Invalid
        );
        message.fields.push((b"version".to_vec(), b"1".to_vec()));
        message.fields[0].1 = b"invalid-id".to_vec();
        assert_eq!(
            parse(&message).unwrap_err(),
            AcknowledgementOutcome::Invalid
        );
    }
}
