use super::client_auth::{
    ClientAuthForm, ClientCredentials, authenticate_client, extract_basic_client_credentials,
    presented_client,
};
use crate::ctx::{audit_request_from, take_trusted_audit_context_from};
use crate::err::oauth::oauth_bad_request;
use crate::err::{OAuthErrorResponse, OAuthResult};
use crate::iam::auth::revocation::revoke_claims;
use axum::Json;
use axum::extract::{Form, FromRequest, Request};
use axum::http::StatusCode;
use oidc::scopes::{
    OAUTH_CAN_INTROSPECT_ATTR, OAUTH_CAN_REVOKE_ATTR, OAUTH_INTROSPECT_SCOPE, OAUTH_REVOKE_SCOPE,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct TokenForm {
    token: String,
    token_type_hint: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    client_assertion_type: Option<String>,
    client_assertion: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct IntrospectionResponse {
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exp: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    iat: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sub: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    aud: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    iss: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jti: Option<String>,
    /// Session assurance level and methods (RFC 9470 §6.2).
    #[serde(skip_serializing_if = "Option::is_none")]
    acr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_time: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amr: Option<Vec<String>>,
}

impl IntrospectionResponse {
    fn inactive() -> Self {
        Self {
            active: false,
            scope: None,
            client_id: None,
            username: None,
            token_type: None,
            exp: None,
            iat: None,
            sub: None,
            aud: None,
            iss: None,
            jti: None,
            acr: None,
            auth_time: None,
            amr: None,
        }
    }
}

enum TokenOperationCaller {
    Admin,
    Client(Box<db::ent::OAuthClient>),
}

#[utoipa::path(
    post,
    path = "/oauth/introspect",
    tags = ["OAuth"],
    request_body(content = TokenForm, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 200, description = "OK", body = IntrospectionResponse),
        (status = 400, description = "Bad Request", body = OAuthErrorResponse),
        (status = 403, description = "Forbidden", body = OAuthErrorResponse),
        (status = 500, description = "Internal Server Error", body = OAuthErrorResponse),
    )
)]
pub async fn post_introspect(req: Request) -> OAuthResult<Json<IntrospectionResponse>> {
    let has_admin_grant = has_token_operation_permission(
        &req,
        crate::api::admin::authorization::Permission::OAuthTokensIntrospect,
    );
    let basic = if has_admin_grant {
        None
    } else {
        extract_basic_client_credentials(&req)?
    };
    let form = extract_token_form(req).await?;
    let _ = form.token_type_hint.as_deref();
    let caller =
        authorize_token_operation(has_admin_grant, &form, basic, "/oauth/introspect").await?;
    let body = introspect_token(&form.token).await?;

    let body = match caller {
        TokenOperationCaller::Admin => body,
        TokenOperationCaller::Client(client) => {
            if body.active
                && client_can_access_token_response(
                    &client,
                    &body,
                    OAUTH_INTROSPECT_SCOPE,
                    OAUTH_CAN_INTROSPECT_ATTR,
                )
            {
                body
            } else {
                IntrospectionResponse::inactive()
            }
        }
    };

    Ok(Json(body))
}

