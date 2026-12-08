use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Exclusive position in descending creation-time and primary-key order.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListCursor {
    pub created_at: DateTime<Utc>,
    pub id: String,
}

#[derive(Default)]
pub struct SearchPage<'a> {
    pub query: Option<&'a str>,
    pub before: Option<&'a ListCursor>,
    pub limit: i64,
}

#[derive(Clone, Copy)]
pub enum ApiKeyOwner {
    User,
    ServiceAccount,
}

#[derive(Default)]
pub struct ApiKeyFilter<'a> {
    pub owner: Option<ApiKeyOwner>,
    pub user_id: Option<&'a str>,
    pub service_account_id: Option<&'a str>,
}
