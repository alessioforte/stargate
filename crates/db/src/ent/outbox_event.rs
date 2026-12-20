use crate::Timestamp;

#[derive(sqlx::FromRow, Debug, Clone, Eq, PartialEq)]
pub struct OutboxEventRow {
    pub event_id: String,
    pub payload: String,
    pub seq: i64,
    pub operation_id: Option<String>,
    pub created_at: Timestamp,
    pub published_at: Option<Timestamp>,
    pub ack_outcome: Option<ArchiveOutcome>,
    pub ack_reason: Option<String>,
    pub acked_at: Option<Timestamp>,
    pub publish_attempts: i32,
    pub next_publish_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct OutboxEventFilter {
    pub event_id: Option<String>,
    pub operation_id: Option<String>,
    pub status: Option<OutboxStatus>,
}

/// Global unpublished outbox backlog, without loading event payloads.
#[derive(sqlx::FromRow, Debug, Clone, PartialEq, Eq)]
pub struct OutboxBacklog {
    pub pending_events: i64,
    pub oldest_pending: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    Pending,
    Published,
    Archived,
    DeadLettered,
}

impl OutboxStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Published => "published",
            Self::Archived => "archived",
            Self::DeadLettered => "dead_lettered",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ArchiveOutcome {
    Stored,
    Duplicate,
    DeadLettered,
}

impl OutboxEventRow {
    pub fn status(&self) -> OutboxStatus {
        match self.ack_outcome {
            Some(ArchiveOutcome::Stored | ArchiveOutcome::Duplicate) => OutboxStatus::Archived,
            Some(ArchiveOutcome::DeadLettered) => OutboxStatus::DeadLettered,
            None if self.published_at.is_some() => OutboxStatus::Published,
            None => OutboxStatus::Pending,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArchiveAcknowledgement {
    pub event_id: String,
    pub outcome: ArchiveOutcome,
    pub reason: Option<String>,
    pub acked_at: Timestamp,
}

/// Counts each acknowledgement, including repeated event IDs in a batch.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ArchiveAcknowledgementResult {
    pub updated: u64,
    pub already_final: u64,
    pub unknown: u64,
    /// Event IDs and reasons of rejections recorded in this batch.
    pub dead_lettered: Vec<(String, Option<String>)>,
}

/// Only rows awaiting an archive outcome contribute to backlog and age;
/// rejected rows are counted separately. Age uses creation time, not publication time.
#[derive(Debug, sqlx::FromRow, PartialEq, Eq)]
pub struct OutboxArchiveBacklog {
    pub unarchived_events: i64,
    pub oldest_unarchived: Option<Timestamp>,
    pub dead_lettered_events: i64,
    pub exhausted_events: i64,
}

/// Validated bounds shared by initial publication and subsequent attempts.
#[derive(Debug, Clone)]
pub struct OutboxPublishPolicy {
    timeout_millis: i64,
    backoff_max_millis: i64,
    max_attempts: i32,
}

impl OutboxPublishPolicy {
    pub fn new(
        timeout: std::time::Duration,
        backoff_max: std::time::Duration,
        max_attempts: i32,
    ) -> anyhow::Result<Self> {
        let timeout_millis = i64::try_from(timeout.as_millis())?;
        let backoff_max_millis = i64::try_from(backoff_max.as_millis())?;
        anyhow::ensure!(
            timeout_millis > 0 && backoff_max_millis >= timeout_millis && max_attempts > 0,
            "archive publication requires a positive timeout and attempt cap, and a backoff maximum at least equal to the timeout"
        );
        Ok(Self {
            timeout_millis,
            backoff_max_millis,
            max_attempts,
        })
    }

    pub fn max_attempts(&self) -> i32 {
        self.max_attempts
    }
    pub fn timeout_millis(&self) -> i64 {
        self.timeout_millis
    }
    pub fn delay_millis(&self, attempts: i32) -> i64 {
        let multiplier = 2_i64
            .checked_pow(attempts.saturating_sub(1) as u32)
            .unwrap_or(i64::MAX);
        self.timeout_millis
            .saturating_mul(multiplier)
            .min(self.backoff_max_millis)
    }
}