#[utoipa::path(
    post,
    path = "/oauth/revoke",
    tags = ["OAuth"],
    request_body(content = TokenForm, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 200, description = "OK"),
        (status = 400, description = "Bad Request", body = OAuthErrorResponse),
        (status = 403, description = "Forbidden", body = OAuthErrorResponse),
        (status = 500, description = "Internal Server Error", body = OAuthErrorResponse),
    )
)]
pub async fn post_revoke(mut req: Request) -> OAuthResult<StatusCode> {
    let has_admin_grant = has_token_operation_permission(
        &req,
        crate::api::admin::authorization::Permission::OAuthTokensRevoke,
    );
    let basic = if has_admin_grant {
        None
    } else {
        extract_basic_client_credentials(&req)?
    };
    let audit_request = audit_request_from(req.extensions());
    let authenticated_admin_actor = take_trusted_audit_context_from(req.extensions_mut())
        .map(|context| context.actor().clone());
    let form = extract_token_form(req).await?;
    let _ = form.token_type_hint.as_deref();
    let caller = authorize_token_operation(has_admin_grant, &form, basic, "/oauth/revoke").await?;

    let visible = match &caller {
        TokenOperationCaller::Admin => true,
        TokenOperationCaller::Client(client) => {
            let body = introspect_token(&form.token).await?;
            body.active
                && client_can_access_token_response(
                    client,
                    &body,
                    OAUTH_REVOKE_SCOPE,
                    OAUTH_CAN_REVOKE_ATTR,
                )
        }
    };

    if !visible {
        return Ok(StatusCode::OK);
    }

    match validate_revocable_jwt(&form.token) {
        Ok(claims) => {
            revoke_claims(&claims).await?;
        }
        Err(_) => {
            revoke_api_key_token(
                &form.token,
                &caller,
                authenticated_admin_actor,
                audit_request,
            )
            .await?;
        }
    }

    Ok(StatusCode::OK)
}

async fn extract_token_form(req: Request) -> OAuthResult<TokenForm> {
    let Form(form) = Form::<TokenForm>::from_request(req, &())
        .await
        .map_err(|e| oauth_bad_request(e.body_text()))?;

    if form.token.trim().is_empty() {
        return Err(oauth_bad_request("token is required"));
    }

    Ok(form)
}

fn looks_like_api_key(token: &str) -> bool {
    token.starts_with("sk_live_") || token.starts_with("sk_test_")
}

fn scope_from_attrs(attrs: &JsonValue) -> Option<String> {
    if let Some(scope) = attrs.get("scope").and_then(JsonValue::as_str)
        && !scope.trim().is_empty()
    {
        return Some(scope.to_string());
    }

    attrs
        .get("scopes")
        .and_then(JsonValue::as_array)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(JsonValue::as_str)
                .filter(|scope| !scope.trim().is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|scope| !scope.is_empty())
}

async fn jwt_session_active(claims: &jwt::Claims) -> OAuthResult<bool> {
    // Client-credentials tokens have an authorized party and no user session claims.
    let needs_session = claims.azp.is_none()
        || claims.auth_time.is_some()
        || claims.sub_id.is_some()
        || claims.sid.is_some();
    if needs_session
        && crate::iam::sess::registry::active_token_session(claims)
            .await?
            .is_none()
    {
        return Ok(false);
    }

    let Some(client_id) = claims.azp.as_deref() else {
        return Ok(true);
    };
    let Some(client) = crate::data::db::get_oauth_client_by_client_id(client_id)
        .await
        .map_err(OAuthErrorResponse::internal)?
    else {
        return Ok(false);
    };
    Ok(client.enabled)
}

async fn introspect_jwt_claims(claims: jwt::Claims) -> OAuthResult<IntrospectionResponse> {
    if !matches!(claims.typ.as_deref(), Some("bearer" | "refresh")) {
        return Ok(IntrospectionResponse::inactive());
    }

    if crate::iam::auth::revocation::is_revoked(&claims).await?
        || !jwt_session_active(&claims).await?
    {
        return Ok(IntrospectionResponse::inactive());
    }

    Ok(IntrospectionResponse {
        active: true,
        scope: claims.scope.clone(),
        client_id: claims.azp.clone(),
        username: claims.email.clone(),
        token_type: (claims.typ.as_deref() == Some("bearer")).then(|| "Bearer".to_string()),
        exp: Some(claims.exp),
        iat: Some(claims.iat),
        sub: Some(claims.sub.clone()),
        aud: claims.aud.clone(),
        iss: Some(claims.iss.clone()),
        jti: claims.jti.clone(),
        acr: claims.acr.clone(),
        auth_time: claims.auth_time,
        amr: claims.amr.clone(),
    })
}

