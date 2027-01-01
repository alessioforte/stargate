pub mod access_control_rules;
pub mod admin_keys;
pub mod api_keys;
pub mod authorization;
pub mod configurations;
pub mod health;
mod limit_attrs;
pub mod me;
pub mod oauth_clients;
pub mod organizations;
pub mod outbox_events;
pub mod overview;
mod paging;
pub mod service_accounts;
pub mod sessions;
pub mod store_cleanup;
pub mod users;

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod listener_tests;
#[cfg(test)]
mod organization_scope_tests;
#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod protection_tests;

use crate::ctx::{audit_request_from, take_trusted_audit_context_from};
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::auth::jwt::jwt_config;
use crate::{api::middleware::rate_limit, web::request::RequestExt};
use axum::extract::{FromRequestParts, Path, Query, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use authorization::{AdminAuthorization, parse_stored_permissions};

#[derive(Clone, Copy, Debug, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminAuthenticationKind {
    Session,
    OAuth,
    AdminKey,
}

#[derive(Clone, Debug)]
pub enum AdminPrincipal {
    User {
        user_id: String,
        kind: AdminAuthenticationKind,
        claims: Box<jwt::Claims>,
    },
    AdminKey {
        key_id: String,
    },
}

impl AdminPrincipal {
    pub fn user_id(&self) -> Option<&str> {
        match self {
            Self::User { user_id, .. } => Some(user_id),
            Self::AdminKey { .. } => None,
        }
    }

    pub fn claims(&self) -> Option<&jwt::Claims> {
        match self {
            Self::User { claims, .. } => Some(claims.as_ref()),
            Self::AdminKey { .. } => None,
        }
    }

