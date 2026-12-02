use super::{
    authorization::{self, Permission},
    extract_json, extract_optional_json, extract_path, extract_query,
};
use crate::api::admin::take_admin_audit_context;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::oidc::continuation::LoginContinuation;
use crate::iam::user::signup::{PendingSignupProfile, SignupOrigin};
use crate::web::messages::{MessageCode, MessageResponse};
use axum::Json;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use db::ent::{
    CredentialType, NewOrganizationMembership, Organization, OrganizationMembershipMutation,
    Profile,
};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 100;

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserSchema {
    pub id: String,
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub nickname: String,
    pub picture: Option<String>,
    pub phone_number: Option<String>,
    pub attrs: Value,
    pub created_at: String,
    pub updated_at: String,
}

/// An organization a user belongs to, with the membership role.
#[derive(Serialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserOrganizationSchema {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub attrs: Value,
    pub created_at: String,
    pub updated_at: String,
    pub role: String,
    pub member_since: String,
}

/// A member of an organization, with the membership role.
#[derive(Serialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationUserSchema {
    pub id: String,
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub nickname: String,
    pub picture: Option<String>,
    pub phone_number: Option<String>,
    pub attrs: Value,
    pub created_at: String,
    pub updated_at: String,
    pub role: String,
    pub member_since: String,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMembershipRequest {
    /// Membership role; free-form with the convention `owner` | `admin` |
    /// `member`. Defaults to `member` when the body is omitted.
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InitialOrganizationMembershipRequest {
    pub organization_id: String,
    #[serde(default)]
    pub role: Option<String>,
}

const DEFAULT_MEMBERSHIP_ROLE: &str = "member";
const MAX_MEMBERSHIP_ROLE_LEN: usize = 50;

fn normalize_membership_role(role: Option<String>) -> Result<String, ErrorResponse> {
    let Some(role) = role else {
        return Ok(DEFAULT_MEMBERSHIP_ROLE.to_string());
    };
    let role = role.trim();
    if role.is_empty() {
        return Err(ErrorResponse::new(ErrorCode::MembershipRoleRequired));
    }
    if role.len() > MAX_MEMBERSHIP_ROLE_LEN {
        return Err(ErrorResponse::new(ErrorCode::MembershipRoleTooLong)
            .with_param("maxLength", MAX_MEMBERSHIP_ROLE_LEN));
    }
    Ok(role.to_string())
}

fn normalize_initial_membership(
    membership: Option<InitialOrganizationMembershipRequest>,
) -> Result<Option<NewOrganizationMembership>, ErrorResponse> {
    let Some(membership) = membership else {
        return Ok(None);
    };
    let organization_id = membership.organization_id.trim();
    if organization_id.is_empty() {
        return Err(ErrorResponse::new(ErrorCode::RequestInvalid)
            .with_message("membership organizationId is required"));
    }
    Ok(Some(NewOrganizationMembership {
        organization_id: organization_id.to_string(),
        role: normalize_membership_role(membership.role)?,
    }))
}

async fn get_membership_organization(
    membership: Option<&NewOrganizationMembership>,
) -> Result<Option<Organization>, ErrorResponse> {
    let Some(membership) = membership else {
        return Ok(None);
    };
    crate::data::db::get_organization_by_id(&membership.organization_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| {
            ErrorResponse::new(ErrorCode::OrganizationNotFound)
                .with_param("id", membership.organization_id.clone())
        })
        .map(Some)
}

#[derive(Deserialize, Debug, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ListUsersQuery {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
    #[serde(default)]
    pub q: Option<String>,
}

