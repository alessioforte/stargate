use crate::err::ErrorResponse;
use crate::iam::otp::service::complete_login_mfa;
use crate::iam::otp::types::{
    LoginFirstFactor, LoginMfaRequiredResponse, MfaChallengeVerifyRequestBody,
};
use crate::web::request::RequestExt;
use axum::Json;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[utoipa::path(
    put,
    path = "/account/login/mfa/challenges/{challenge_id}",
    tags = ["Account", "MFA"],
    summary = "Verify Login MFA Challenge",
    description = "Verify a pending MFA challenge created during password or social sign-in and issue normal session tokens.",
    params(("challenge_id" = String, Path, description = "Pending login MFA challenge ID")),
    request_body = MfaChallengeVerifyRequestBody,
    responses(
        (status = 200, description = "OK", body = crate::api::account::AuthResponse),
        (status = 202, description = "Password expired (password login only)", body = crate::api::account::credentials::expired::PasswordExpiredResponse),
        (status = 400, description = "Bad Request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 409, description = "Conflict", body = ErrorResponse),
        (status = 429, description = "Too Many Requests", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
#[axum::debug_handler]
pub async fn put_login_mfa_challenge(
    Path(challenge_id): Path<String>,
    req: Request,
) -> Result<Response, ErrorResponse> {
    let client = req.get_client_network();
    let secure = req.is_https();
    let device = req.get_cookie_value(crate::web::cookies::device_cookie_name(secure));
    let body = crate::web::body::json_body::<MfaChallengeVerifyRequestBody>(req).await?;

    let (user, auth_time, first_factor, generation) =
        complete_login_mfa(&challenge_id, &body.code).await?;
    let requested_org_id = match first_factor {
        LoginFirstFactor::Federated => {
            let amr =
                oidc::authentication::with_otp(&[oidc::authentication::AMR_FEDERATED.to_string()]);
            return crate::api::account::session::issue_user_session(
                user,
                auth_time,
                None,
                amr,
                &generation,
                secure,
            )
            .await;
        }
        LoginFirstFactor::Password { requested_org_id } => requested_org_id,
    };
    let devices =
        crate::iam::auth::device_cookie::Devices::read(device.as_deref(), &user.id, &generation);

    // The user is now fully authenticated (password + MFA); an expired
    // password swaps the session for a change-password token.
    if let Some(response) =
        crate::api::account::credentials::expired::maybe_password_expired_response(
            &user,
            None,
            &generation,
        )
        .await?
    {
        return Ok(response);
    }

    let password_and_code =
        oidc::authentication::with_otp(&[oidc::authentication::AMR_PASSWORD.to_string()]);
    crate::api::account::session::issue_password_session(
        user,
        auth_time,
        requested_org_id.as_deref(),
        password_and_code,
        crate::iam::sess::issuance::PasswordLogin {
            client: &client,
            generation: &generation,
            devices: &devices,
        },
        secure,
    )
    .await
}

impl IntoResponse for LoginMfaRequiredResponse {
    fn into_response(self) -> Response {
        (StatusCode::ACCEPTED, Json(self)).into_response()
    }
}