    /// The principal's own control-plane bucket. Session and OAuth access by
    /// one user share it; distinct users and admin keys never do.
    fn rate_limit_key(&self) -> String {
        match self {
            Self::User { user_id, .. } => {
                store::keys::limits::admin_principal(&format!("user:{user_id}"))
            }
            Self::AdminKey { key_id } => {
                store::keys::limits::admin_principal(&format!("key:{key_id}"))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AdminAuthenticationState {
    pub credential_present: bool,
    pub authenticated: bool,
}

async fn grant_super_admin_if_allowed(user_id: &str, sid: &str) -> Result<bool, ErrorResponse> {
    if !crate::data::db::is_super_admin_user_id(user_id)
        .await
        .map_err(ErrorResponse::internal)?
    {
        return Ok(false);
    }
    if !crate::iam::otp::admin_step_up_required() {
        return Ok(true);
    }
    if sid.is_empty() {
        return Ok(false);
    }

    crate::iam::otp::has_valid_mfa_verification(
        sid,
        user_id,
        crate::iam::otp::ADMIN_STEP_UP_PURPOSE,
    )
    .await
}

#[derive(Clone, Copy)]
enum AuditRouteBoundary {
    Application,
    AdminControlPlane,
}

struct AuthorizationResolution {
    authentication: AdminAuthenticationState,
    actor: Option<db::ent::TrustedAdminActor>,
    authorization: Option<AdminAuthorization>,
}

async fn resolve_authorization(
    token: Option<String>,
    raw_key: Option<String>,
    listener: Option<&str>,
) -> Result<AuthorizationResolution, ErrorResponse> {
    let credential_present = token.is_some() || raw_key.is_some();
    let mut authenticated = false;
    let mut actor = None;
    let mut authorization = None;

    if let Some(token) = token {
        let jwt = jwt_config();
        if let Ok(claims) = jwt.validate_session_access_token(&token) {
            if let (Some(sid), Some(user_id)) = (claims.sid.as_deref(), claims.sub_id.as_deref())
                && !crate::iam::auth::revocation::is_revoked(&claims).await?
            {
                let session = crate::iam::sess::subjects::read(sid).await?;
                authenticated = session.is_some_and(|subject| {
                    subject.sub_type == crate::iam::auth::subject::SubjectType::User
                        && subject.id == user_id
                });
                if authenticated && grant_super_admin_if_allowed(user_id, sid).await? {
                    actor = Some(db::ent::TrustedAdminActor::admin(user_id));
                    authorization = Some(AdminAuthorization::super_admin_user(
                        user_id.to_owned(),
                        AdminAuthenticationKind::Session,
                        Box::new(claims),
                    ));
                }
            }
        } else if let Ok(claims) = jwt.validate_oauth_access_token(&token, None)
            && !crate::iam::auth::revocation::is_revoked(&claims).await?
            && let Some((session, _)) =
                crate::iam::sess::registry::active_token_session(&claims).await?
        {
            authenticated = true;
            let client_id = claims.azp.as_deref().unwrap_or_default();
            if crate::iam::oidc::client_is_trusted_first_party(client_id).await
                && grant_super_admin_if_allowed(&session.user_id, &session.id).await?
            {
                let user_id = session.user_id;
                actor = Some(db::ent::TrustedAdminActor::admin(&user_id));
                authorization = Some(AdminAuthorization::super_admin_user(
                    user_id,
                    AdminAuthenticationKind::OAuth,
                    Box::new(claims),
                ));
            }
        }
    }

    if authorization.is_none()
        && let Some(raw_key) = raw_key
    {
        let hash = pw::hash_api_key(&raw_key);
        if let Ok(Some(key)) = crate::data::db::get_admin_key_by_hash(&hash).await
            && !key.revoked
        {
            if let Some(names) = &key.allowed_listeners
                && !listener.is_some_and(|listener| names.iter().any(|name| name == listener))
            {
                tracing::warn!(
                    admin_key_id = %key.id,
                    listener = listener.unwrap_or("<missing>"),
                    "Admin key rejected on disallowed listener"
                );
            } else {
                authenticated = true;
                let key_id = key.id.clone();
                actor = Some(db::ent::TrustedAdminActor::admin_key(&key_id));
                authorization = Some(AdminAuthorization::admin_key(
                    AdminPrincipal::AdminKey {
                        key_id: key_id.clone(),
                    },
                    parse_stored_permissions(&key_id, key.permissions.iter()),
                ));
            }
        }
    }

    Ok(AuthorizationResolution {
        authentication: AdminAuthenticationState {
            credential_present,
            authenticated,
        },
        actor,
        authorization,
    })
}

fn install_audit_context(
    extensions: &mut http::Extensions,
    actor: Option<db::ent::TrustedAdminActor>,
    boundary: AuditRouteBoundary,
) {
    let request = audit_request_from(extensions);

    // Never inherit actor or scope from an upstream extension. Authentication
    // above is the only source of an admin principal, while this middleware's
    // route binding is the only source of the admin scope.
    extensions.remove::<db::ent::TrustedAuditContext>();

    let Some(actor) = actor else {
        return;
    };

    let context = match boundary {
        AuditRouteBoundary::Application => {
            db::ent::TrustedAuditContext::application(actor.audit_actor(), request)
        }
        AuditRouteBoundary::AdminControlPlane => {
            db::ent::TrustedAuditContext::admin_control_plane(actor, request)
        }
    };
    extensions.insert(context);
}

async fn extract_authorization_for(
    mut req: Request,
    next: Next,
    boundary: AuditRouteBoundary,
) -> Response {
    let token = req.get_bearer_token();
    let raw_key = req.get_api_key();
    let resolution = match resolve_authorization(
        token,
        raw_key,
        crate::srv::ConnectionInfo::of(&req).map(|connection| connection.listener.name.as_str()),
    )
    .await
    {
        Ok(resolution) => resolution,
        Err(error) if matches!(boundary, AuditRouteBoundary::Application) => {
            return crate::err::OAuthErrorResponse::from(error).into_response();
        }
        Err(error) => return error.into_response(),
    };
    if matches!(boundary, AuditRouteBoundary::AdminControlPlane)
        && resolution.authentication.credential_present
        && !resolution.authentication.authenticated
    {
        return ErrorResponse::new(ErrorCode::AuthTokenInvalid).into_response();
    }
    // Authenticated control-plane principals are limited by identity, not by
    // client address: an admin key's automation never drains a console user's
    // budget behind the same IP. Unauthenticated requests are bounded by the
    // IAM ingress allowance only.
    let principal_limit = match (boundary, &resolution.authorization) {
        (AuditRouteBoundary::AdminControlPlane, Some(authorization)) => {
            let key = authorization.principal.rate_limit_key();
            let charged = match limit_attrs::runtime(&req) {
                Ok(runtime) => rate_limit::charge_admin_principal(&runtime, &key).await,
                Err(error) => Err(error),
            };
            match charged {
                Ok(decision) => decision,
                Err(error) => return error.into_response(),
            }
        }
        _ => None,
    };
    install_audit_context(req.extensions_mut(), resolution.actor, boundary);
    req.extensions_mut().insert(resolution.authentication);
    if let Some(authorization) = resolution.authorization {
        req.extensions_mut().insert(authorization.principal.clone());
        req.extensions_mut().insert(authorization);
    }
    let mut response = next.run(req).await;
    if let Some(decision) = principal_limit {
        rate_limit::insert_principal_limit_headers(response.headers_mut(), &decision);
    }
    response
}

/// Authorization extraction reused by non-admin OAuth token operations. An admin
/// principal does not imply control-plane scope outside `/admin/*`.
pub async fn extract_authorization(req: Request, next: Next) -> Response {
    extract_authorization_for(req, next, AuditRouteBoundary::Application).await
}

/// `/admin/*` authentication and its route-owned, immutable control-plane
/// audit boundary.
pub async fn extract_admin_authorization(req: Request, next: Next) -> Response {
    extract_authorization_for(req, next, AuditRouteBoundary::AdminControlPlane).await
}

pub fn take_admin_audit_context(
    extensions: &mut http::Extensions,
) -> Result<db::ent::TrustedAuditContext, ErrorResponse> {
    take_trusted_audit_context_from(extensions)
        .ok_or_else(|| ErrorResponse::internal("missing authenticated admin audit context"))
}

pub async fn extract_path<T>(req: &mut Request) -> Result<T, ErrorResponse>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    let (mut parts, body) =
        std::mem::replace(req, Request::new(axum::body::Body::empty())).into_parts();
    let Path(value) = Path::<T>::from_request_parts(&mut parts, &())
        .await
        .map_err(|error| {
            ErrorResponse::new(ErrorCode::RequestInvalid).with_message(error.to_string())
        })?;
    *req = Request::from_parts(parts, body);
    Ok(value)
}

pub fn extract_query<T>(req: &Request) -> Result<T, ErrorResponse>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    let Query(value) = Query::<T>::try_from_uri(req.uri()).map_err(|error| {
        ErrorResponse::new(ErrorCode::RequestInvalidQuery).with_message(error.to_string())
    })?;
    Ok(value)
}

pub async fn extract_json<T>(req: Request) -> Result<T, ErrorResponse>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    crate::web::body::json_body(req).await
}

/// Like `extract_json`, but an empty body yields `None` instead of a 400,
/// for endpoints whose body is optional.
pub async fn extract_optional_json<T>(req: Request) -> Result<Option<T>, ErrorResponse>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    const MAX_OPTIONAL_BODY_BYTES: usize = 64 * 1024;