#[derive(Serialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PaginatedResponse<T> {
    pub data: Vec<T>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateUserRequest {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub given_name: Option<String>,
    #[serde(default)]
    pub family_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub phone_number: Option<String>,
    #[serde(default = "default_attrs")]
    pub attrs: Value,
    #[serde(default)]
    pub membership: Option<InitialOrganizationMembershipRequest>,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateUserInvitationRequest {
    pub email: String,
    /// Explicit language for the invitation email; defaults to the
    /// installation's `DEFAULT_LOCALE`.
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub given_name: Option<String>,
    #[serde(default)]
    pub family_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub phone_number: Option<String>,
    #[serde(default = "default_invitation_attrs")]
    pub attrs: Value,
    #[serde(default)]
    pub membership: Option<InitialOrganizationMembershipRequest>,
    /// OAuth client of the app that should receive the user after signup
    /// (OpenID Connect Core 1.0 §4).
    #[serde(default)]
    pub client_id: Option<String>,
    /// `target_link_uri` for that app; needs `clientId`.
    #[serde(default)]
    pub target_link_uri: Option<String>,
}

/// The app an invitation returns to. The client must exist, be enabled, and
/// register an `initiate_login_uri`; otherwise the invitation could only end
/// on Stargate's login page.
async fn invitation_continuation(
    client_id: Option<String>,
    target_link_uri: Option<String>,
) -> Result<Option<LoginContinuation>, ErrorResponse> {
    let target_link_uri = target_link_uri.filter(|uri| !uri.trim().is_empty());
    let Some(client_id) = client_id
        .map(|client_id| client_id.trim().to_string())
        .filter(|client_id| !client_id.is_empty())
    else {
        if target_link_uri.is_some() {
            return Err(
                ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "targetLinkUri")
            );
        }
        return Ok(None);
    };
    let target_link_uri = match target_link_uri {
        Some(uri) => {
            validate_target_link_uri(&uri)?;
            Some(uri)
        }
        None => None,
    };

    let client = crate::data::db::get_oauth_client_by_client_id(&client_id)
        .await
        .map_err(ErrorResponse::internal)?;
    let continues =
        client.is_some_and(|client| client.enabled && client.initiate_login_uri.is_some());
    if !continues {
        return Err(ErrorResponse::new(ErrorCode::SignupInvitationClientInvalid)
            .with_param("clientId", client_id));
    }
    Ok(Some(LoginContinuation::new(client_id, target_link_uri)))
}

/// `target_link_uri` is an absolute HTTPS URL without a fragment.
fn validate_target_link_uri(uri: &str) -> Result<(), ErrorResponse> {
    let invalid =
        || ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "targetLinkUri");
    if uri.contains('#') || uri.chars().any(char::is_whitespace) {
        return Err(invalid());
    }
    match url::Url::parse(uri) {
        Ok(parsed) if parsed.scheme() == "https" => Ok(()),
        _ => Err(invalid()),
    }
}

fn default_attrs() -> Value {
    Value::Null
}

fn default_invitation_attrs() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateUserRequest {
    pub email: String,
    #[serde(default)]
    pub given_name: Option<String>,
    #[serde(default)]
    pub family_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub phone_number: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PatchUserRequest {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub given_name: Option<String>,
    #[serde(default)]
    pub family_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub phone_number: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserAttrsRequest {
    pub attrs: Value,
}

#[utoipa::path(
    get,
    path = "/admin/users",
    tags = ["Admin", "Users"],
    params(ListUsersQuery),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "List of users retrieved successfully", body = PaginatedResponse<UserSchema>),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_users(req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersRead)?;

    let query: ListUsersQuery = extract_query(&req)?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    let (users, total) = match &query.q {
        Some(q) if !q.trim().is_empty() => {
            let users = crate::data::db::search_users(q, limit, offset)
                .await
                .map_err(ErrorResponse::internal)?;
            let total = crate::data::db::count_search_users(q)
                .await
                .map_err(ErrorResponse::internal)?;
            (users, total)
        }
        _ => {
            let users = crate::data::db::get_all_users(limit, offset)
                .await
                .map_err(ErrorResponse::internal)?;
            let total = crate::data::db::count_users()
                .await
                .map_err(ErrorResponse::internal)?;
            (users, total)
        }
    };

    Ok(Json(PaginatedResponse {
        data: users,
        total,
        limit,
        offset,
    })
    .into_response())
}

#[utoipa::path(
    get,
    path = "/admin/users/super-admins",
    tags = ["Admin", "Users"],
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Super admin users retrieved successfully", body = Vec<UserSchema>),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_super_admin_users(req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::SuperAdminsRead)?;

    let users = crate::data::db::get_super_admin_users()
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(users).into_response())
}

#[utoipa::path(
    get,
    path = "/admin/users/{id}",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User retrieved successfully", body = UserSchema),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_user(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersRead)?;

    let id: String = extract_path(&mut req).await?;

    let user = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()))?;

    Ok(Json(user).into_response())
}

