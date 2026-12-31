use super::paging::{CursorResponse, SearchQuery};
use super::{
    authorization::{self, Permission},
    extract_json, extract_path, extract_query,
};
use crate::api::admin::take_admin_audit_context;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::oidc::client_url::{is_client_endpoint_url, is_loopback_host};
use crate::web::messages::{MessageCode, MessageResponse};
use axum::Json;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use db::ent::OAuthClient;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const AUTH_METHOD_NONE: &str = "none";
const AUTH_METHOD_CLIENT_SECRET_BASIC: &str = "client_secret_basic";
const AUTH_METHOD_CLIENT_SECRET_POST: &str = "client_secret_post";
const AUTH_METHOD_PRIVATE_KEY_JWT: &str = "private_key_jwt";
const GRANT_CLIENT_CREDENTIALS: &str = "client_credentials";
const GRANT_AUTHORIZATION_CODE: &str = "authorization_code";
const GRANT_REFRESH_TOKEN: &str = "refresh_token";
const RESPONSE_CODE: &str = "code";
const SCOPE_OFFLINE_ACCESS: &str = "offline_access";

#[derive(Serialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OAuthClientSchema {
    pub client_id: String,
    pub name: String,
    pub description: Option<String>,
    pub enabled: bool,
    pub token_endpoint_auth_method: String,
    pub grant_types: Vec<String>,
    pub response_types: Vec<String>,
    pub redirect_uris: Vec<String>,
    pub post_logout_redirect_uris: Vec<String>,
    pub backchannel_logout_uri: Option<String>,
    pub backchannel_logout_session_required: bool,
    /// Login-initiation endpoint of the app (OpenID Connect Core 1.0 §4).
    pub initiate_login_uri: Option<String>,
    /// Public JWK Set for `private_key_jwt`.
    pub jwks: Option<Value>,
    pub jwks_uri: Option<String>,
    pub scopes: Vec<String>,
    pub audiences: Vec<String>,
    pub attrs: Value,
    pub created_at: String,
    pub updated_at: String,
}

impl From<OAuthClient> for OAuthClientSchema {
    fn from(client: OAuthClient) -> Self {
        let created_at = client.created_at.to_string();
        let updated_at = client.updated_at.to_string();
        Self {
            client_id: client.client_id,
            name: client.name,
            description: client.description,
            enabled: client.enabled,
            token_endpoint_auth_method: client.token_endpoint_auth_method,
            grant_types: client.grant_types.0,
            response_types: client.response_types.0,
            redirect_uris: client.redirect_uris.0,
            post_logout_redirect_uris: client.post_logout_redirect_uris.0,
            backchannel_logout_uri: client.backchannel_logout_uri,
            backchannel_logout_session_required: client.backchannel_logout_session_required,
            initiate_login_uri: client.initiate_login_uri,
            jwks: client.jwks.map(|jwks| jwks.0),
            jwks_uri: client.jwks_uri,
            scopes: client.scopes.0,
            audiences: client.audiences.0,
            attrs: client.attrs,
            created_at,
            updated_at,
        }
    }
}

#[derive(Serialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateOAuthClientResponse {
    #[serde(flatten)]
    pub client: OAuthClientSchema,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

#[derive(Serialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RotateOAuthClientSecretResponse {
    #[serde(flatten)]
    pub client: OAuthClientSchema,
    pub client_secret: String,
}

#[derive(Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateOAuthClientRequest {
    #[serde(default)]
    pub client_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    pub grant_types: Vec<String>,
    #[serde(default)]
    pub response_types: Option<Vec<String>>,
    #[serde(default)]
    pub redirect_uris: Option<Vec<String>>,
    #[serde(default)]
    pub post_logout_redirect_uris: Option<Vec<String>>,
    #[serde(default)]
    pub backchannel_logout_uri: Option<String>,
    #[serde(default)]
    pub backchannel_logout_session_required: Option<bool>,
    /// Login-initiation endpoint of the app (OpenID Connect Core 1.0 §4).
    #[serde(default)]
    pub initiate_login_uri: Option<String>,
    /// `private_key_jwt`: the client's public JWK Set, or the URL serving it.
    #[serde(default)]
    pub jwks: Option<Value>,
    #[serde(default)]
    pub jwks_uri: Option<String>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub audiences: Option<Vec<String>>,
    #[serde(default)]
    pub attrs: Option<Value>,
}

#[derive(Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOAuthClientRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub token_endpoint_auth_method: String,
    pub grant_types: Vec<String>,
    #[serde(default)]
    pub response_types: Vec<String>,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub post_logout_redirect_uris: Vec<String>,
    #[serde(default)]
    pub backchannel_logout_uri: Option<String>,
    #[serde(default)]
    pub backchannel_logout_session_required: bool,
    #[serde(default)]
    pub initiate_login_uri: Option<String>,
    #[serde(default)]
    pub jwks: Option<Value>,
    #[serde(default)]
    pub jwks_uri: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub audiences: Vec<String>,
    #[serde(default)]
    pub attrs: Option<Value>,
}

