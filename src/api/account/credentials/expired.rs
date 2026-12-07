use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use db::ent::{Credential, CredentialType, User};
use serde::Serialize;
use utoipa::ToSchema;

use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::auth::login_generation::LoginGeneration;
use crate::iam::{auth::jwt::jwt_config, pwd};

/// Returned by password login instead of session tokens when the password is
/// correct (and MFA, if required, verified) but older than the effective
/// policy's `max_age_days`. The token feeds the normal change-password flow.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordExpiredResponse {
    /// Always `true`.
    pub password_expired: bool,
    pub message: String,
    /// Change-password token accepted by `PUT /account/credentials`.
    pub reset_token: String,
    /// Reset token validity in seconds (upper bound).
    pub expires_in_secs: u64,
}

/// Returns the `202` password-expired response when the user's password is
/// past its max age, `None` otherwise. Must be called only after the caller
/// has fully authenticated the user (password verified, MFA completed when
/// required), because the response hands out a password-reset token.
///
/// `credential` is the row the password was verified against; `None` rereads
/// it, for the MFA completion that verified the password in an earlier
/// request. Either way the row and `generation` must still be current when
/// the token is issued.
pub(crate) async fn maybe_password_expired_response(
    user: &User,
    credential: Option<&Credential>,
    generation: &LoginGeneration,
) -> Result<Option<Response>, ErrorResponse> {
    let changed_at = match credential {
        Some(credential) => credential.updated_at,
        None => match password_credential(user).await? {
            Some(credential) => credential.updated_at,
            None => return Ok(None),
        },
    };

    if !pwd::policy::password_expired(&user.id, changed_at).await {
        return Ok(None);
    }

    #[cfg(test)]
    crate::iam::sess::test_support::pause_at(crate::iam::sess::test_support::Stage::PasswordExpiry)
        .await;

    // A reset can land after the password was verified: it consumes the
    // pending change-password request and writes the new credential. Issuing
    // the token here would then recreate the request the reset consumed, and
    // whoever knows the old password could set a new one. Emit a token only
    // while the credential and generation are those the login authenticated.
    ensure_login_is_current(user, changed_at, generation).await?;

    // Reuse a pending change-password request when one exists (e.g. from the
    // forgot flow) so the emailed link stays valid; issuing the token renews
    // it, so `expires_in_secs` holds for the request too.
    let sid = pwd::reset::issue_change_password_request(&user.email, None).await?;

    #[cfg(test)]
    crate::iam::sess::test_support::pause_at(
        crate::iam::sess::test_support::Stage::PasswordRequestIssued,
    )
    .await;

    // The reset deletes the request again after committing the credential; a
    // login that runs between its first deletion and that commit recreates the
    // request right here. Recheck after issuing, so a reset that committed in
    // the meantime leaves neither a token nor its fresh request behind. The
    // only remaining window is a crash between that commit and the reset's
    // second deletion, until this request expires.
    if let Err(error) = ensure_login_is_current(user, changed_at, generation).await {
        if error.code == ErrorCode::AuthInvalidCredentials {
            pwd::reset::delete_change_password_request(&user.email).await?;
        }
        return Err(error);
    }

    let claim = jwt::Claims::default()
        .sub_id(user.id.clone())
        .email(user.email.clone())
        .sid(sid);
    let reset_token = jwt_config()
        .generate_password_reset_token(claim)
        .map_err(ErrorResponse::internal)?;

    let body = PasswordExpiredResponse {
        password_expired: true,
        message: "Password has expired and must be changed".to_string(),
        reset_token,
        expires_in_secs: pwd::reset::CHANGE_PASSWORD_REQUEST_TTL_SECS,
    };
    let mut response = Json(body).into_response();
    *response.status_mut() = StatusCode::ACCEPTED;
    Ok(Some(response))
}

async fn password_credential(user: &User) -> Result<Option<Credential>, ErrorResponse> {
    crate::data::db::get_credential(&user.id, CredentialType::Password)
        .await
        .map_err(ErrorResponse::internal)
}

/// Whether the password credential and the login generation are still the
/// values the login authenticated. A changed value answers invalid credentials
/// so no caller can pair an old password with a new reset request.
async fn ensure_login_is_current(
    user: &User,
    changed_at: DateTime<Utc>,
    generation: &LoginGeneration,
) -> Result<(), ErrorResponse> {
    let unchanged = password_credential(user)
        .await?
        .is_some_and(|current| current.updated_at == changed_at);
    if !unchanged {
        return Err(ErrorResponse::new(ErrorCode::AuthInvalidCredentials));
    }
    generation.check(&user.id).await
}