#[utoipa::path(
    post,
    path = "/admin/users",
    tags = ["Admin", "Users"],
    request_body = CreateUserRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 201, description = "User created successfully", body = UserSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 409, description = "Conflict - user already exists", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn create_user(mut req: Request) -> Result<Response, ErrorResponse> {
    let authorization = authorization::get(&req)?.clone();
    authorization.require(Permission::UsersCreate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let runtime = super::limit_attrs::runtime(&req)?;
    let payload: CreateUserRequest = extract_json(req).await?;
    crate::iam::user::emails::ensure_email_address(&payload.email)?;
    crate::iam::user::names::ensure_names_valid(
        payload.given_name.as_deref(),
        payload.family_name.as_deref(),
    )?;
    super::limit_attrs::validate(&runtime.core.limiter, &payload.attrs, false)?;
    let membership = normalize_initial_membership(payload.membership)?;
    authorization.require_all(membership.as_ref().map(|_| Permission::MembershipsCreate))?;
    let organization = get_membership_organization(membership.as_ref()).await?;

    if let Ok(Some(_)) = crate::data::db::get_user_by_email(&payload.email).await {
        return Err(ErrorResponse::new(ErrorCode::UserEmailAlreadyExists)
            .with_param("email", payload.email.clone()));
    }

    let nickname = payload
        .nickname
        .clone()
        .unwrap_or_else(|| payload.email.clone());
    crate::iam::user::nicknames::ensure_nickname_available(&nickname, &payload.email, None).await?;

    let password_validation = match organization.as_ref() {
        Some(organization) => crate::iam::pwd::policy::validate_for_organization(
            organization,
            &payload.password,
            Some(&nickname),
            Some(&payload.email),
        ),
        None => crate::iam::pwd::policy::validate_global(
            &payload.password,
            Some(&nickname),
            Some(&payload.email),
        ),
    };
    password_validation.map_err(|message| {
        ErrorResponse::new(ErrorCode::PasswordPolicyViolation).with_message(message)
    })?;

    let hashed = crate::iam::pwd::hash::hash_password(payload.password.clone()).await?;
    let profile = Profile::new(payload.email.clone(), nickname)
        .given_name(payload.given_name.clone())
        .family_name(payload.family_name.clone())
        .picture(payload.picture.clone())
        .phone_number(payload.phone_number.clone())
        .attrs(payload.attrs.clone());

    let user =
        crate::data::db::create_user(profile, CredentialType::Password, &hashed, membership, ctx)
            .await
            .map_err(ErrorResponse::internal)?;

    Ok((StatusCode::CREATED, Json(user)).into_response())
}

#[utoipa::path(
    post,
    path = "/admin/users/invitations",
    tags = ["Admin", "Users"],
    request_body = CreateUserInvitationRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 202, description = "User invitation sent", body = MessageResponse),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Invitations are disabled (`SIGNUP_MODE=closed`, `feature.disabled`)", body = ErrorResponse),
        (status = 409, description = "Conflict - user or invitation already exists", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn create_user_invitation(req: Request) -> Result<Response, ErrorResponse> {
    let authorization = authorization::get(&req)?.clone();
    authorization.require(Permission::UsersInvite)?;

    let runtime = super::limit_attrs::runtime(&req)?;
    let payload: CreateUserInvitationRequest = extract_json(req).await?;
    crate::iam::user::emails::ensure_email_address(&payload.email)?;
    crate::iam::user::names::ensure_names_valid(
        payload.given_name.as_deref(),
        payload.family_name.as_deref(),
    )?;
    super::limit_attrs::validate(&runtime.core.limiter, &payload.attrs, false)?;
    let membership = normalize_initial_membership(payload.membership)?;
    authorization.require_all(membership.as_ref().map(|_| Permission::MembershipsCreate))?;
    get_membership_organization(membership.as_ref()).await?;

    if crate::data::db::get_user_by_email(&payload.email)
        .await
        .map_err(ErrorResponse::internal)?
        .is_some()
    {
        return Err(ErrorResponse::new(ErrorCode::UserEmailAlreadyExists)
            .with_param("email", payload.email.clone()));
    }

    if let Some(nickname) = payload
        .nickname
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        crate::iam::user::nicknames::ensure_nickname_available(nickname, &payload.email, None)
            .await?;
    }

    let continuation = invitation_continuation(payload.client_id, payload.target_link_uri).await?;
    let profile = PendingSignupProfile {
        origin: SignupOrigin::Invitation,
        email: payload.email,
        locale: match payload.locale.as_deref() {
            Some(value) => tools::Locale::parse(value).ok_or_else(|| {
                ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "locale")
            })?,
            None => smtp::default_locale(),
        },
        given_name: payload.given_name,
        family_name: payload.family_name,
        nickname: payload.nickname,
        picture: payload.picture,
        phone_number: payload.phone_number,
        attrs: payload.attrs,
        membership,
        continuation,
    };
    crate::api::signup::request::send_invitation(profile).await?;

    Ok((
        StatusCode::ACCEPTED,
        Json(MessageResponse::new(MessageCode::UserInvitationSent)),
    )
        .into_response())
}