#[derive(Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PatchOAuthClientRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    pub grant_types: Option<Vec<String>>,
    #[serde(default)]
    pub response_types: Option<Vec<String>>,
    #[serde(default)]
    pub redirect_uris: Option<Vec<String>>,
    #[serde(default)]
    pub post_logout_redirect_uris: Option<Vec<String>>,
    /// An empty string removes the endpoint.
    #[serde(default)]
    pub backchannel_logout_uri: Option<String>,
    #[serde(default)]
    pub backchannel_logout_session_required: Option<bool>,
    /// An empty string removes the endpoint.
    #[serde(default)]
    pub initiate_login_uri: Option<String>,
    /// Setting one of `jwks` / `jwksUri` clears the other.
    #[serde(default)]
    pub jwks: Option<Value>,
    #[serde(default)]
    pub jwks_uri: Option<String>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub audiences: Option<Vec<String>>,
    #[serde(default)]
    pub attrs: Option<Value>,
}

struct NormalizedClientInput {
    name: String,
    description: Option<String>,
    token_endpoint_auth_method: String,
    grant_types: Vec<String>,
    response_types: Vec<String>,
    redirect_uris: Vec<String>,
    post_logout_redirect_uris: Vec<String>,
    backchannel_logout_uri: Option<String>,
    backchannel_logout_session_required: bool,
    initiate_login_uri: Option<String>,
    jwks: Option<Value>,
    jwks_uri: Option<String>,
    scopes: Vec<String>,
    audiences: Vec<String>,
    attrs: Value,
}

fn generate_client_id() -> String {
    format!("client_{}", ulid::Ulid::generate())
}

fn validate_client_id(client_id: &str) -> Result<(), ErrorResponse> {
    let trimmed = client_id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed != client_id {
        return Err(ErrorResponse::new(ErrorCode::OAuthClientIdInvalid));
    }

    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(ErrorResponse::new(ErrorCode::OAuthClientIdInvalid));
    }

    Ok(())
}

fn normalize_name(name: String) -> Result<String, ErrorResponse> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(ErrorResponse::new(ErrorCode::OAuthClientNameRequired));
    }
    if name.len() > 100 {
        return Err(
            ErrorResponse::new(ErrorCode::OAuthClientNameTooLong).with_param("maxLength", 100)
        );
    }
    Ok(name)
}

fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn normalize_list(values: Vec<String>, field: &str) -> Result<Vec<String>, ErrorResponse> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let value = value.trim().to_string();
        if value.is_empty() {
            return Err(
                ErrorResponse::new(ErrorCode::OAuthClientListValueEmpty).with_param("field", field)
            );
        }
        if seen.insert(value.clone()) {
            out.push(value);
        }
    }
    Ok(out)
}

fn validate_allowed_values(
    field: &str,
    values: &[String],
    allowed: &[&str],
) -> Result<(), ErrorResponse> {
    for value in values {
        if !allowed.contains(&value.as_str()) {
            return Err(ErrorResponse::new(ErrorCode::OAuthClientValueUnsupported)
                .with_param("field", field)
                .with_param("value", value.clone()));
        }
    }
    Ok(())
}

fn validate_auth_method(method: &str) -> Result<(), ErrorResponse> {
    match method {
        AUTH_METHOD_NONE
        | AUTH_METHOD_CLIENT_SECRET_BASIC
        | AUTH_METHOD_CLIENT_SECRET_POST
        | AUTH_METHOD_PRIVATE_KEY_JWT => Ok(()),
        _ => Err(
            ErrorResponse::new(ErrorCode::OAuthClientAuthMethodUnsupported)
                .with_param("method", method),
        ),
    }
}

fn validate_redirect_uris(redirect_uris: &[String]) -> Result<(), ErrorResponse> {
    for uri in redirect_uris {
        if uri.contains('*') || uri.contains('#') || uri.chars().any(char::is_whitespace) {
            return Err(ErrorResponse::new(ErrorCode::OAuthClientRedirectUriInvalid)
                .with_param("uri", uri.clone()));
        }

        let parsed = url::Url::parse(uri).map_err(|_| {
            ErrorResponse::new(ErrorCode::OAuthClientRedirectUriInvalid)
                .with_param("uri", uri.clone())
        })?;

        match parsed.scheme() {
            "https" => {}
            "http" if is_loopback_host(parsed.host_str()) => {}
            _ => {
                return Err(
                    ErrorResponse::new(ErrorCode::OAuthClientRedirectUriInsecure)
                        .with_param("uri", uri.clone()),
                );
            }
        }
    }
    Ok(())
}

/// Back-Channel Logout 1.0 §2.2 and OpenID Connect Core 1.0 §4: URLs the
/// client registers for Stargate to call.
fn validate_client_endpoint_uri(uri: Option<&str>, error: ErrorCode) -> Result<(), ErrorResponse> {
    match uri {
        Some(uri) if !is_client_endpoint_url(uri) => {
            Err(ErrorResponse::new(error).with_param("uri", uri.to_string()))
        }
        _ => Ok(()),
    }
}

