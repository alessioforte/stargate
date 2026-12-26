use super::{AuthResponse, UserCredentials};
use crate::api::account::credentials::expired::maybe_password_expired_response;
use crate::api::account::otp::LoginMfaRequiredResponse;
use crate::api::account::session::issue_password_session;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::auth::login_guard;
use crate::iam::otp::service::maybe_start_login_mfa;
use crate::iam::otp::types::LoginFirstFactor;
use crate::web::request::RequestExt;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use db::ent::CredentialType;

#[utoipa::path(
    post,
    path = "/account/login",
    tags = ["Account"],
    summary = "User Login",
    description = "Authenticate a user using their username and password. On successful authentication, an access token and a refresh token are issued.",
    request_body = UserCredentials,
    responses(
        (status = 200, description = "OK", body = AuthResponse),
        (status = 202, description = "MFA Required (body: LoginMfaRequiredResponse) or Password Expired (body: PasswordExpiredResponse, carries a change-password resetToken)", body = LoginMfaRequiredResponse),
        (status = 429, description = "Too Many Requests", body = ErrorResponse),
        (status = 401, description = "Unauthorized - Invalid Credentials", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
pub async fn post_login(req: Request) -> Result<Response, ErrorResponse> {
    let client = req.get_client_network();
    let secure = req.is_https();
    let device = req.get_cookie_value(crate::web::cookies::device_cookie_name(secure));

    let credentials = crate::web::body::json_body::<UserCredentials>(req).await?;

    let (user, user_credential, generation, devices) = verify_login_password(
        &client,
        device.as_deref(),
        &credentials.username,
        &credentials.password,
    )
    .await?;

    let auth_time = jiff::Timestamp::now().as_second() as usize;

    let first_factor = LoginFirstFactor::Password {
        requested_org_id: credentials.org_id.clone(),
    };
    if let Some(challenge) =
        maybe_start_login_mfa(&user, auth_time, first_factor, &generation).await?
    {
        return Ok(challenge.into_response());
    }

    // For MFA users the expiry check runs after MFA verification instead, so
    // an expired password alone never yields a reset token.
    if let Some(response) =
        maybe_password_expired_response(&user, Some(&user_credential), &generation).await?
    {
        return Ok(response);
    }

    issue_password_session(
        user,
        auth_time,
        credentials.org_id.as_deref(),
        vec![oidc::authentication::AMR_PASSWORD.to_string()],
        crate::iam::sess::issuance::PasswordLogin {
            client: &client,
            generation: &generation,
            devices: &devices,
        },
        secure,
    )
    .await
}

/// Check a username/password pair under the login guard: throttling,
/// constant-time unknown-user handling, failed-attempt accounting, and a
/// background rehash when the stored hash is outdated. Shared by the JSON
/// login API and the OpenID Provider login page. `device` is the device cookie
/// the browser presented, if any.
pub(crate) async fn verify_login_password(
    client: &str,
    device: Option<&str>,
    username: &str,
    password: &str,
) -> Result<
    (
        db::ent::User,
        db::ent::Credential,
        crate::iam::auth::login_generation::LoginGeneration,
        crate::iam::auth::device_cookie::Devices,
    ),
    ErrorResponse,
> {
    let login_identifier = username.trim();

    let valid_device_cookie = device.is_some_and(|token| {
        crate::iam::auth::jwt::jwt_config()
            .validate_device_cookie(token)
            .is_ok()
    });
    if !valid_device_cookie
        && let login_guard::Admission::Limited { retry_after } = login_guard::check_network(client)
            .await
            .map_err(login_guard_unavailable)?
    {
        return Err(login_rate_limited(retry_after));
    }

    // The generation is read before the password: it fences the credential
    // against a concurrent change and retires device entries issued before a
    // full revocation.
    let (user, generation) = match crate::data::db::get_user_by_login(login_identifier)
        .await
        .map_err(ErrorResponse::internal)?
    {
        Some(user) => {
            let generation =
                crate::iam::auth::login_generation::LoginGeneration::read(&user.id).await?;
            (Some(user), Some(generation))
        }
        None => (None, None),
    };
    let devices = match (&user, &generation) {
        (Some(user), Some(generation)) => Some(crate::iam::auth::device_cookie::Devices::read(
            device, &user.id, generation,
        )),
        _ => None,
    };

    let throttle = match &user {
        Some(u) => login_guard::LoginThrottle::for_user(client, &u.id, devices.as_ref()),
        // Identifiers match case-insensitively, so casing never opens a
        // fresh bucket for an unknown one.
        None => {
            login_guard::LoginThrottle::for_identifier(client, &login_identifier.to_lowercase())
        }
    };

    let attempt = match throttle.reserve().await.map_err(login_guard_unavailable)? {
        login_guard::Admission::Allowed(attempt) => attempt,
        login_guard::Admission::Limited { retry_after } => {
            return Err(login_rate_limited(retry_after));
        }
    };

    let checked = async {
        let credential = match user.as_ref() {
            Some(user) => crate::data::db::get_credential(&user.id, CredentialType::Password)
                .await
                .map_err(ErrorResponse::internal)?,
            None => None,
        };
        // Use the same Argon2 path for unknown users and users without a password.
        let hash = credential
            .as_ref()
            .map(|credential| credential.value.clone())
            .unwrap_or_else(crate::iam::pwd::hash::dummy_hash);
        let check = crate::iam::pwd::hash::check_password(password.to_string(), hash).await?;
        Ok::<_, ErrorResponse>((credential, check))
    }
    .await;
    let (credential, password_check) = match checked {
        Ok(checked) => checked,
        Err(error) => {
            attempt.refund().await;
            return Err(error);
        }
    };

    let (Some(user), Some(user_credential), true) = (user, credential, password_check.valid) else {
        return Err(ErrorResponse::new(ErrorCode::AuthInvalidCredentials));
    };
    let generation = generation.expect("a verified user has a login generation");
    let devices = devices.expect("a verified user has device state");
    #[cfg(test)]
    crate::iam::sess::test_support::pause_at(
        crate::iam::sess::test_support::Stage::PasswordVerified,
    )
    .await;
    generation.check(&user.id).await?;
    attempt.refund().await;

    if password_check.needs_rehash {
        spawn_credential_rehash(
            user.id.clone(),
            password.to_string(),
            user_credential.value.clone(),
        );
    }

    Ok((user, user_credential, generation, devices))
}

/// Re-encode a verified password in the background when its stored hash
/// predates the current Argon2 configuration (cost change or new pepper).
/// Best-effort: failures only log, and the value-guarded update makes
/// concurrent logins race-safe.
fn spawn_credential_rehash(user_id: String, password: String, old_hash: String) {
    tokio::spawn(async move {
        let new_hash = match crate::iam::pwd::hash::try_rehash_password(password).await {
            Ok(Some(hash)) => hash,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "credential rehash skipped");
                return;
            }
        };
        let audit_context = db::ent::TrustedAuditContext::background(
            db::ent::TrustedAuditBoundary::application(),
            db::ent::TrustedBackgroundActor::system(None),
        );
        match crate::data::db::rehash_credential(&user_id, &old_hash, &new_hash, audit_context)
            .await
        {
            Ok(true) => tracing::info!("credential hash upgraded for user {user_id}"),
            Ok(false) => {
                tracing::debug!("credential rehash skipped: hash changed concurrently")
            }
            Err(error) => tracing::warn!("credential rehash failed: {error}"),
        }
    });
}