#[utoipa::path(
    put,
    path = "/admin/users/{id}",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    request_body = UpdateUserRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User updated successfully", body = UserSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 409, description = "Conflict - nickname already exists", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn update_user(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersUpdate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;
    authorization::get(&req)?.require_user_mutation(&id).await?;
    let payload: UpdateUserRequest = extract_json(req).await?;
    crate::iam::user::emails::ensure_email_address(&payload.email)?;
    crate::iam::user::names::ensure_names_valid(
        payload.given_name.as_deref(),
        payload.family_name.as_deref(),
    )?;

    let existing = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()))?;

    // An unchanged nickname that mirrored the old email follows the new one
    // in the repository; an explicit nickname is checked here.
    if let Some(nickname) = &payload.nickname {
        crate::iam::user::nicknames::ensure_nickname_available(
            nickname,
            &payload.email,
            Some(&existing.id),
        )
        .await?;
    }

    let mut updated = db::ent::User::new(
        payload.email.clone(),
        payload
            .nickname
            .clone()
            .unwrap_or(existing.nickname.clone()),
    )
    .given_name(payload.given_name.clone())
    .family_name(payload.family_name.clone())
    .picture(payload.picture.clone())
    .phone_number(payload.phone_number.clone())
    .attrs(existing.attrs.clone());
    updated.id = existing.id;

    let user = crate::iam::user::profile::update_user(updated, ctx)
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(user).into_response())
}

#[utoipa::path(
    patch,
    path = "/admin/users/{id}",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    request_body = PatchUserRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User patched successfully", body = UserSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 409, description = "Conflict - nickname already exists", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn patch_user(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersUpdate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;
    authorization::get(&req)?.require_user_mutation(&id).await?;
    let payload: PatchUserRequest = extract_json(req).await?;
    if let Some(email) = &payload.email {
        crate::iam::user::emails::ensure_email_address(email)?;
    }
    crate::iam::user::names::ensure_names_valid(
        payload.given_name.as_deref(),
        payload.family_name.as_deref(),
    )?;

    let mut existing = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()))?;

    if let Some(email) = &payload.email {
        existing.email = email.clone();
    }
    if payload.given_name.is_some() {
        existing.given_name = payload.given_name.clone();
    }
    if payload.family_name.is_some() {
        existing.family_name = payload.family_name.clone();
    }
    if let Some(nickname) = &payload.nickname {
        crate::iam::user::nicknames::ensure_nickname_available(
            nickname,
            &existing.email,
            Some(&existing.id),
        )
        .await?;
        existing.nickname = nickname.clone();
    }
    if payload.picture.is_some() {
        existing.picture = payload.picture.clone();
    }
    if payload.phone_number.is_some() {
        existing.phone_number = payload.phone_number.clone();
    }

    let user = crate::iam::user::profile::update_user(existing, ctx)
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(user).into_response())
}

#[utoipa::path(
    put,
    path = "/admin/users/{id}/attrs",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    request_body = UserAttrsRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User attrs updated successfully", body = UserSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn update_user_attrs(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersUpdateAttrs)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;
    authorization::get(&req)?.require_user_mutation(&id).await?;
    let runtime = super::limit_attrs::runtime(&req)?;
    let payload: UserAttrsRequest = extract_json(req).await?;
    super::limit_attrs::validate(&runtime.core.limiter, &payload.attrs, false)?;

    let mut existing = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()))?;

    existing.attrs = payload.attrs.clone();

    let user = crate::iam::user::profile::update_user(existing, ctx)
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(user).into_response())
}

