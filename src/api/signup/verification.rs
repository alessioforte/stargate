use super::EmailVerificationResponse;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::{
    auth::jwt::jwt_config,
    user::{link_token, signup},
};
use crate::web::request::RequestExt;
use axum::Json;
use axum::extract::Request;

#[utoipa::path(
    get,
    path = "/signup",
    tags = ["Signup"],
    params(("Authorization" = String, Header, description = "Bearer signup verification token, or the opaque token from an invitation link")),
    responses(
        (status = 200, description = "OK", body = EmailVerificationResponse),
        (status = 400, description = "Bad Request, or the invitation expired (`signup.invitation_expired`)", body = ErrorResponse),
        (status = 403, description = "The email domain is no longer allowed (`signup.domain_not_allowed`)", body = ErrorResponse),
        (status = 404, description = "Not Found (`signup.request_not_found`, `signup.invitation_not_found`), or disabled by `SIGNUP_MODE` (`feature.disabled`)", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
    )
)]
pub async fn get_signup(req: Request) -> Result<Json<EmailVerificationResponse>, ErrorResponse> {
    let token = req
        .get_bearer_token()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupTokenInvalid))?;
    // A self-registration link carries a JWT; an invitation link carries the
    // opaque base64url token, which never contains the JWT separators.
    if !token.contains('.') {
        return get_invitation_signup(&token).await;
    }

    let jwt_cfg = jwt_config();
    let claim = jwt_cfg
        .validate_signup_verification_token(&token)
        .map_err(|error| {
            ErrorResponse::new(ErrorCode::SignupTokenInvalid).with_message(error.to_string())
        })?;

    if claim.sub != "signup_request" {
        return Err(ErrorResponse::new(ErrorCode::SignupTokenInvalid));
    }

    let sid = claim
        .sid
        .clone()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupTokenInvalid))?;

    let request = crate::iam::user::email_verification::get_email_verification_request(&sid)
        .await?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupRequestNotFound))?;

    if let Some(ref claim_email) = claim.email
        && &request.email != claim_email
    {
        return Err(ErrorResponse::new(ErrorCode::SignupEmailMismatch));
    }
    super::ensure_self_service(&request.email)?;

    if signup::get_signup_request(&sid).await?.is_none() {
        signup::store_signup_request(&sid, &request).await?;
    }

    let new_claim = jwt::Claims::default()
        .subject("signup".to_string())
        .sub_id(sid)
        .email(request.email.clone());

    let token = jwt_cfg
        .generate_signup_token(new_claim)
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
    token: &str,
) -> Result<Json<EmailVerificationResponse>, ErrorResponse> {
    let token_hash = link_token::hash(token);
    let invitation = crate::data::db::get_user_invitation_by_token_hash(&token_hash)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupInvitationNotFound))?;
    if invitation.expires_at <= db::Timestamp::now() {
        return Err(ErrorResponse::new(ErrorCode::SignupInvitationExpired));
    }

    // The completion token is bound to this link: a resend replaces the hash
    // and the token opened from the previous link stops working.
    let claim = jwt::Claims::default()
        .subject("signup_invitation".to_string())
        .sub_id(invitation.id)
        .sid(token_hash)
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
