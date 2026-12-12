pub mod consents;
pub mod credentials;
pub mod features;
pub mod login;
pub mod logout;
pub mod organizations;
pub mod otp;
pub mod password_policy;
pub mod profile;
pub mod refresh_token;
pub(crate) mod session;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct RefreshTokenRequestBody {
    pub refresh_token: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    /// The organization this session acts in, when the user has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct UserCredentials {
    pub username: String,
    pub password: String,
    /// Optional org to act in for this session; must be one of the user's
    /// memberships. Defaults to `users.attrs.default_org`, then the oldest
    /// membership.
    #[serde(default, rename = "orgId")]
    pub org_id: Option<String>,
}

pub fn router() -> axum::Router {
    use crate::api::middleware::features::require_feature;
    use crate::conf::features::Feature;
    use axum::middleware::{from_fn, from_fn_with_state};
    use axum::routing::{delete, get, post, put};

    // Routes whose credential comes from `RequestExt::get_token`: an
    // Authorization header is the credential there, so the cookie guard steps
    // aside and the header is never replaced by the session cookie.
    let cookie_authenticated = axum::Router::new()
        .route("/account/logout", delete(logout::delete_logout))
        .route("/account/logout/all", post(logout::post_logout_all))
        .route("/account/mfa/methods", get(otp::get_mfa_methods))
        .route("/account/mfa/challenges", post(otp::post_mfa_challenge))
        .route(
            "/account/mfa/challenges/{challenge_id}",
            put(otp::put_mfa_challenge),
        )
        .route(
            "/account/session/organization",
            put(organizations::put_session_organization),
        )
        .route(
            "/account/profile",
            get(profile::get_profile).put(profile::put_profile),
        )
        .route("/account/consents", get(consents::get_consents))
        .route(
            "/account/consents/{client_id}",
            delete(consents::delete_consent),
        )
        .route(
            "/account/organizations",
            get(organizations::get_account_organizations),
        )
        .layer(from_fn(
            crate::web::origin::session_cookie_origin_middleware,
        ));

    // Routes that read no credential from the request before setting one:
    // login, OTP/MFA login, password reset, and the refresh token in the body.
    let credentialless = axum::Router::new()
        .route("/account/login", post(login::post_login))
        .route(
            "/account/login/otp/email",
            post(otp::post_login_email_otp)
                .put(otp::put_login_email_otp)
                .layer(from_fn_with_state(
                    Feature::PasswordlessLogin,
                    require_feature,
                )),
        )
        .route(
            "/account/login/mfa/challenges/{challenge_id}",
            put(otp::put_login_mfa_challenge),
        )
        .route(
            "/account/refresh-token",
            put(refresh_token::put_refresh_token),
        )
        .route(
            "/account/credentials",
            get(credentials::reset::get_credentials)
                .post(credentials::forgot::post_credentials)
                .put(credentials::reset::put_credentials),
        )
        .layer(from_fn(crate::web::origin::trusted_origin_middleware));

    axum::Router::new()
        .merge(cookie_authenticated)
        .merge(credentialless)
        .route("/account/features", get(features::get_features))
        .route(
            "/account/password-policy",
            get(password_policy::get_password_policy),
        )
}