/// `private_key_jwt` clients register exactly one of `jwks` (public keys
/// only) or `jwks_uri`; other clients register neither.
fn validate_client_keys(input: &NormalizedClientInput) -> Result<(), ErrorResponse> {
    if input.token_endpoint_auth_method != AUTH_METHOD_PRIVATE_KEY_JWT {
        if input.jwks.is_some() || input.jwks_uri.is_some() {
            return Err(ErrorResponse::new(ErrorCode::OAuthClientJwksUnexpected));
        }
        return Ok(());
    }
    let invalid = |reason: String| {
        ErrorResponse::new(ErrorCode::OAuthClientJwksInvalid).with_param("reason", reason)
    };
    match (&input.jwks, &input.jwks_uri) {
        (Some(jwks), None) => jwt::validate_public_jwk_set(jwks)
            .map(|_| ())
            .map_err(invalid),
        (None, Some(uri)) if is_client_endpoint_url(uri) => Ok(()),
        (None, Some(_)) => Err(invalid(
            "jwksUri must be an absolute HTTPS URL (HTTP only on loopback hosts) without a fragment"
                .to_string(),
        )),
        _ => Err(ErrorResponse::new(ErrorCode::OAuthClientJwksRequired)),
    }
}

fn validate_client_config(input: &NormalizedClientInput) -> Result<(), ErrorResponse> {
    validate_auth_method(&input.token_endpoint_auth_method)?;
    validate_allowed_values(
        "grant_types",
        &input.grant_types,
        &[
            GRANT_CLIENT_CREDENTIALS,
            GRANT_AUTHORIZATION_CODE,
            GRANT_REFRESH_TOKEN,
        ],
    )?;
    validate_allowed_values("response_types", &input.response_types, &[RESPONSE_CODE])?;
    validate_redirect_uris(&input.redirect_uris)?;
    validate_redirect_uris(&input.post_logout_redirect_uris)?;
    validate_client_endpoint_uri(
        input.backchannel_logout_uri.as_deref(),
        ErrorCode::OAuthClientBackchannelLogoutUriInvalid,
    )?;
    validate_client_endpoint_uri(
        input.initiate_login_uri.as_deref(),
        ErrorCode::OAuthClientInitiateLoginUriInvalid,
    )?;
    validate_client_keys(input)?;

    if input.grant_types.is_empty() {
        return Err(ErrorResponse::new(ErrorCode::OAuthClientGrantTypesRequired));
    }

    let grants = input
        .grant_types
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let responses = input
        .response_types
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();

    if grants.contains(GRANT_CLIENT_CREDENTIALS)
        && input.token_endpoint_auth_method == AUTH_METHOD_NONE
    {
        return Err(ErrorResponse::new(
            ErrorCode::OAuthClientConfidentialRequired,
        ));
    }

    if grants.contains(GRANT_AUTHORIZATION_CODE) {
        if !responses.contains(RESPONSE_CODE) {
            return Err(ErrorResponse::new(
                ErrorCode::OAuthClientCodeResponseTypeRequired,
            ));
        }
        if input.redirect_uris.is_empty() {
            return Err(ErrorResponse::new(
                ErrorCode::OAuthClientRedirectUriRequired,
            ));
        }
    }

    if responses.contains(RESPONSE_CODE) && !grants.contains(GRANT_AUTHORIZATION_CODE) {
        return Err(ErrorResponse::new(
            ErrorCode::OAuthClientAuthorizationCodeGrantRequired,
        ));
    }

    if grants.contains(GRANT_REFRESH_TOKEN) && !grants.contains(GRANT_AUTHORIZATION_CODE) {
        return Err(ErrorResponse::new(
            ErrorCode::OAuthClientRefreshTokenGrantInvalid,
        ));
    }

    if input
        .scopes
        .iter()
        .any(|scope| scope == SCOPE_OFFLINE_ACCESS)
        && !grants.contains(GRANT_REFRESH_TOKEN)
    {
        return Err(ErrorResponse::new(
            ErrorCode::OAuthClientOfflineAccessGrantInvalid,
        ));
    }

    Ok(())
}

/// Clients that authenticate with a shared secret (`private_key_jwt` and
/// public clients have none).
fn uses_client_secret(method: &str) -> bool {
    matches!(
        method,
        AUTH_METHOD_CLIENT_SECRET_BASIC | AUTH_METHOD_CLIENT_SECRET_POST
    )
}