#[utoipa::path(
    patch,
    path = "/admin/users/{id}/attrs",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    request_body = UserAttrsRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User attrs patched successfully", body = UserSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn patch_user_attrs(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersUpdateAttrs)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;
    authorization::get(&req)?.require_user_mutation(&id).await?;
    let runtime = super::limit_attrs::runtime(&req)?;
    let payload: UserAttrsRequest = extract_json(req).await?;

    let mut existing = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()))?;

    existing.attrs = match (&existing.attrs, &payload.attrs) {
        (Value::Object(existing_map), Value::Object(new_map)) => {
            let mut merged = existing_map.clone();
            for (key, value) in new_map {
                merged.insert(key.clone(), value.clone());
            }
            Value::Object(merged)
        }
        _ => payload.attrs.clone(),
    };

    super::limit_attrs::validate(&runtime.core.limiter, &existing.attrs, false)?;

    let user = crate::iam::user::profile::update_user(existing, ctx)
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(user).into_response())
}

#[utoipa::path(
    delete,
    path = "/admin/users/{id}",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User deleted successfully", body = MessageResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn delete_user(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::UsersDelete)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;
    authorization::get(&req)?.require_user_mutation(&id).await?;

    let user = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()))?;

    let is_super = crate::data::db::is_super_admin_user_id(&user.id)
        .await
        .map_err(ErrorResponse::internal)?;
    if is_super {
        return Err(ErrorResponse::new(ErrorCode::UserSuperAdminDeleteForbidden));
    }

    let revoked_key_hashes = crate::data::db::delete_user(&id, ctx)
        .await
        .map_err(ErrorResponse::internal)?;

    // Kill everything that could still authenticate as this user: cached
    // subjects of the just-revoked keys, and every live session.
    let key_revocations =
        crate::iam::auth::verification::purge_revoked_api_keys(&revoked_key_hashes).await;
    let session_revocations = crate::iam::sess::registry::revoke_all_sessions(&id).await;
    session_revocations?;
    key_revocations?;

    Ok(Json(MessageResponse::new(MessageCode::UserDeleted).with_param("id", id)).into_response())
}

#[utoipa::path(
    get,
    path = "/admin/users/{id}/organizations",
    tags = ["Admin", "Users"],
    params(("id" = String, Path, description = "User ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User organizations retrieved successfully", body = Vec<UserOrganizationSchema>),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_user_organizations(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::MembershipsRead)?;

    let id: String = extract_path(&mut req).await?;

    let exists = crate::data::db::get_user_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?;
    if exists.is_none() {
        return Err(ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", id.clone()));
    }

    let orgs = crate::data::db::get_user_organizations(&id)
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(orgs).into_response())
}

#[utoipa::path(
    get,
    path = "/admin/users/organizations/{org_id}",
    tags = ["Admin", "Users"],
    params(
        ("org_id" = String, Path, description = "Organization ID"),
        ListUsersQuery
    ),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Organization users retrieved successfully", body = PaginatedResponse<OrganizationUserSchema>),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Organization not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_organization_users(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::MembershipsRead)?;

    let query: ListUsersQuery = extract_query(&req)?;
    let org_id: String = extract_path(&mut req).await?;

    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    if crate::data::db::get_organization_by_id(&org_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(
            ErrorResponse::new(ErrorCode::OrganizationNotFound).with_param("id", org_id.clone())
        );
    }

    let users = crate::data::db::get_organization_users_paginated(&org_id, limit, offset)
        .await
        .map_err(ErrorResponse::internal)?;
    let total = crate::data::db::count_organization_users(&org_id)
        .await
        .map_err(ErrorResponse::internal)?;

    Ok(Json(PaginatedResponse {
        data: users,
        total,
        limit,
        offset,
    })
    .into_response())
}

#[utoipa::path(
    put,
    path = "/admin/users/{id}/organizations/{org_id}",
    tags = ["Admin", "Users"],
    params(
        ("id" = String, Path, description = "User ID"),
        ("org_id" = String, Path, description = "Organization ID")
    ),
    request_body(content = OrganizationMembershipRequest, description = "Optional membership settings; omit for the default role", content_type = "application/json"),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User added to organization successfully", body = MessageResponse),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User or organization not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn add_user_to_organization(mut req: Request) -> Result<Response, ErrorResponse> {
    let authorization = authorization::get(&req)?.clone();

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let (user_id, org_id): (String, String) = extract_path(&mut req).await?;
    authorization.require_user_mutation(&user_id).await?;
    let payload: Option<OrganizationMembershipRequest> = extract_optional_json(req).await?;
    let role = normalize_membership_role(payload.and_then(|p| p.role))?;

    if crate::data::db::get_user_by_id(&user_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", user_id.clone()));
    }
    if crate::data::db::get_organization_by_id(&org_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(
            ErrorResponse::new(ErrorCode::OrganizationNotFound).with_param("id", org_id.clone())
        );
    }

    let membership_exists = crate::data::db::get_user_organization(&user_id, &org_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_some();
    let (permission, mutation) = if membership_exists {
        (
            Permission::MembershipsUpdate,
            OrganizationMembershipMutation::Update,
        )
    } else {
        (
            Permission::MembershipsCreate,
            OrganizationMembershipMutation::Create,
        )
    };
    authorization.require(permission)?;

    crate::data::db::add_user_to_organization(&user_id, &org_id, &role, mutation, ctx)
        .await
        .map_err(ErrorResponse::internal)?;
    crate::iam::sess::registry::refresh_user_subjects(&user_id).await;

    Ok(Json(MessageResponse::new(MessageCode::UserAddedToOrganization)).into_response())
}

