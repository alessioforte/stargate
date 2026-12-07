use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::auth::jwt::jwt_config;
use crate::iam::auth::revocation::{RevocationConfirmations, revoke_claims};
use crate::web::cookies::build_jwt_cookie;
use crate::web::messages::{MessageCode, MessageResponse};
use crate::web::request::RequestExt;
use axum::Json;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use http::header::SET_COOKIE;

#[utoipa::path(
    delete,
    path = "/account/logout",
    tags = ["Account"],
    summary = "User Logout",
    description = "Log out the currently authenticated user by invalidating their session and clearing the session cookie.",
    responses(
        (status = 200, description = "OK", body = MessageResponse),
        (status = 401, description = "Unauthorized - Invalid Token", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
pub async fn delete_logout(req: Request) -> Result<Response, ErrorResponse> {
    let token = req
        .get_token()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::AuthTokenMissing))?;

    let claims = jwt_config()
        .validate_session_access_token(&token)
        .map_err(|_| ErrorResponse::new(ErrorCode::AuthTokenInvalid))?;

    let mut confirmations = RevocationConfirmations::default();
    confirmations.record(revoke_claims(&claims).await)?;
    confirmations.record(crate::iam::sess::registry::end_token_session(&claims).await)?;
    confirmations.finish(())?;
    logged_out(
        MessageResponse::new(MessageCode::LogoutCompleted),
        req.is_https(),
    )
}

#[utoipa::path(
    post,
    path = "/account/logout/all",
    tags = ["Account"],
    summary = "Logout Everywhere",
    description = "Invalidate every session of the authenticated user, including forked org-context sessions on other devices, and clear this browser's session cookie. Access and refresh tokens stop working immediately.",
    responses(
        (status = 200, description = "OK", body = MessageResponse),
        (status = 401, description = "Unauthorized - Invalid Token", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
pub async fn post_logout_all(req: Request) -> Result<Response, ErrorResponse> {
    let session = crate::iam::sess::registry::authenticated_session(req.get_token()).await?;

    let revoked = crate::iam::sess::registry::revoke_all_sessions(&session.user.id).await?;
    tracing::info!(user_id = %session.user.id, revoked, "user logged out everywhere");

    logged_out(
        MessageResponse::new(MessageCode::AllSessionsLoggedOut),
        req.is_https(),
    )
}

/// The logout answer: the message, and a `Set-Cookie` that drops the session
/// cookie of this request's scheme. The tokens are already revoked, so a
/// cookie left behind would only keep presenting a dead session.
fn logged_out(body: MessageResponse, secure: bool) -> Result<Response, ErrorResponse> {
    let mut response = Json(body).into_response();
    let cookie = build_jwt_cookie("", 0, secure)
        .parse()
        .map_err(|_| ErrorResponse::internal("invalid cookie header"))?;
    response.headers_mut().append(SET_COOKIE, cookie);
    Ok(response)
}