fn normalize_create_payload(
    payload: CreateOAuthClientRequest,
) -> Result<NormalizedClientInput, ErrorResponse> {
    let input = NormalizedClientInput {
        name: normalize_name(payload.name)?,
        description: normalize_optional_string(payload.description),
        token_endpoint_auth_method: payload
            .token_endpoint_auth_method
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| AUTH_METHOD_CLIENT_SECRET_BASIC.to_string()),
        grant_types: normalize_list(payload.grant_types, "grant_types")?,
        response_types: normalize_list(
            payload.response_types.unwrap_or_default(),
            "response_types",
        )?,
        redirect_uris: normalize_list(payload.redirect_uris.unwrap_or_default(), "redirect_uris")?,
        post_logout_redirect_uris: normalize_list(
            payload.post_logout_redirect_uris.unwrap_or_default(),
            "post_logout_redirect_uris",
        )?,
        backchannel_logout_uri: normalize_optional_string(payload.backchannel_logout_uri),
        backchannel_logout_session_required: payload
            .backchannel_logout_session_required
            .unwrap_or(false),
        initiate_login_uri: normalize_optional_string(payload.initiate_login_uri),
        jwks: payload.jwks,
        jwks_uri: normalize_optional_string(payload.jwks_uri),
        scopes: normalize_list(payload.scopes.unwrap_or_default(), "scopes")?,
        audiences: normalize_list(payload.audiences.unwrap_or_default(), "audiences")?,
        attrs: payload.attrs.unwrap_or_else(|| serde_json::json!({})),
    };
    validate_client_config(&input)?;
    Ok(input)
}

fn normalize_update_payload(
    payload: UpdateOAuthClientRequest,
) -> Result<NormalizedClientInput, ErrorResponse> {
    let input = NormalizedClientInput {
        name: normalize_name(payload.name)?,
        description: normalize_optional_string(payload.description),
        token_endpoint_auth_method: payload.token_endpoint_auth_method.trim().to_string(),
        grant_types: normalize_list(payload.grant_types, "grant_types")?,
        response_types: normalize_list(payload.response_types, "response_types")?,
        redirect_uris: normalize_list(payload.redirect_uris, "redirect_uris")?,
        post_logout_redirect_uris: normalize_list(
            payload.post_logout_redirect_uris,
            "post_logout_redirect_uris",
        )?,
        backchannel_logout_uri: normalize_optional_string(payload.backchannel_logout_uri),
        backchannel_logout_session_required: payload.backchannel_logout_session_required,
        initiate_login_uri: normalize_optional_string(payload.initiate_login_uri),
        jwks: payload.jwks,
        jwks_uri: normalize_optional_string(payload.jwks_uri),
        scopes: normalize_list(payload.scopes, "scopes")?,
        audiences: normalize_list(payload.audiences, "audiences")?,
        attrs: payload.attrs.unwrap_or_else(|| serde_json::json!({})),
    };
    validate_client_config(&input)?;
    Ok(input)
}

fn normalize_patch_payload(
    existing: &OAuthClient,
    payload: PatchOAuthClientRequest,
) -> Result<NormalizedClientInput, ErrorResponse> {
    let input = NormalizedClientInput {
        name: match payload.name {
            Some(name) => normalize_name(name)?,
            None => existing.name.clone(),
        },
        description: payload
            .description
            .map(Some)
            .unwrap_or_else(|| existing.description.clone()),
        token_endpoint_auth_method: payload
            .token_endpoint_auth_method
            .map(|value| value.trim().to_string())
            .unwrap_or_else(|| existing.token_endpoint_auth_method.clone()),
        grant_types: match payload.grant_types {
            Some(values) => normalize_list(values, "grant_types")?,
            None => existing.grant_types.0.clone(),
        },
        response_types: match payload.response_types {
            Some(values) => normalize_list(values, "response_types")?,
            None => existing.response_types.0.clone(),
        },
        redirect_uris: match payload.redirect_uris {
            Some(values) => normalize_list(values, "redirect_uris")?,
            None => existing.redirect_uris.0.clone(),
        },
        post_logout_redirect_uris: match payload.post_logout_redirect_uris {
            Some(values) => normalize_list(values, "post_logout_redirect_uris")?,
            None => existing.post_logout_redirect_uris.0.clone(),
        },
        backchannel_logout_uri: match payload.backchannel_logout_uri {
            Some(value) => normalize_optional_string(Some(value)),
            None => existing.backchannel_logout_uri.clone(),
        },
        backchannel_logout_session_required: payload
            .backchannel_logout_session_required
            .unwrap_or(existing.backchannel_logout_session_required),
        initiate_login_uri: match payload.initiate_login_uri {
            Some(value) => normalize_optional_string(Some(value)),
            None => existing.initiate_login_uri.clone(),
        },
        jwks: match (&payload.jwks, &payload.jwks_uri) {
            (Some(jwks), _) => Some(jwks.clone()),
            (None, Some(_)) => None,
            (None, None) => existing.jwks.as_ref().map(|jwks| jwks.0.clone()),
        },
        jwks_uri: match (&payload.jwks, &payload.jwks_uri) {
            (_, Some(uri)) => normalize_optional_string(Some(uri.clone())),
            (Some(_), None) => None,
            (None, None) => existing.jwks_uri.clone(),
        },
        scopes: match payload.scopes {
            Some(values) => normalize_list(values, "scopes")?,
            None => existing.scopes.0.clone(),
        },
        audiences: match payload.audiences {
            Some(values) => normalize_list(values, "audiences")?,
            None => existing.audiences.0.clone(),
        },
        attrs: payload.attrs.unwrap_or_else(|| existing.attrs.clone()),
    };
    validate_client_config(&input)?;
    Ok(input)
}

