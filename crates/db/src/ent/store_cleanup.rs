use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// Only idempotent revocations belong in this durable queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoreCleanupAction {
    UserSessions { user_id: String },
    OrganizationSessions { user_id: String, org_id: String },
    ApiKeys { hashes: Vec<String> },
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StoreCleanupRow {
    pub id: String,
    pub resource_kind: String,
    pub resource_id: String,
    pub payload: String,
    pub created_at: Timestamp,
    pub next_attempt_at: Timestamp,
    pub attempts: i64,
}

impl StoreCleanupRow {
    pub(crate) const COLUMNS: &str =
        "id, resource_kind, resource_id, payload, created_at, next_attempt_at, attempts";
}

#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub struct StoreCleanupBacklog {
    pub pending: i64,
    pub oldest_pending: Option<Timestamp>,
}
