use crate::err::ErrorResponse;
use crate::web::request::RequestExt;
use axum::Json;
use axum::extract::Request;
use axum::response::Response;

use crate::iam::otp::service::{complete_passwordless_email_otp, start_passwordless_email_otp};
use crate::iam::otp::types::{
    OtpChallengeResponse, PasswordlessEmailOtpRequestBody, PasswordlessEmailOtpVerifyRequestBody,
};

#[utoipa::path(
    post,
    path = "/account/login/otp/email",
    tags = ["Account"],
    summary = "Request Passwordless Email OTP",
    description = "Start a passwordless login by sending an email one-time password (`PASSWORDLESS_LOGIN_ENABLED=true` only). The response is generic even when the account does not exist.",
    request_body = PasswordlessEmailOtpRequestBody,
    responses(
        (status = 200, description = "OK", body = OtpChallengeResponse),
        (status = 400, description = "Bad Request", body = ErrorResponse),
        (status = 404, description = "Passwordless login is disabled (`PASSWORDLESS_LOGIN_ENABLED`, `feature.disabled`)", body = ErrorResponse),
        (status = 429, description = "Too Many Requests", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
#[axum::debug_handler]
pub async fn post_login_email_otp(
    req: Request,
) -> Result<Json<OtpChallengeResponse>, ErrorResponse> {
    let client = req.get_client_network();
    let body = crate::web::body::json_body::<PasswordlessEmailOtpRequestBody>(req).await?;
    Ok(Json(
        start_passwordless_email_otp(&body.email, &client).await?,
    ))
}

#[utoipa::path(
    put,
    path = "/account/login/otp/email",
    tags = ["Account"],
    summary = "Verify Passwordless Email OTP",
    description = "Verify a passwordless email OTP challenge and issue normal session tokens.",
    request_body = PasswordlessEmailOtpVerifyRequestBody,
    responses(
        (status = 200, description = "OK", body = crate::api::account::AuthResponse),
        (status = 400, description = "Bad Request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Passwordless login is disabled (`PASSWORDLESS_LOGIN_ENABLED`, `feature.disabled`)", body = ErrorResponse),
        (status = 429, description = "Too Many Requests", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
#[axum::debug_handler]
pub async fn put_login_email_otp(req: Request) -> Result<Response, ErrorResponse> {
    let secure = req.is_https();
    let body = crate::web::body::json_body::<PasswordlessEmailOtpVerifyRequestBody>(req).await?;
    let (user, auth_time, generation) =
        complete_passwordless_email_otp(&body.challenge_id, &body.code).await?;
    crate::api::account::session::issue_user_session(
        user,
        auth_time,
        None,
        vec![oidc::authentication::AMR_OTP.to_string()],
        &generation,
        secure,
    )
    .await
}