async fn introspect_api_key(token: &str) -> OAuthResult<IntrospectionResponse> {
    if !looks_like_api_key(token) {
        return Ok(IntrospectionResponse::inactive());
    }

    let hash = pw::hash_api_key(token);
    let Some(key) = crate::data::db::get_api_key_by_hash(&hash)
        .await
        .map_err(OAuthErrorResponse::internal)?
    else {
        return Ok(IntrospectionResponse::inactive());
    };

    if key.revoked {
        return Ok(IntrospectionResponse::inactive());
    }

    Ok(IntrospectionResponse {
        active: true,
        scope: scope_from_attrs(&key.attrs),
        client_id: Some(key.id.clone()),
        username: None,
        token_type: Some("api_key".to_string()),
        exp: None,
        iat: None,
        sub: Some(key.id),
        aud: None,
        iss: Some(jwt::issuer_from_env()),
        ..IntrospectionResponse::inactive()
    })
}

async fn introspect_token(token: &str) -> OAuthResult<IntrospectionResponse> {
    match validate_introspectable_jwt(token) {
        Ok(claims) => introspect_jwt_claims(claims).await,
        Err(_) => introspect_api_key(token).await,
    }
}

fn validate_introspectable_jwt(token: &str) -> Result<jwt::Claims, jwt::JwtValidationError> {
    let jwt = crate::iam::auth::jwt::jwt_config();
    jwt.validate_oauth_access_token(token, None)
        .or_else(|_| jwt.validate_session_access_token(token))
        .or_else(|_| jwt.validate_session_refresh_token(token))
}

fn validate_revocable_jwt(token: &str) -> Result<jwt::Claims, jwt::JwtValidationError> {
    validate_introspectable_jwt(token)
}

fn token_operation_missing_permission() -> OAuthErrorResponse {
    OAuthErrorResponse::insufficient_scope("insufficient permissions")
}

fn has_oauth_client_permission(client: &db::ent::OAuthClient, scope: &str, attr: &str) -> bool {
    client
        .scopes
        .iter()
        .any(|client_scope| client_scope == scope)
        || client
            .attrs
            .get(attr)
            .and_then(JsonValue::as_bool)
            .unwrap_or(false)
}

fn client_can_access_token_response(
    client: &db::ent::OAuthClient,
    response: &IntrospectionResponse,
    scope: &str,
    attr: &str,
) -> bool {
    if response.client_id.as_deref() == Some(client.client_id.as_str()) {
        return true;
    }

    if !has_oauth_client_permission(client, scope, attr) {
        return false;
    }

    let Some(audience) = response.aud.as_deref() else {
        return false;
    };

    client.audiences.iter().any(|allowed| allowed == audience)
}

fn has_token_operation_permission(
    req: &Request,
    permission: crate::api::admin::authorization::Permission,
) -> bool {
    req.extensions()
        .get::<crate::api::admin::authorization::AdminAuthorization>()
        .is_some_and(|authorization| authorization.has(permission))
}

async fn authorize_token_operation(
    has_admin_grant: bool,
    form: &TokenForm,
    basic: Option<ClientCredentials>,
    endpoint_path: &str,
) -> OAuthResult<TokenOperationCaller> {
    if has_admin_grant {
        return Ok(TokenOperationCaller::Admin);
    }

    let presented = presented_client(
        basic,
        ClientAuthForm {
            client_id: form.client_id.as_deref(),
            client_secret: form.client_secret.as_deref(),
            client_assertion_type: form.client_assertion_type.as_deref(),
            client_assertion: form.client_assertion.as_deref(),
        },
    )?
    .ok_or_else(token_operation_missing_permission)?;
    let client = authenticate_client(presented, endpoint_path).await?;
    Ok(TokenOperationCaller::Client(Box::new(client)))
}

