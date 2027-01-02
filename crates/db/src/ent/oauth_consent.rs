use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(sqlx::FromRow, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthConsent {
    pub id: String,
    pub client_id: String,
    pub user_id: String,
    pub scopes: sqlx::types::Json<Vec<String>>,
    pub audiences: sqlx::types::Json<Vec<String>>,
    pub granted_at: Timestamp,
    pub expires_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub attrs: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl OAuthConsent {
    pub(crate) const COLUMNS: &str = "\
        id, client_id, user_id, scopes, audiences, granted_at, expires_at, revoked_at, attrs, \
        created_at, updated_at";

    pub fn new(
        client_id: String,
        user_id: String,
        scopes: Vec<String>,
        audiences: Vec<String>,
        expires_at: Option<Timestamp>,
        attrs: Value,
    ) -> Self {
        let now = Timestamp::now();
        Self {
            id: ulid::Ulid::generate().to_string(),
            client_id,
            user_id,
            scopes: sqlx::types::Json(scopes),
            audiences: sqlx::types::Json(audiences),
            granted_at: now,
            expires_at,
            revoked_at: None,
            attrs,
            created_at: now,
            updated_at: now,
        }
    }
}