#[utoipa::path(
    delete,
    path = "/admin/users/{id}/organizations/{org_id}",
    tags = ["Admin", "Users"],
    params(
        ("id" = String, Path, description = "User ID"),
        ("org_id" = String, Path, description = "Organization ID")
    ),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "User removed from organization successfully", body = MessageResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "User or organization not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn remove_user_from_organization(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::MembershipsDelete)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let (user_id, org_id): (String, String) = extract_path(&mut req).await?;
    authorization::get(&req)?
        .require_user_mutation(&user_id)
        .await?;

    if crate::data::db::get_user_by_id(&user_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(ErrorResponse::new(ErrorCode::UserNotFound).with_param("id", user_id.clone()));
    }
    if crate::data::db::get_organization_by_id(&org_id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(
            ErrorResponse::new(ErrorCode::OrganizationNotFound).with_param("id", org_id.clone())
        );
    }

    let revoked_key_hashes = crate::data::db::remove_user_from_organization(&user_id, &org_id, ctx)
        .await
        .map_err(ErrorResponse::internal)?;

    // The membership is gone: org-bound keys were revoked in the same
    // transaction (purge their cached subjects), and sessions acting in
    // this org die now. Org-less and other-org sessions survive.
    let key_revocations =
        crate::iam::auth::verification::purge_revoked_api_keys(&revoked_key_hashes).await;
    let session_revocations =
        crate::iam::sess::registry::membership_removed(&user_id, &org_id).await;
    session_revocations?;
    key_revocations?;

    Ok(Json(MessageResponse::new(
        MessageCode::UserRemovedFromOrganization,
    ))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::{
        InitialOrganizationMembershipRequest, invitation_continuation,
        normalize_initial_membership, normalize_membership_role, validate_target_link_uri,
    };
    use crate::err::ErrorCode;

    #[test]
    fn membership_role_defaults_to_member() {
        assert_eq!(normalize_membership_role(None).unwrap(), "member");
    }

    #[test]
    fn membership_role_is_trimmed() {
        assert_eq!(
            normalize_membership_role(Some("  admin  ".to_string())).unwrap(),
            "admin"
        );
    }

    #[test]
    fn membership_role_rejects_empty_and_oversized() {
        assert!(normalize_membership_role(Some("   ".to_string())).is_err());
        assert!(normalize_membership_role(Some("x".repeat(51))).is_err());
        assert!(normalize_membership_role(Some("x".repeat(50))).is_ok());
    }

    #[test]
    fn initial_membership_is_optional_and_normalized() {
        assert!(normalize_initial_membership(None).unwrap().is_none());

        let membership = normalize_initial_membership(Some(InitialOrganizationMembershipRequest {
            organization_id: " 01JZ0000000000000000000001 ".to_string(),
            role: Some(" admin ".to_string()),
        }))
        .unwrap()
        .expect("membership");

        assert_eq!(membership.organization_id, "01JZ0000000000000000000001");
        assert_eq!(membership.role, "admin");
    }

    #[test]
    fn initial_membership_rejects_an_empty_organization_id() {
        assert!(
            normalize_initial_membership(Some(InitialOrganizationMembershipRequest {
                organization_id: "  ".to_string(),
                role: None,
            }))
            .is_err()
        );
    }

    #[test]
    fn target_link_uri_is_an_absolute_https_url_without_a_fragment() {
        assert!(validate_target_link_uri("https://app.example/inbox").is_ok());
        for uri in [
            "http://app.example/inbox",
            "https://app.example/inbox#frag",
            "/inbox",
            "https://app.example/in box",
        ] {
            let error = validate_target_link_uri(uri).unwrap_err();
            assert_eq!(error.code, ErrorCode::RequestInvalid, "{uri}");
        }
    }

    #[tokio::test]
    async fn target_link_uri_needs_a_client() {
        let error = invitation_continuation(None, Some("https://app.example/inbox".to_string()))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestInvalid);
        assert_eq!(invitation_continuation(None, None).await.unwrap(), None);
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod client_tests {
    use super::invitation_continuation;
    use crate::data::db::with_test_database;
    use crate::err::ErrorCode;
    use crate::iam::oidc::continuation::LoginContinuation;
    use db::ent::{OAuthClient, TrustedAuditContext};

    fn admin_context() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            db::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
            db::ent::TrustedAuditRequest::from_http(
                ulid::Ulid::generate().to_string(),
                None,
                None,
                None,
            ),
        )
    }

    async fn app_client(client_id: &str, enabled: bool, initiate_login_uri: Option<&str>) {
        let mut client = OAuthClient::new(
            client_id.to_string(),
            None,
            "Orders".to_string(),
            None,
            "none".to_string(),
            vec!["authorization_code".to_string()],
            vec!["code".to_string()],
            vec!["https://app.example/callback".to_string()],
            vec!["openid".to_string()],
            Vec::new(),
            serde_json::json!({}),
        );
        client.enabled = enabled;
        client.initiate_login_uri = initiate_login_uri.map(str::to_string);
        crate::data::db::create_oauth_client(client, admin_context())
            .await
            .expect("create client");
    }

    #[tokio::test]
    async fn the_invitation_client_must_exist_be_enabled_and_register_an_endpoint() {
        with_test_database(async {
            app_client("no-endpoint", true, None).await;
            app_client("disabled", false, Some("https://app.example/login")).await;

            for client_id in ["unknown", "no-endpoint", "disabled"] {
                let error = invitation_continuation(Some(client_id.to_string()), None)
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.code,
                    ErrorCode::SignupInvitationClientInvalid,
                    "{client_id}"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_valid_client_carries_the_target_link() {
        with_test_database(async {
            app_client("orders", true, Some("https://app.example/login")).await;

            let continuation = invitation_continuation(
                Some("orders".to_string()),
                Some("https://app.example/inbox".to_string()),
            )
            .await
            .unwrap();

            assert_eq!(
                continuation,
                Some(LoginContinuation::new(
                    "orders",
                    Some("https://app.example/inbox".to_string())
                ))
            );

            let without_target: Option<LoginContinuation> =
                invitation_continuation(Some("orders".to_string()), None)
                    .await
                    .unwrap();
            assert_eq!(without_target, Some(LoginContinuation::new("orders", None)));
        })
        .await;
    }
}

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod validation_tests {
    use super::{create_user, create_user_invitation, patch_user, update_user};
    use crate::api::admin::AdminAuthenticationKind;
    use crate::api::admin::authorization::AdminAuthorization;
    use crate::data::db::with_test_database;
    use axum::Router;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::routing::{post, put};
    use db::DbStore;
    use db::ent::{
        CredentialType, Profile, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
    };
    use http::{Method, StatusCode, header::CONTENT_TYPE};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    const SUPER_ADMIN_ID: &str = "01JZ000000000000000000000A";

    /// The characters that reorder or hide rendered text: the bidirectional
    /// embeddings and overrides, the bidirectional isolates, the zero-width
    /// space, the word joiner, and the byte-order mark.
    const INVISIBLE_ORDER_CHARS: [char; 12] = [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200B}', '\u{2060}', '\u{FEFF}',
    ];

    fn audit_context() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin(SUPER_ADMIN_ID),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    fn request(method: Method, uri: &str, body: Value) -> Request {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .expect("request");
        let authorization = AdminAuthorization::super_admin_user(
            SUPER_ADMIN_ID.to_string(),
            AdminAuthenticationKind::OAuth,
            Box::default(),
        );
        request.extensions_mut().insert(authorization);
        request.extensions_mut().insert(audit_context());
        request
            .extensions_mut()
            .insert(std::sync::Arc::new(crate::gate::test_support::gate(
                gate::cfg::Config::default(),
            )));
        request
    }

    async fn send(method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let response = Router::new()
            .route("/admin/users", post(create_user))
            .route("/admin/users/invitations", post(create_user_invitation))
            .route("/admin/users/{id}", put(update_user).patch(patch_user))
            .oneshot(request(method, uri, body))
            .await
            .expect("response");
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn target_user() -> db::ent::User {
        crate::data::db::service()
            .create_user(
                Profile::new("target@example.com".into(), "target".into()),
                CredentialType::Password,
                "unused-password-hash",
                None,
                audit_context(),
            )
            .await
            .expect("target user")
    }

    async fn assert_invalid(method: Method, uri: &str, body: Value, field: &str) {
        let (status, response) = send(method.clone(), uri, body).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{method} {uri}: {response}"
        );
        assert_eq!(response["code"], "request.invalid", "{method} {uri}");
        assert_eq!(response["params"]["field"], field, "{method} {uri}");
    }

    #[tokio::test]
    async fn an_invitation_rejects_an_invalid_email_without_leaving_a_pending_signup() {
        with_test_database(async {
            assert_invalid(
                Method::POST,
                "/admin/users/invitations",
                json!({"email":"not-an-email"}),
                "email",
            )
            .await;
            assert_invalid(
                Method::POST,
                "/admin/users/invitations",
                json!({"email":"grace@example.com","givenName":"Grace\rHopper"}),
                "givenName",
            )
            .await;

            for email in ["not-an-email", "grace@example.com"] {
                assert!(
                    crate::iam::user::email_verification::check_email_verification_request(email)
                        .await
                        .unwrap()
                        .is_none(),
                    "{email}"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn creating_and_changing_a_user_reject_invalid_emails_and_dirty_names() {
        with_test_database(async {
            assert_invalid(
                Method::POST,
                "/admin/users",
                json!({"email":"not-an-email","password":"Str0ng-Passw0rd!"}),
                "email",
            )
            .await;
            assert_invalid(
                Method::POST,
                "/admin/users",
                json!({"email":"ada@example.com","password":"Str0ng-Passw0rd!","givenName":"Ada\r\nLovelace"}),
                "givenName",
            )
            .await;
            assert_invalid(
                Method::POST,
                "/admin/users",
                json!({"email":"grace@example.com","password":"Str0ng-Passw0rd!","familyName":"Hopper\u{2028}Grace"}),
                "familyName",
            )
            .await;
            for ch in INVISIBLE_ORDER_CHARS {
                assert_invalid(
                    Method::POST,
                    "/admin/users",
                    json!({"email":"ada@example.com","password":"Str0ng-Passw0rd!","givenName":format!("Ada{ch}Lovelace")}),
                    "givenName",
                )
                .await;
            }
            assert!(
                crate::data::db::get_all_users(100, 0)
                    .await
                    .unwrap()
                    .is_empty()
            );

            let user = target_user().await;
            let uri = format!("/admin/users/{}", user.id);
            for (method, body, field) in [
                (Method::PUT, json!({"email":"not-an-email"}), "email"),
                (
                    Method::PUT,
                    json!({"email":"ada@example.com","givenName":"Ada\nLovelace"}),
                    "givenName",
                ),
                (
                    Method::PUT,
                    json!({"email":"ada@example.com","familyName":"Lovelace\u{2029}"}),
                    "familyName",
                ),
                (
                    Method::PUT,
                    json!({"email":"ada@example.com","givenName":"Ada\u{202E}Lovelace"}),
                    "givenName",
                ),
                (
                    Method::PUT,
                    json!({"email":"ada@example.com","familyName":"Lovelace\u{2066}"}),
                    "familyName",
                ),
                (Method::PATCH, json!({"email":"not-an-email"}), "email"),
                (
                    Method::PATCH,
                    json!({"givenName":"Ada\u{200B}Lovelace"}),
                    "givenName",
                ),
                (
                    Method::PATCH,
                    json!({"familyName":"Lovelace\u{FEFF}"}),
                    "familyName",
                ),
            ] {
                assert_invalid(method, &uri, body, field).await;
            }

            let stored = crate::data::db::get_user_by_id(&user.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.email, user.email);
            assert_eq!(stored.given_name, None);
            assert_eq!(stored.family_name, None);

            let name = "Ada\u{200C}\u{200D}\u{200E}\u{200F}\u{061C}Lovelace";
            let (status, response) = send(
                Method::POST,
                "/admin/users",
                json!({"email":"grace@example.com","password":"Str0ng-Passw0rd!","givenName":name}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{response}");
            let stored = crate::data::db::get_user_by_email("grace@example.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.given_name.as_deref(), Some(name));
        })
        .await;
    }
}