    let bytes = axum::body::to_bytes(req.into_body(), MAX_OPTIONAL_BODY_BYTES)
        .await
        .map_err(|error| {
            let message = error.to_string();
            let too_large = error
                .into_inner()
                .downcast::<http_body_util::LengthLimitError>()
                .is_ok();
            ErrorResponse::new(if too_large {
                ErrorCode::RequestPayloadTooLarge
            } else {
                ErrorCode::RequestInvalid
            })
            .with_message(message)
        })?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let value = serde_json::from_slice(&bytes).map_err(|error| {
        ErrorResponse::new(ErrorCode::RequestInvalidJson).with_message(error.to_string())
    })?;
    Ok(Some(value))
}

pub fn router() -> axum::Router {
    use axum::middleware::from_fn;
    use axum::routing::{delete, get, post, put};

    axum::Router::new()
        .route("/admin/health", get(health::get_admin_health))
        .route("/admin/store-cleanup", get(store_cleanup::list))
        .route(
            "/admin/store-cleanup/{id}/retry",
            post(store_cleanup::retry),
        )
        .route("/admin/me", get(me::get_admin_me))
        .route("/admin/overview", get(overview::get_admin_overview))
        .route("/admin/sessions", get(sessions::get_sessions))
        .route(
            "/admin/sessions/{session_id}",
            delete(sessions::delete_session),
        )
        .route(
            "/admin/users",
            get(users::get_users).post(users::create_user),
        )
        .route(
            "/admin/users/invitations",
            get(users::get_user_invitations)
                .post(users::create_user_invitation)
                .layer(axum::middleware::from_fn_with_state(
                    crate::conf::features::Feature::Invitations,
                    crate::api::middleware::features::require_feature,
                )),
        )
        .route(
            "/admin/users/invitations/{id}",
            delete(users::revoke_user_invitation).layer(axum::middleware::from_fn_with_state(
                crate::conf::features::Feature::Invitations,
                crate::api::middleware::features::require_feature,
            )),
        )
        .route(
            "/admin/users/invitations/{id}/resend",
            post(users::resend_user_invitation).layer(axum::middleware::from_fn_with_state(
                crate::conf::features::Feature::Invitations,
                crate::api::middleware::features::require_feature,
            )),
        )
        .route(
            "/admin/users/organizations/{org_id}",
            get(users::get_organization_users),
        )
        .route(
            "/admin/users/organizations/{org_id}/invitations/{id}",
            delete(users::revoke_organization_invitation).layer(
                axum::middleware::from_fn_with_state(
                    crate::conf::features::Feature::Invitations,
                    crate::api::middleware::features::require_feature,
                ),
            ),
        )
        .route(
            "/admin/users/organizations/{org_id}/invitations/{id}/resend",
            post(users::resend_organization_invitation).layer(
                axum::middleware::from_fn_with_state(
                    crate::conf::features::Feature::Invitations,
                    crate::api::middleware::features::require_feature,
                ),
            ),
        )
        .route(
            "/admin/users/super-admins",
            get(users::get_super_admin_users),
        )
        .route(
            "/admin/users/{id}",
            get(users::get_user)
                .put(users::update_user)
                .patch(users::patch_user)
                .delete(users::delete_user),
        )
        .route(
            "/admin/users/{id}/attrs",
            put(users::update_user_attrs).patch(users::patch_user_attrs),
        )
        .route(
            "/admin/users/{id}/organizations",
            get(users::get_user_organizations),
        )
        .route(
            "/admin/users/{id}/organizations/{org_id}",
            put(users::add_user_to_organization).delete(users::remove_user_from_organization),
        )
        .route(
            "/admin/users/{user_id}/sessions",
            delete(sessions::delete_user_sessions),
        )
        .route(
            "/admin/organizations",
            get(organizations::get_organizations).post(organizations::create_organization),
        )
        .route(
            "/admin/organizations/{id}",
            get(organizations::get_organization)
                .put(organizations::update_organization)
                .delete(organizations::delete_organization),
        )
        .route(
            "/admin/outbox-events",
            get(outbox_events::get_outbox_events),
        )
        .route(
            "/admin/outbox-events/{event_id}",
            get(outbox_events::get_outbox_event),
        )
        .route(
            "/admin/api-keys",
            get(api_keys::get_api_keys).post(api_keys::create_api_key),
        )
        .route(
            "/admin/api-keys/{id}",
            get(api_keys::get_api_key).delete(api_keys::delete_api_key),
        )
        .route("/admin/api-keys/{id}/revoke", put(api_keys::revoke_api_key))
        .route(
            "/admin/api-keys/{id}/attrs",
            put(api_keys::update_api_key_attrs).patch(api_keys::patch_api_key_attrs),
        )
        .route(
            "/admin/admin-keys",
            get(admin_keys::get_admin_keys).post(admin_keys::create_admin_key),
        )
        .route(
            "/admin/admin-keys/{id}",
            get(admin_keys::get_admin_key)
                .put(admin_keys::update_admin_key)
                .delete(admin_keys::delete_admin_key),
        )
        .route(
            "/admin/admin-keys/{id}/revoke",
            put(admin_keys::revoke_admin_key),
        )
        .route(
            "/admin/oauth/clients",
            get(oauth_clients::get_oauth_clients).post(oauth_clients::create_oauth_client),
        )
        .route(
            "/admin/oauth/clients/{client_id}",
            get(oauth_clients::get_oauth_client)
                .put(oauth_clients::update_oauth_client)
                .patch(oauth_clients::patch_oauth_client)
                .delete(oauth_clients::delete_oauth_client),
        )
        .route(
            "/admin/oauth/clients/{client_id}/disable",
            put(oauth_clients::disable_oauth_client),
        )
        .route(
            "/admin/oauth/clients/{client_id}/enable",
            put(oauth_clients::enable_oauth_client),
        )
        .route(
            "/admin/oauth/clients/{client_id}/rotate-secret",
            put(oauth_clients::rotate_oauth_client_secret),
        )
        .route(
            "/admin/service-accounts",
            get(service_accounts::get_service_accounts)
                .post(service_accounts::create_service_account),
        )
        .route(
            "/admin/service-accounts/{id}",
            get(service_accounts::get_service_account)
                .put(service_accounts::update_service_account)
                .delete(service_accounts::delete_service_account),
        )
        .route(
            "/admin/configurations",
            get(configurations::get_configurations).put(configurations::update_configurations),
        )
        .route(
            "/admin/access-control/rules",
            get(access_control_rules::get_access_control_rules)
                .put(access_control_rules::update_access_control_rules),
        )
        .route(
            "/admin/access-control/rules/validate",
            post(access_control_rules::validate_access_control_rules),
        )
        .route(
            "/admin/access-control/rules/evaluate",
            post(access_control_rules::evaluate_access_control_rules),
        )
        .route(
            "/admin/access-control/capabilities/evaluate",
            post(access_control_rules::evaluate_access_control_capabilities),
        )
        .layer(from_fn(extract_admin_authorization))
}

