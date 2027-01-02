use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A user's consent, before it is stored: the repository supplies the id and
/// the times.
#[derive(Debug, Clone)]
pub struct NewOAuthConsent {
    pub client_id: String,
    pub user_id: String,
    pub scopes: Vec<String>,
    pub audiences: Vec<String>,
    pub expires_at: Option<Timestamp>,
    pub attrs: Value,
}

/// A stored consent. Queries filter on `expires_at`, so a row they return has
/// not expired.
#[derive(sqlx::FromRow, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthConsent {
    pub id: String,
    pub client_id: String,
    pub user_id: String,
    pub scopes: sqlx::types::Json<Vec<String>>,
    pub audiences: sqlx::types::Json<Vec<String>>,
    pub granted_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
}

impl OAuthConsent {
    pub(crate) const COLUMNS: &str =
        "id, client_id, user_id, scopes, audiences, granted_at, revoked_at";
}