fn apply_input(
    existing: &mut OAuthClient,
    input: NormalizedClientInput,
) -> Result<(), ErrorResponse> {
    if uses_client_secret(&input.token_endpoint_auth_method)
        && existing.client_secret_hash.is_none()
    {
        return Err(ErrorResponse::new(
            ErrorCode::OAuthClientTypeChangeForbidden,
        ));
    }

    existing.name = input.name;
    existing.description = input.description;
    existing.token_endpoint_auth_method = input.token_endpoint_auth_method;
    existing.grant_types.0 = input.grant_types;
    existing.response_types.0 = input.response_types;
    existing.redirect_uris.0 = input.redirect_uris;
    existing.post_logout_redirect_uris.0 = input.post_logout_redirect_uris;
    existing.backchannel_logout_uri = input.backchannel_logout_uri;
    existing.backchannel_logout_session_required = input.backchannel_logout_session_required;
    existing.initiate_login_uri = input.initiate_login_uri;
    existing.set_jwks(input.jwks);
    existing.jwks_uri = input.jwks_uri;
    existing.scopes.0 = input.scopes;
    existing.audiences.0 = input.audiences;
    existing.attrs = input.attrs;

    if !uses_client_secret(&existing.token_endpoint_auth_method) {
        existing.client_secret_hash = None;
    }

    Ok(())
}

async fn load_client(client_id: &str) -> Result<OAuthClient, ErrorResponse> {
    let client = crate::data::db::get_oauth_client_by_client_id(client_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| {
            ErrorResponse::new(ErrorCode::OAuthClientNotFound).with_param("clientId", client_id)
        })?;
    #[cfg(all(test, feature = "sqlite", feature = "memory"))]
    test_support::after_load().await;
    Ok(client)
}

fn oauth_client_error(error: anyhow::Error) -> ErrorResponse {
    if error
        .downcast_ref::<db::ent::OAuthClientSuperAdminRequired>()
        .is_some()
    {
        ErrorResponse::new(ErrorCode::AuthInsufficientPermissions)
    } else {
        ErrorResponse::internal(error)
    }
}

// First-party clients are trusted by the admin OAuth grant, and skip-consent
// clients receive codes without the consent page. A machine key must neither
// redirect those login flows nor grant either option to another client.
fn require_client_mutation(
    authorization: &authorization::AdminAuthorization,
    attrs: &Value,
) -> Result<(), ErrorResponse> {
    if oidc::consent::client_skips_consent(attrs) {
        authorization.require_super_admin()?;
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/admin/oauth/clients",
    tags = ["Admin", "OAuth Clients"],
    params(SearchQuery),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth clients retrieved successfully", body = CursorResponse<OAuthClientSchema>),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_oauth_clients(req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::OAuthClientsRead)?;
    let query: SearchQuery = extract_query(&req)?;
    let before = query.position()?;
    let rows = crate::data::db::page_oauth_clients(&query.page(before.as_ref()))
        .await
        .map_err(ErrorResponse::internal)?;
    Ok(Json(CursorResponse::new(rows, query.limit(), |row| {
        db::ent::ListCursor {
            created_at: row.created_at,
            id: row.client_id.clone(),
        }
    }))
    .into_response())
}

#[utoipa::path(
    get,
    path = "/admin/oauth/clients/{client_id}",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client retrieved successfully", body = OAuthClientSchema),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::OAuthClientsRead)?;

    let client_id: String = extract_path(&mut req).await?;
    let client = load_client(&client_id).await?;
    Ok(Json(OAuthClientSchema::from(client)).into_response())
}

#[utoipa::path(
    post,
    path = "/admin/oauth/clients",
    tags = ["Admin", "OAuth Clients"],
    request_body = CreateOAuthClientRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 201, description = "OAuth client created successfully", body = CreateOAuthClientResponse),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 409, description = "OAuth client already exists", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn create_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    let authorization = authorization::get(&req)?.clone();
    authorization.require(Permission::OAuthClientsCreate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let payload: CreateOAuthClientRequest = extract_json(req).await?;
    let client_id = payload.client_id.clone().unwrap_or_else(generate_client_id);
    validate_client_id(&client_id)?;
    let input = normalize_create_payload(payload)?;
    require_client_mutation(&authorization, &input.attrs)?;

    if crate::data::db::get_oauth_client_by_client_id(&client_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_some()
    {
        return Err(ErrorResponse::new(ErrorCode::OAuthClientAlreadyExists)
            .with_param("clientId", client_id.clone()));
    }

    let client_secret =
        uses_client_secret(&input.token_endpoint_auth_method).then(pw::generate_api_key);
    let client_secret_hash = client_secret.as_deref().map(pw::hash_api_key);
    let mut client = OAuthClient::new(
        client_id,
        client_secret_hash,
        input.name,
        input.description,
        input.token_endpoint_auth_method,
        input.grant_types,
        input.response_types,
        input.redirect_uris,
        input.scopes,
        input.audiences,
        input.attrs,
    );
    client.post_logout_redirect_uris.0 = input.post_logout_redirect_uris;
    client.backchannel_logout_uri = input.backchannel_logout_uri;
    client.backchannel_logout_session_required = input.backchannel_logout_session_required;
    client.initiate_login_uri = input.initiate_login_uri;
    client.set_jwks(input.jwks);
    client.jwks_uri = input.jwks_uri;

    let client = crate::data::db::create_oauth_client(client, ctx)
        .await
        .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client.client_id);
    let response = CreateOAuthClientResponse {
        client: OAuthClientSchema::from(client),
        client_secret,
    };

    Ok((StatusCode::CREATED, Json(response)).into_response())
}