fn oauth_revoke_audit_context(
    caller: &TokenOperationCaller,
    authenticated_admin_actor: Option<db::ent::TrustedAuditActor>,
    request: db::ent::TrustedAuditRequest,
    persisted_org_id: Option<&str>,
) -> OAuthResult<db::ent::TrustedAuditContext> {
    let actor = match caller {
        TokenOperationCaller::Admin => {
            let actor = authenticated_admin_actor.ok_or_else(|| {
                OAuthErrorResponse::internal("missing authenticated admin audit actor")
            })?;
            if !matches!(actor.actor_type(), "admin" | "admin_key") {
                return Err(OAuthErrorResponse::internal(
                    "invalid admin token-operation audit actor",
                ));
            }
            actor
        }
        TokenOperationCaller::Client(client) => {
            db::ent::TrustedAuditActor::service(&client.client_id)
        }
    };

    match persisted_org_id {
        Some(org_id) => {
            db::ent::TrustedAuditContext::organization(actor, request, Some(org_id), None)
                .map_err(OAuthErrorResponse::internal)
        }
        None => Ok(db::ent::TrustedAuditContext::application(actor, request)),
    }
}

async fn revoke_api_key_token(
    token: &str,
    caller: &TokenOperationCaller,
    authenticated_admin_actor: Option<db::ent::TrustedAuditActor>,
    audit_request: db::ent::TrustedAuditRequest,
) -> OAuthResult<()> {
    if !looks_like_api_key(token) {
        return Ok(());
    }

    let hash = pw::hash_api_key(token);
    let Some(auth) = crate::data::db::get_api_key_auth_by_hash(&hash)
        .await
        .map_err(OAuthErrorResponse::internal)?
    else {
        return Ok(());
    };

    if auth.api_key.revoked {
        return Ok(());
    }

    let context = oauth_revoke_audit_context(
        caller,
        authenticated_admin_actor,
        audit_request,
        auth.org_id.as_deref(),
    )?;

    crate::data::db::revoke_api_key(&auth.api_key.id, context)
        .await
        .map_err(OAuthErrorResponse::internal)?;
    crate::iam::cleanup::retry_resource("api_key", &auth.api_key.id).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oidc::scopes::{AUTH_METHOD_CLIENT_SECRET_BASIC, GRANT_CLIENT_CREDENTIALS};

    fn test_client(client_id: &str) -> db::ent::OAuthClient {
        db::ent::OAuthClient::new(
            client_id.to_string(),
            None,
            "Test Client".to_string(),
            None,
            AUTH_METHOD_CLIENT_SECRET_BASIC.to_string(),
            vec![GRANT_CLIENT_CREDENTIALS.to_string()],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec!["gateway".to_string()],
            serde_json::json!({}),
        )
    }

    fn audit_request() -> db::ent::TrustedAuditRequest {
        db::ent::TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            None,
        )
    }

    #[cfg(all(feature = "memory", feature = "sqlite"))]
    #[tokio::test]
    async fn oauth_api_key_revocation_completes_its_cleanup_intent() {
        use crate::iam::auth::subject::Subject;
        use db::{
            DbStore,
            ent::{CredentialType, Profile, TrustedAdminActor, TrustedAuditContext},
        };
        use store::Store;

        crate::data::db::with_test_database(async {
            let service = crate::data::db::service();
            let actor = "01JZ000000000000000000000A";
            let context = || {
                TrustedAuditContext::admin_control_plane(
                    TrustedAdminActor::admin(actor),
                    audit_request(),
                )
            };
            let user = service
                .create_user(
                    Profile::new("oauth-cleanup@example.test".into(), "oauth-cleanup".into()),
                    CredentialType::Password,
                    "unused-hash",
                    None,
                    context(),
                )
                .await
                .unwrap();
            let token = pw::generate_api_key();
            let hash = pw::hash_api_key(&token);
            let key = service
                .create_user_api_key(&user.id, &hash, "OAuth revocation", None, None, context())
                .await
                .unwrap();
            let auth = service
                .get_api_key_auth_by_hash(&hash)
                .await
                .unwrap()
                .unwrap();
            let cache = store::keys::api_key::subject(&hash);
            let store = crate::data::store::use_store();
            store
                .set(&cache, &Subject::from(auth), Some(300))
                .await
                .unwrap();
            assert!(store.exists(&cache).await.unwrap());

            revoke_api_key_token(
                &token,
                &TokenOperationCaller::Admin,
                Some(db::ent::TrustedAuditActor::admin(actor)),
                audit_request(),
            )
            .await
            .unwrap();

            assert!(
                service
                    .get_api_key_by_id(&key.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .revoked
            );
            assert!(!store.exists(&cache).await.unwrap());
            assert!(
                service
                    .store_cleanup_ids("api_key", &key.id)
                    .await
                    .unwrap()
                    .is_empty()
            );
        })
        .await;
    }

    #[test]
    fn oauth_revoke_client_uses_service_actor_and_persisted_organization_scope() {
        let caller = TokenOperationCaller::Client(Box::new(test_client("audit-wrapper")));
        let org_id = "01JZ000000000000000000000B";
        let context = oauth_revoke_audit_context(&caller, None, audit_request(), Some(org_id))
            .expect("persisted owner establishes scope");

        assert_eq!(context.actor().actor_type(), "service");
        assert_eq!(context.actor().id(), Some("audit-wrapper"));
        assert_eq!(
            context.boundary().scope(),
            &db::ent::AuditScopeSelector::Organization {
                organization_id: org_id.to_string(),
            }
        );
    }

    #[test]
    fn oauth_revoke_admin_remains_application_scoped_for_unbound_key() {
        let context = oauth_revoke_audit_context(
            &TokenOperationCaller::Admin,
            Some(db::ent::TrustedAuditActor::admin(
                "01JZ000000000000000000000A",
            )),
            audit_request(),
            None,
        )
        .expect("authenticated admin context");

        assert_eq!(context.actor().actor_type(), "admin");
        assert_eq!(
            context.boundary().scope(),
            &db::ent::AuditScopeSelector::Application
        );
    }

    #[test]
    fn oauth_revoke_admin_requires_authenticated_actor() {
        assert!(
            oauth_revoke_audit_context(&TokenOperationCaller::Admin, None, audit_request(), None,)
                .is_err()
        );
    }

    #[test]
    fn oauth_client_can_access_own_token_response() {
        let client = test_client("client-1");
        let response = IntrospectionResponse {
            active: true,
            client_id: Some("client-1".to_string()),
            aud: None,
            ..IntrospectionResponse::inactive()
        };

        assert!(client_can_access_token_response(
            &client,
            &response,
            OAUTH_INTROSPECT_SCOPE,
            OAUTH_CAN_INTROSPECT_ATTR
        ));
    }

    #[test]
    fn oauth_client_can_access_configured_audience_with_permission() {
        let mut client = test_client("client-1");
        client.scopes.0.push(OAUTH_INTROSPECT_SCOPE.to_string());
        let response = IntrospectionResponse {
            active: true,
            client_id: Some("client-2".to_string()),
            aud: Some("gateway".to_string()),
            ..IntrospectionResponse::inactive()
        };

        assert!(client_can_access_token_response(
            &client,
            &response,
            OAUTH_INTROSPECT_SCOPE,
            OAUTH_CAN_INTROSPECT_ATTR
        ));
    }

    #[test]
    fn oauth_client_cannot_access_unconfigured_audience() {
        let mut client = test_client("client-1");
        client.scopes.0.push(OAUTH_INTROSPECT_SCOPE.to_string());
        let response = IntrospectionResponse {
            active: true,
            client_id: Some("client-2".to_string()),
            aud: Some("admin-api".to_string()),
            ..IntrospectionResponse::inactive()
        };

        assert!(!client_can_access_token_response(
            &client,
            &response,
            OAUTH_INTROSPECT_SCOPE,
            OAUTH_CAN_INTROSPECT_ATTR
        ));
    }
}
