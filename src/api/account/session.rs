use super::AuthResponse;
use crate::err::ErrorResponse;
use crate::iam::sess::issuance::{IssuedSession, start_user_session};
use crate::web::cookies::{build_device_cookie, build_jwt_cookie};
use axum::Json;
use axum::response::{IntoResponse, Response};
use http::header::SET_COOKIE;

/// The session cookie that carries the access token. `secure` follows the
/// listener that answered the request.
pub(crate) fn session_cookie(session: &IssuedSession, secure: bool) -> String {
    build_jwt_cookie(&session.access_token, session.access_ttl_secs, secure)
}

/// The tokens as JSON, with the session cookie and, after a password login,
/// the renewed device cookie.
pub(crate) fn session_response(
    session: IssuedSession,
    secure: bool,
) -> Result<Response, ErrorResponse> {
    let cookie = session_cookie(&session, secure);
    let device_cookie = session
        .device_cookie
        .as_deref()
        .map(|token| build_device_cookie(token, crate::iam::auth::device_cookie::TTL_SECS, secure));
    let body = AuthResponse {
        access_token: session.access_token,
        refresh_token: session.refresh_token,
        token_type: "Bearer".to_string(),
        org_id: session.org_id,
    };
    let mut resp = Json(body).into_response();
    for value in [Some(cookie), device_cookie].into_iter().flatten() {
        resp.headers_mut().append(
            SET_COOKIE,
            value
                .parse()
                .map_err(|_| ErrorResponse::internal("invalid cookie header"))?,
        );
    }
    Ok(resp)
}

/// Sign `user` in and answer with the tokens; see [`start_user_session`].
pub(crate) async fn issue_user_session(
    user: db::ent::User,
    auth_time: usize,
    requested_org_id: Option<&str>,
    amr: Vec<String>,
    generation: &crate::iam::auth::login_generation::LoginGeneration,
    secure: bool,
) -> Result<Response, ErrorResponse> {
    session_response(
        start_user_session(user, auth_time, requested_org_id, amr, generation).await?,
        secure,
    )
}

/// Complete a password login and remember its server-resolved source address.
pub(crate) async fn issue_password_session(
    user: db::ent::User,
    auth_time: usize,
    requested_org_id: Option<&str>,
    amr: Vec<String>,
    login: crate::iam::sess::issuance::PasswordLogin<'_>,
    secure: bool,
) -> Result<Response, ErrorResponse> {
    session_response(
        crate::iam::sess::issuance::start_password_session(
            user,
            auth_time,
            requested_org_id,
            amr,
            login,
        )
        .await?,
        secure,
    )
}