#[utoipa::path(
    put,
    path = "/admin/oauth/clients/{client_id}",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    request_body = UpdateOAuthClientRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client updated successfully", body = OAuthClientSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn update_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    let authorization = authorization::get(&req)?.clone();
    authorization.require(Permission::OAuthClientsUpdate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let client_id: String = extract_path(&mut req).await?;
    let payload: UpdateOAuthClientRequest = extract_json(req).await?;
    let input = normalize_update_payload(payload)?;

    let mut existing = load_client(&client_id).await?;
    require_client_mutation(&authorization, &existing.attrs)?;
    apply_input(&mut existing, input)?;
    require_client_mutation(&authorization, &existing.attrs)?;

    let updated = crate::data::db::update_oauth_client(existing, ctx)
        .await
        .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client_id);

    Ok(Json(OAuthClientSchema::from(updated)).into_response())
}

#[utoipa::path(
    patch,
    path = "/admin/oauth/clients/{client_id}",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    request_body = PatchOAuthClientRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client patched successfully", body = OAuthClientSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn patch_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    let authorization = authorization::get(&req)?.clone();
    authorization.require(Permission::OAuthClientsUpdate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let client_id: String = extract_path(&mut req).await?;
    let payload: PatchOAuthClientRequest = extract_json(req).await?;

    let mut existing = load_client(&client_id).await?;
    require_client_mutation(&authorization, &existing.attrs)?;
    let input = normalize_patch_payload(&existing, payload)?;
    apply_input(&mut existing, input)?;
    require_client_mutation(&authorization, &existing.attrs)?;

    let updated = crate::data::db::update_oauth_client(existing, ctx)
        .await
        .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client_id);

    Ok(Json(OAuthClientSchema::from(updated)).into_response())
}

#[utoipa::path(
    put,
    path = "/admin/oauth/clients/{client_id}/disable",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client disabled successfully", body = OAuthClientSchema),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn disable_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::OAuthClientsUpdateStatus)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let client_id: String = extract_path(&mut req).await?;
    let client = load_client(&client_id).await?;
    require_client_mutation(authorization::get(&req)?, &client.attrs)?;
    let updated = crate::data::db::set_oauth_client_enabled(&client_id, false, ctx)
        .await
        .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client_id);
    Ok(Json(OAuthClientSchema::from(updated)).into_response())
}

#[utoipa::path(
    put,
    path = "/admin/oauth/clients/{client_id}/enable",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client enabled successfully", body = OAuthClientSchema),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn enable_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::OAuthClientsUpdateStatus)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let client_id: String = extract_path(&mut req).await?;
    let client = load_client(&client_id).await?;
    require_client_mutation(authorization::get(&req)?, &client.attrs)?;
    let updated = crate::data::db::set_oauth_client_enabled(&client_id, true, ctx)
        .await
        .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client_id);
    Ok(Json(OAuthClientSchema::from(updated)).into_response())
}

#[utoipa::path(
    put,
    path = "/admin/oauth/clients/{client_id}/rotate-secret",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client secret rotated successfully", body = RotateOAuthClientSecretResponse),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn rotate_oauth_client_secret(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::OAuthClientsRotateSecret)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let client_id: String = extract_path(&mut req).await?;
    let client = load_client(&client_id).await?;
    require_client_mutation(authorization::get(&req)?, &client.attrs)?;
    if !uses_client_secret(&client.token_endpoint_auth_method) {
        return Err(ErrorResponse::new(ErrorCode::OAuthClientSecretUnsupported));
    }

    let client_secret = pw::generate_api_key();
    let client_secret_hash = pw::hash_api_key(&client_secret);
    let updated = crate::data::db::update_oauth_client_secret_hash(
        &client_id,
        Some(&client_secret_hash),
        ctx,
    )
    .await
    .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client_id);

    Ok(Json(RotateOAuthClientSecretResponse {
        client: OAuthClientSchema::from(updated),
        client_secret,
    })
    .into_response())
}