fn login_guard_unavailable(error: store::StoreError) -> ErrorResponse {
    tracing::error!("Login guard unavailable: {}", error);
    ErrorResponse::new(ErrorCode::AuthLoginUnavailable)
}

fn login_rate_limited(retry_after: u64) -> ErrorResponse {
    let mut error = ErrorResponse::new(ErrorCode::AuthLoginRateLimited);
    error.insert_header("Retry-After", &retry_after.to_string());
    error
}

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod tests {
    use super::*;
    use crate::iam::pwd::hash::with_exhausted_budget;
    use ::db::ent::{Profile, TrustedAuditContext};
    use axum::response::IntoResponse;

    #[tokio::test]
    async fn exhausted_network_rejects_json_and_oauth_logins_without_querying_sql() {
        use crate::iam::oidc::{interactions, request::AuthorizationRequest};
        use db::DbStore;
        use serde_json::json;

        let login_request = |ip: &str, uri: &str, body: serde_json::Value| {
            let mut request = Request::builder()
                .method("POST")
                .uri(uri)
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            request.extensions_mut().insert(crate::srv::test_connection(
                std::net::SocketAddr::new(ip.parse().unwrap(), 12345),
            ));
            crate::srv::client_ip::prepare(&mut request);
            request
        };

        let service = db::service::init("sqlite::memory:").await.unwrap();
        service.migrate().await.unwrap();
        let user = service
            .create_user(
                Profile::new("blocked@example.test".into(), "blocked".into()),
                CredentialType::Password,
                "irrelevant",
                None,
                TrustedAuditContext::admin_control_plane(
                    db::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
                    db::ent::TrustedAuditRequest::from_http(
                        ulid::Ulid::generate().to_string(),
                        None,
                        None,
                        None,
                    ),
                ),
            )
            .await
            .unwrap();
        // This second database has no schema: a user query fails. Injecting
        // it proves a 429 came before SQL, for an existing account too.
        let unavailable = db::service::init("sqlite::memory:").await.unwrap();
        assert!(unavailable.get_user_by_login(&user.email).await.is_err());
        crate::data::db::with_test_service(unavailable, async {
            let network = "2001:db8:fb::/64";
            for index in 0..20 {
                let throttle = login_guard::LoginThrottle::for_identifier(
                    network,
                    &format!("blocked-{index}"),
                );
                assert!(matches!(
                    throttle.reserve().await.unwrap(),
                    login_guard::Admission::Allowed(_)
                ));
            }
            let interaction = interactions::park(AuthorizationRequest::default())
                .await
                .unwrap();
            let mut json_answers = Vec::new();
            let mut form_answers = Vec::new();
            for username in [&user.email, "unknown@example.test"] {
                for cookie in [None, Some("invalid-signature")] {
                    let mut request = login_request(
                        "2001:db8:fb::1",
                        "/account/login",
                        json!({"username":username,"password":"irrelevant"}),
                    );
                    if let Some(cookie) = cookie {
                        request.headers_mut().insert(
                            http::header::COOKIE,
                            format!("stargate_device={cookie}").parse().unwrap(),
                        );
                    }
                    let response = post_login(request).await.unwrap_err().into_response();
                    assert_eq!(response.status(), 429);
                    assert!(
                        response.headers()["retry-after"]
                            .to_str()
                            .unwrap()
                            .parse::<u64>()
                            .unwrap()
                            > 0
                    );
                    json_answers.push(
                        axum::body::to_bytes(response.into_body(), 4096)
                            .await
                            .unwrap(),
                    );

                    let mut request = login_request("2001:db8:fb::1", "/oauth/login", json!(null));
                    request.headers_mut().insert(
                        http::header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded".parse().unwrap(),
                    );
                    request.headers_mut().insert(
                        http::header::COOKIE,
                        format!(
                            "oauth_interaction={interaction}; stargate_device={}",
                            cookie.unwrap_or_default()
                        )
                        .parse()
                        .unwrap(),
                    );
                    *request.body_mut() = axum::body::Body::from(
                        url::form_urlencoded::Serializer::new(String::new())
                            .append_pair("username", username)
                            .append_pair("password", "irrelevant")
                            .finish(),
                    );
                    let response = crate::api::oidc::login::post_login(request).await;
                    assert_eq!(response.status(), 303);
                    let location = response.headers()[http::header::LOCATION].clone();
                    assert!(
                        location
                            .to_str()
                            .unwrap()
                            .contains("error=too_many_attempts")
                    );
                    form_answers.push(location);
                }
            }
            assert!(json_answers.windows(2).all(|pair| pair[0] == pair[1]));
            assert!(form_answers.windows(2).all(|pair| pair[0] == pair[1]));
        })
        .await;
    }

    #[tokio::test]
    async fn overload_is_identical_for_known_missing_and_passwordless_users_without_failed_attempts()
     {
        crate::data::db::with_test_database(async {
            let suffix = ulid::Ulid::generate().to_string();
            let mut usernames = vec![format!("missing-{suffix}")];
            for (nickname, kind) in [
                (format!("known-{suffix}"), CredentialType::Password),
                (format!("federated-{suffix}"), CredentialType::Oauth),
            ] {
                crate::data::db::create_user(
                    Profile::new(format!("{nickname}@example.com"), nickname.clone()),
                    kind,
                    "irrelevant",
                    None,
                    TrustedAuditContext::admin_control_plane(
                        db::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
                        db::ent::TrustedAuditRequest::from_http(
                            ulid::Ulid::generate().to_string(),
                            None,
                            None,
                            None,
                        ),
                    ),
                )
                .await
                .unwrap();
                usernames.push(nickname);
            }
            let ip = "203.0.113.248";
            for username in usernames {
                let error =
                    with_exhausted_budget(verify_login_password(ip, None, &username, "password"))
                        .await
                        .err()
                        .unwrap();
                assert_eq!(error.code, ErrorCode::IamOverloaded);
                let response = error.into_response();
                assert_eq!(response.status(), 503);
                assert_eq!(response.headers().get_all("retry-after").iter().count(), 1);
                assert_eq!(response.headers()["retry-after"], "10");
            }
            // The overloads left enough room for the entire source allowance.
            for n in 0..20 {
                let username = format!("probe-{n}-{suffix}");
                let throttle = login_guard::LoginThrottle::for_identifier(ip, &username);
                assert!(matches!(
                    throttle.reserve().await.unwrap(),
                    login_guard::Admission::Allowed(_)
                ));
            }
        })
        .await;
    }
}