#[cfg(test)]
mod tests {
    use db::ent::{
        AuditScopeSelector, TrustedAdminActor, TrustedAuditActor, TrustedAuditContext,
        TrustedAuditRequest,
    };

    use crate::ctx::RequestContext;

    use super::{
        AdminAuthenticationKind, AdminPrincipal, AuditRouteBoundary, install_audit_context,
    };

    fn request_extensions() -> http::Extensions {
        let mut extensions = http::Extensions::new();
        extensions.insert(RequestContext::new(
            "01JZ000000000000000000000R".to_string(),
            jiff::Timestamp::now(),
            Some("192.0.2.20".parse().expect("test IP")),
            Some("test-agent".to_string()),
            Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string()),
        ));
        extensions
    }

    #[test]
    fn every_admin_handler_uses_typed_authorization() {
        let sources = [
            (
                "access_control_rules",
                include_str!("access_control_rules.rs"),
            ),
            ("admin_keys", include_str!("admin_keys.rs")),
            ("api_keys", include_str!("api_keys.rs")),
            ("configurations", include_str!("configurations.rs")),
            ("health", include_str!("health.rs")),
            ("me", include_str!("me.rs")),
            ("oauth_clients", include_str!("oauth_clients.rs")),
            ("organizations", include_str!("organizations.rs")),
            ("outbox_events", include_str!("outbox_events.rs")),
            ("store_cleanup", include_str!("store_cleanup.rs")),
            ("overview", include_str!("overview.rs")),
            ("service_accounts", include_str!("service_accounts.rs")),
            ("sessions", include_str!("sessions.rs")),
            ("users", include_str!("users.rs")),
        ];

        for (module, source) in sources {
            assert!(
                !source.contains("require_grants!"),
                "{module} uses the removed string-grant macro"
            );
            for handler in source.split("pub async fn ").skip(1) {
                let handler_name = handler.split('(').next().unwrap_or("unknown");
                assert!(
                    handler.contains("authorization::require")
                        || handler.contains("authorization::get"),
                    "admin handler {module}::{handler_name} does not use typed authorization"
                );
            }
        }
    }

    #[test]
    fn all_admin_resource_targets_receive_control_plane_scope() {
        let targets = [
            "user",
            "organization",
            "organization_membership",
            "oauth_client",
            "api_key",
            "admin_key",
            "service_account",
            "configuration",
            "access_control_rule",
        ];

        for target in targets {
            let mut extensions = request_extensions();
            install_audit_context(
                &mut extensions,
                Some(TrustedAdminActor::admin("01JZ000000000000000000000A")),
                AuditRouteBoundary::AdminControlPlane,
            );

            let context = extensions
                .get::<TrustedAuditContext>()
                .unwrap_or_else(|| panic!("missing admin audit context for {target}"));
            assert_eq!(
                context.boundary().scope(),
                &AuditScopeSelector::ControlPlane,
                "unexpected scope for {target}"
            );
        }
    }

    #[test]
    fn admin_authentication_replaces_spoofed_actor_and_scope() {
        let mut extensions = request_extensions();
        let spoofed = TrustedAuditContext::organization(
            TrustedAuditActor::user("forged-user"),
            TrustedAuditRequest::from_http("forged-request", None, None, None),
            Some("01JZ0000000000000000000001"),
            None,
        )
        .expect("valid test organization");
        extensions.insert(spoofed);
        install_audit_context(
            &mut extensions,
            Some(TrustedAdminActor::admin_key("01JZ000000000000000000000K")),
            AuditRouteBoundary::AdminControlPlane,
        );

        let context = extensions
            .get::<TrustedAuditContext>()
            .expect("authenticated context");
        assert_eq!(
            context.boundary().scope(),
            &AuditScopeSelector::ControlPlane
        );
        assert_eq!(context.actor().actor_type(), "admin_key");
        assert_eq!(context.actor().id(), Some("01JZ000000000000000000000K"));
        assert_eq!(
            context
                .request()
                .expect("request facts")
                .raw_request()
                .request_id,
            "01JZ000000000000000000000R"
        );
    }

    #[test]
    fn admin_role_outside_admin_routes_does_not_select_control_plane() {
        let mut extensions = request_extensions();
        install_audit_context(
            &mut extensions,
            Some(TrustedAdminActor::admin("01JZ000000000000000000000A")),
            AuditRouteBoundary::Application,
        );

        let context = extensions
            .get::<TrustedAuditContext>()
            .expect("authenticated context");
        assert_eq!(context.boundary().scope(), &AuditScopeSelector::Application);
        assert_eq!(context.actor().actor_type(), "admin");
    }

    #[test]
    fn admin_rate_limit_keys_follow_the_principal_not_the_credential() {
        let user = |kind| AdminPrincipal::User {
            user_id: "01JZ000000000000000000000A".into(),
            kind,
            claims: Box::default(),
        };
        let key = AdminPrincipal::AdminKey {
            key_id: "01JZ000000000000000000000A".into(),
        };
        assert_eq!(
            user(AdminAuthenticationKind::Session).rate_limit_key(),
            user(AdminAuthenticationKind::OAuth).rate_limit_key()
        );
        assert_eq!(
            user(AdminAuthenticationKind::Session).rate_limit_key(),
            "stargate:v1:{admin:user:01JZ000000000000000000000A}:requests"
        );
        assert_eq!(
            key.rate_limit_key(),
            "stargate:v1:{admin:key:01JZ000000000000000000000A}:requests"
        );
    }

    #[test]
    fn failed_admin_authentication_drops_any_inherited_audit_context() {
        let mut extensions = request_extensions();
        extensions.insert(TrustedAuditContext::application(
            TrustedAuditActor::admin("forged-admin"),
            TrustedAuditRequest::from_http("forged-request", None, None, None),
        ));

        install_audit_context(&mut extensions, None, AuditRouteBoundary::AdminControlPlane);

        assert!(extensions.get::<TrustedAuditContext>().is_none());
    }
}