#[utoipa::path(
    delete,
    path = "/admin/oauth/clients/{client_id}",
    tags = ["Admin", "OAuth Clients"],
    params(("client_id" = String, Path, description = "OAuth client ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "OAuth client deleted successfully", body = MessageResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "OAuth client not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn delete_oauth_client(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::OAuthClientsDelete)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let client_id: String = extract_path(&mut req).await?;
    let client = load_client(&client_id).await?;
    require_client_mutation(authorization::get(&req)?, &client.attrs)?;

    crate::data::db::delete_oauth_client(&client_id, ctx)
        .await
        .map_err(oauth_client_error)?;
    crate::iam::oidc::client_cache::invalidate(&client_id);

    Ok(Json(MessageResponse::new(MessageCode::OAuthClientDeleted)).into_response())
}

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
pub(crate) mod test_support {
    use std::future::Future;
    use std::sync::Arc;
    use tokio::sync::Notify;

    tokio::task_local! {
        static AFTER_LOAD: Arc<Pause>;
    }

    /// Lets a test run a concurrent write after the handler reads the client
    /// and before the service starts its transaction.
    pub(crate) struct Pause {
        reached: Notify,
        resume: Notify,
    }

    impl Pause {
        pub(crate) fn new() -> Arc<Self> {
            Arc::new(Self {
                reached: Notify::new(),
                resume: Notify::new(),
            })
        }

        async fn hit(&self) {
            self.reached.notify_one();
            self.resume.notified().await;
        }

        pub(crate) async fn wait(&self) {
            self.reached.notified().await;
        }

        pub(crate) fn resume(&self) {
            self.resume.notify_one();
        }

        pub(crate) async fn scope<T>(self: &Arc<Self>, work: impl Future<Output = T>) -> T {
            AFTER_LOAD.scope(Arc::clone(self), work).await
        }
    }

    pub(crate) async fn after_load() {
        if let Ok(pause) = AFTER_LOAD.try_with(Arc::clone) {
            pause.hit().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "memory")]
    #[test]
    fn client_mutations_invalidate_gateway_verification_metadata() {
        const CHILD: &str = "STARGATE_CLIENT_CACHE_MUTATIONS_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "api::admin::oauth_clients::tests::client_mutations_invalidate_gateway_verification_metadata",
                |command| {
                    command.env(CHILD, "1");
                },
            );
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            use axum::{Router, Extension, body::Body, routing::{post, put}};
            use tower::ServiceExt;
            use crate::api::admin::{authorization::AdminAuthorization, AdminAuthenticationKind};
            use crate::iam::oidc::client_cache;
            use db::ent::{TrustedAuditContext, TrustedAuditRequest, TrustedAdminActor};
            crate::data::db::init().await.unwrap();
            let ctx = TrustedAuditContext::admin_control_plane(
                TrustedAdminActor::admin("admin"),
                TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
            );
            let router = Router::new()
                .route("/clients", post(create_oauth_client))
                .route("/clients/{client_id}", put(update_oauth_client).patch(patch_oauth_client).delete(delete_oauth_client))
                .route("/clients/{client_id}/disable", put(disable_oauth_client))
                .route("/clients/{client_id}/enable", put(enable_oauth_client))
                .route("/clients/{client_id}/rotate", put(rotate_oauth_client_secret))
                .layer(Extension(ctx.clone()))
                .layer(Extension(AdminAuthorization::super_admin_user("admin".into(), AdminAuthenticationKind::Session, Box::default())));
            let send = |method: &'static str, path: &'static str, body: Value| {
                let router = router.clone();
                async move {
                    let req = http::Request::builder().method(method).uri(path)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string())).unwrap();
                    let response = router.oneshot(req).await.unwrap();
                    assert!(response.status().is_success(), "{}: {:?}", path, response);
                }
            };
            assert!(client_cache::get("app").await.unwrap().is_none());
            send("POST", "/clients", serde_json::json!({"clientId":"app", "name":"App", "grantTypes":["client_credentials"], "audiences":["one"]})).await;
            assert_eq!(client_cache::get("app").await.unwrap().unwrap().audiences, ["one"]);
            send("PATCH", "/clients/app", serde_json::json!({"audiences":["two"]})).await;
            assert_eq!(client_cache::get("app").await.unwrap().unwrap().audiences, ["two"]);
            send("PUT", "/clients/app", serde_json::json!({"name":"App", "tokenEndpointAuthMethod":"client_secret_basic", "grantTypes":["client_credentials"], "audiences":["three"]})).await;
            assert_eq!(client_cache::get("app").await.unwrap().unwrap().audiences, ["three"]);
            send("PUT", "/clients/app/disable", serde_json::json!({})).await;
            assert!(!client_cache::get("app").await.unwrap().unwrap().enabled);
            send("PUT", "/clients/app/enable", serde_json::json!({})).await;
            assert!(client_cache::get("app").await.unwrap().unwrap().enabled);
            // A secret rotation must also discard metadata loaded before a peer's edit.
            let mut changed = crate::data::db::get_oauth_client_by_client_id("app").await.unwrap().unwrap();
            changed.audiences.0 = vec!["four".into()];
            crate::data::db::update_oauth_client(changed, ctx).await.unwrap();
            send("PUT", "/clients/app/rotate", serde_json::json!({})).await;
            assert_eq!(client_cache::get("app").await.unwrap().unwrap().audiences, ["four"]);
            send("DELETE", "/clients/app", serde_json::json!({})).await;
            assert!(client_cache::get("app").await.unwrap().is_none());
        });
    }

    fn create(payload: serde_json::Value) -> Result<NormalizedClientInput, ErrorCode> {
        let mut base = serde_json::json!({
            "name": "Service",
            "grantTypes": ["client_credentials"],
        });
        base.as_object_mut()
            .unwrap()
            .extend(payload.as_object().unwrap().clone());
        normalize_create_payload(serde_json::from_value(base).unwrap()).map_err(|error| error.code)
    }

    fn public_jwks() -> serde_json::Value {
        serde_json::json!({"keys": [{
            "kty": "EC", "crv": "P-256", "kid": "k1", "use": "sig",
            "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
            "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"
        }]})
    }

    #[test]
    fn private_key_jwt_clients_register_exactly_one_key_source() {
        let method = serde_json::json!("private_key_jwt");
        assert!(
            create(serde_json::json!({"tokenEndpointAuthMethod": method, "jwks": public_jwks()}))
                .is_ok()
        );
        assert!(
            create(serde_json::json!({
                "tokenEndpointAuthMethod": method, "jwksUri": "https://svc.example/jwks"
            }))
            .is_ok()
        );
        assert_eq!(
            create(serde_json::json!({"tokenEndpointAuthMethod": method})).err(),
            Some(ErrorCode::OAuthClientJwksRequired)
        );
        assert_eq!(
            create(serde_json::json!({
                "tokenEndpointAuthMethod": method, "jwks": public_jwks(),
                "jwksUri": "https://svc.example/jwks"
            }))
            .err(),
            Some(ErrorCode::OAuthClientJwksRequired)
        );
        assert_eq!(
            create(serde_json::json!({
                "tokenEndpointAuthMethod": method, "jwksUri": "http://svc.example/jwks"
            }))
            .err(),
            Some(ErrorCode::OAuthClientJwksInvalid)
        );
        let mut private = public_jwks();
        private["keys"][0]["d"] = serde_json::json!("jpsQnnGQmL-YBIffH1136cspYG6-0iY7X1fCE9-E9LI");
        assert_eq!(
            create(serde_json::json!({"tokenEndpointAuthMethod": method, "jwks": private})).err(),
            Some(ErrorCode::OAuthClientJwksInvalid)
        );
        assert_eq!(
            create(serde_json::json!({"jwks": public_jwks()})).err(),
            Some(ErrorCode::OAuthClientJwksUnexpected)
        );
        assert!(
            create(serde_json::json!({
                "tokenEndpointAuthMethod": method, "jwksUri": "http://[::1]:3000/jwks"
            }))
            .is_ok()
        );
        assert!(!uses_client_secret(AUTH_METHOD_PRIVATE_KEY_JWT));
    }

    #[test]
    fn redirect_uris_reject_public_http() {
        let uris = vec!["http://evil.example.com/cb".to_string()];

        assert!(validate_redirect_uris(&uris).is_err());
    }

    #[test]
    fn backchannel_logout_uri_is_absolute_https_without_fragment() {
        let validate = |uri| {
            validate_client_endpoint_uri(uri, ErrorCode::OAuthClientBackchannelLogoutUriInvalid)
        };
        assert!(validate(None).is_ok());
        assert!(validate(Some("https://app.example/logout?x=1")).is_ok());
        assert!(validate(Some("http://localhost:3000/logout")).is_ok());
        assert!(validate(Some("http://[::1]:3000/logout")).is_ok());
        for uri in [
            "http://app.example/logout",
            "https://app.example/logout#frag",
            "/logout",
            "https://app.example/log out",
        ] {
            assert!(validate(Some(uri)).is_err(), "{uri}");
        }
    }

    #[test]
    fn initiate_login_uri_is_absolute_https_without_fragment() {
        let create_with = |uri: &str| create(serde_json::json!({ "initiateLoginUri": uri }));
        assert!(create_with("https://app.example/login?tenant=acme").is_ok());
        assert!(create_with("http://[::1]:3000/login").is_ok());
        assert!(
            create_with("").is_ok(),
            "an empty value removes the endpoint"
        );
        for uri in [
            "http://app.example/login",
            "https://app.example/login#frag",
            "/login",
            "https://app.example/log in",
        ] {
            assert_eq!(
                create_with(uri).err(),
                Some(ErrorCode::OAuthClientInitiateLoginUriInvalid),
                "{uri}"
            );
        }
    }

    #[test]
    fn redirect_uris_allow_https_and_loopback_http() {
        let uris = vec![
            "https://app.example.com/cb".to_string(),
            "http://localhost:3000/cb".to_string(),
            "http://127.0.0.1:3000/cb".to_string(),
            "http://[::1]:3000/cb".to_string(),
        ];

        assert!(validate_redirect_uris(&uris).is_ok());
    }
}
