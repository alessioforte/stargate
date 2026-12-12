use super::EmailVerificationResponse;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::{
    auth::jwt::jwt_config,
    user::{email_verification, link_token, signup::PendingSignupProfile},
};
use crate::web::request::RequestExt;
use axum::Json;
use axum::extract::Request;
use db::ent::UserInvitation;

#[utoipa::path(
    get,
    path = "/signup",
    tags = ["Signup"],
    params(("Authorization" = String, Header, description = "Bearer opaque token from a signup or invitation link")),
    responses(
        (status = 200, description = "OK, with a completion token for `/signup`", body = EmailVerificationResponse),
        (status = 400, description = "Bad Request, or the invitation expired (`signup.invitation_expired`)", body = ErrorResponse),
        (status = 403, description = "The email domain is no longer allowed (`signup.domain_not_allowed`)", body = ErrorResponse),
        (status = 404, description = "The link expired, was already used, or names no request (`signup.request_not_found`), or disabled by `SIGNUP_MODE` (`feature.disabled`)", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
    )
)]
pub async fn get_signup(req: Request) -> Result<Json<EmailVerificationResponse>, ErrorResponse> {
    let token = req
        .get_bearer_token()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupTokenInvalid))?;
    let token_hash = link_token::hash(&token);

    // A pending self-service signup lives in the store; an invitation is a
    // durable row. Checking the store first keeps the flow closed with
    // `503 auth.state_unavailable` when the store is down, and only a token
    // that names no pending signup reaches the invitation row.
    if let Some(request) =
        email_verification::validate_email_verification_token(&token_hash).await?
    {
        return get_self_service_signup(request, &token_hash).await;
    }

    if let Some(invitation) = crate::data::db::get_user_invitation_by_token_hash(&token_hash)
        .await
        .map_err(ErrorResponse::internal)?
    {
        return get_invitation_signup(invitation, &token_hash).await;
    }

    Err(ErrorResponse::new(ErrorCode::SignupRequestNotFound))
}

/// Exchange a self-service token for the completion token the signup page
/// posts. The record still has to be the one its address lookup names, so a
/// resend ends a page already opened from the previous link.
async fn get_self_service_signup(
    request: PendingSignupProfile,
    token_hash: &str,
) -> Result<Json<EmailVerificationResponse>, ErrorResponse> {
    super::ensure_self_service(&request.email)?;

    let claim = jwt::Claims::default()
        .subject("signup".to_string())
        .sub_id(token_hash.to_string())
        .email(request.email.clone());

    let token = jwt_config()
        .generate_signup_token(claim)
        .map_err(ErrorResponse::internal)?;

    Ok(Json(EmailVerificationResponse {
        token,
        email: request.email,
        given_name: None,
        family_name: None,
        nickname: None,
        phone_number: None,
    }))
}

/// An invitation link opens the signup page for the stored profile and returns
/// a short-lived completion token bound to the invitation, so the opaque token
/// is exchanged once and the page can retry the completion without it.
async fn get_invitation_signup(
    invitation: UserInvitation,
    token_hash: &str,
) -> Result<Json<EmailVerificationResponse>, ErrorResponse> {
    if invitation.expires_at <= db::Timestamp::now() {
        return Err(ErrorResponse::new(ErrorCode::SignupInvitationExpired));
    }

    // The completion token is bound to this link: a resend replaces the hash
    // and the token opened from the previous link stops working.
    let claim = jwt::Claims::default()
        .subject("signup_invitation".to_string())
        .sub_id(invitation.id)
        .sid(token_hash.to_string())
        .email(invitation.email.clone());
    let token = jwt_config()
        .generate_signup_token(claim)
        .map_err(ErrorResponse::internal)?;

    Ok(Json(EmailVerificationResponse {
        token,
        email: invitation.email,
        given_name: invitation.given_name,
        family_name: invitation.family_name,
        nickname: invitation.nickname,
        phone_number: invitation.phone_number,
    }))
}
