use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

#[derive(sqlx::FromRow, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthClient {
    pub client_id: String,
    #[serde(skip_serializing)]
    pub client_secret_hash: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub enabled: bool,
    pub token_endpoint_auth_method: String,
    pub grant_types: sqlx::types::Json<Vec<String>>,
    pub response_types: sqlx::types::Json<Vec<String>>,
    pub redirect_uris: sqlx::types::Json<Vec<String>>,
    /// Where RP-Initiated Logout may send the browser afterwards (exact match).
    pub post_logout_redirect_uris: sqlx::types::Json<Vec<String>>,
    /// Back-Channel Logout endpoint that receives logout tokens.
    pub backchannel_logout_uri: Option<String>,
    /// Logout tokens must carry `sid` (always true for Stargate's tokens).
    pub backchannel_logout_session_required: bool,
    /// Login-initiation endpoint (OIDC Core 1.0 §4): where Stargate sends a
    /// user after a flow that began in this app.
    pub initiate_login_uri: Option<String>,
    /// Public JWK Set for `private_key_jwt` client authentication.
    pub jwks: Option<sqlx::types::Json<Value>>,
    /// URL serving that JWK Set instead (exclusive with `jwks`).
    pub jwks_uri: Option<String>,
    pub scopes: sqlx::types::Json<Vec<String>>,
    pub audiences: sqlx::types::Json<Vec<String>>,
    pub attrs: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl OAuthClient {
    pub(crate) const COLUMNS: &str = "\
        client_id, client_secret_hash, name, description, enabled, token_endpoint_auth_method, \
        grant_types, response_types, redirect_uris, post_logout_redirect_uris, \
        backchannel_logout_uri, backchannel_logout_session_required, initiate_login_uri, jwks, \
        jwks_uri, scopes, audiences, attrs, created_at, updated_at";

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client_id: String,
        client_secret_hash: Option<String>,
        name: String,
        description: Option<String>,
        token_endpoint_auth_method: String,
        grant_types: Vec<String>,
        response_types: Vec<String>,
        redirect_uris: Vec<String>,
        scopes: Vec<String>,
        audiences: Vec<String>,
        attrs: Value,
    ) -> Self {
        let now = Timestamp::now();
        Self {
            client_id,
            client_secret_hash,
            name,
            description,
            enabled: true,
            token_endpoint_auth_method,
            grant_types: sqlx::types::Json(grant_types),
            response_types: sqlx::types::Json(response_types),
            redirect_uris: sqlx::types::Json(redirect_uris),
            post_logout_redirect_uris: sqlx::types::Json(Vec::new()),
            backchannel_logout_uri: None,
            backchannel_logout_session_required: false,
            initiate_login_uri: None,
            jwks: None,
            jwks_uri: None,
            scopes: sqlx::types::Json(scopes),
            audiences: sqlx::types::Json(audiences),
            attrs,
            created_at: now,
            updated_at: now,
        }
    }

    /// Set (or clear) the public JWK Set of a `private_key_jwt` client.
    pub fn set_jwks(&mut self, jwks: Option<Value>) {
        self.jwks = jwks.map(sqlx::types::Json);
    }
}

/// An admin-key request tried to mutate an OAuth client whose stored or
/// proposed attributes require a super-admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OAuthClientSuperAdminRequired;

impl fmt::Display for OAuthClientSuperAdminRequired {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OAuth client mutation requires a super-admin")
    }
}

impl std::error::Error for OAuthClientSuperAdminRequired {}
