use super::ChangePasswordRequestBody;
use crate::ctx::audit_request_from;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::pwd;
use crate::iam::user::{
    link_token,
    profile::{format_name, locale as user_locale},
};
use crate::web::messages::{MessageCode, MessageWithContinuation};
use crate::web::request::RequestExt;
use axum::Json;
use axum::extract::Request;
use axum::http::StatusCode;
use smtp::{Smtp, Template};
use tracing::error;

#[utoipa::path(
    get,
    path = "/account/credentials",
    tags = ["Account"],
    summary = "Verify Password Reset Token",
    description = "Check that a password-reset link is still usable without consuming it.",
    params(("Authorization" = String, Header, description = "Bearer password-reset token")),
    responses(
        (status = 204, description = "The token is valid"),
        (status = 401, description = "The token is unknown, expired, or already used (`password.reset_request_invalid`)", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
pub async fn get_credentials(req: Request) -> Result<StatusCode, ErrorResponse> {
    let token = req
        .get_bearer_token()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::PasswordResetRequestInvalid))?;
    pwd::reset::validate_change_password_token(&token)
        .await?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::PasswordResetRequestInvalid))?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/account/credentials",
    tags = ["Account"],
    summary = "Change Password",
    description = "Change the user's password using a valid password reset token. The token is consumed once.",
    request_body = ChangePasswordRequestBody,
    responses(
        (status = 200, description = "OK, plus the app to continue on when the reset started there", body = MessageWithContinuation),
        (status = 400, description = "Bad Request", body = ErrorResponse),
        (status = 401, description = "The token is unknown, expired, or already used (`password.reset_request_invalid`)", body = ErrorResponse),
        (status = 404, description = "User not found", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse)
    )
)]
pub async fn put_credentials(req: Request) -> Result<Json<MessageWithContinuation>, ErrorResponse> {
    let audit_request = audit_request_from(req.extensions());

    let body = crate::web::body::json_body::<ChangePasswordRequestBody>(req).await?;

    let token_hash = link_token::hash(&body.token);
    let stored = pwd::reset::validate_change_password_token(&body.token)
        .await?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::PasswordResetRequestInvalid))?;
    let email = stored.email.clone();

    let user = crate::data::db::get_user_by_email(&email)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::UserNotFound))?;

    pwd::policy::validate_for_user(&user, &body.password).await?;

    // The app the reset began in still has to be enabled and keep its endpoint
    // (OpenID Connect Core 1.0 §4).
    let continuation =
        crate::iam::oidc::continuation::complete(stored.continuation.as_ref(), &user.email)
            .await
            .map_err(ErrorResponse::internal)?;

    let password = pwd::hash::hash_password(body.password.clone()).await?;

    // Consume the request before writing: failed or concurrent consumption must
    // never leave a successful password change with a reusable reset link.
    if pwd::reset::take_change_password_request(&token_hash)
        .await?
        .is_none()
    {
        return Err(ErrorResponse::new(ErrorCode::PasswordResetRequestInvalid));
    }

    #[cfg(test)]
    crate::iam::sess::test_support::pause_at(
        crate::iam::sess::test_support::Stage::ResetRequestConsumed,
    )
    .await;

    let audit_context = db::ent::TrustedAuditContext::application(
        db::ent::TrustedAuditActor::user(&user.id),
        audit_request,
    );
    crate::data::db::change_password(&user.id, &password, audit_context)
        .await
        .map_err(|e| {
            error!("Could not update password: {:?}", e);
            ErrorResponse::new(ErrorCode::PasswordUpdateFailed)
        })?;

    // A password-expired login that verified the previous password can have
    // recreated the request between the consumption above and this commit.
    // Delete again: from here the login's recheck sees the new credential, and
    // the request it may have just renewed must not outlive the reset. A crash
    // or a store error between the commit and this deletion is the only
    // remaining window until that request expires. Revoke even when the
    // deletion fails, then answer with the first failure.
    let deletion = pwd::reset::delete_change_password_request(&email).await;
    let revocation = crate::iam::cleanup::retry_resource("user", &user.id).await;
    let cleanup = deletion
        .err()
        .map(ErrorResponse::from)
        .or_else(|| revocation.err());

    // The password is already committed, so notify the owner before answering
    // with the cleanup error.
    let given_name = user.given_name.clone().unwrap_or_default();
    let family_name = user.family_name.clone().unwrap_or_default();
    let locale = user_locale(&user).unwrap_or_else(smtp::default_locale);
    let notification = tokio::task::spawn_blocking(move || {
        if let Err(e) = Smtp::new()
            .template(Template::PasswordChangedNotification)
            .locale(locale)
            .to(user.email.clone())
            .name(Some(format_name(&given_name, &family_name)))
            .build()
            .and_then(|smtp| smtp.send())
        {
            error!("Could not send email: {:?}", e);
        }
        #[cfg(test)]
        test_support::notified();
    })
    .await;

    if let Some(error) = cleanup {
        return Err(error);
    }
    notification.map_err(ErrorResponse::internal)?;

    Ok(Json(match continuation {
        Some(continuation) => MessageWithContinuation::new(MessageCode::PasswordChanged)
            .with_app_redirect(continuation.url, continuation.client_name),
        None => MessageWithContinuation::new(MessageCode::PasswordChanged),
    }))
}

#[cfg(test)]
mod test_support {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NOTIFICATIONS: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn notified() {
        NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(all(feature = "memory", feature = "sqlite"))]
    pub(crate) fn notification_count() -> usize {
        NOTIFICATIONS.load(Ordering::Relaxed)
    }
}

#[cfg(all(test, feature = "memory", feature = "sqlite"))]
mod tests {
    use super::put_credentials;
    use crate::data::db::with_test_database;
    use crate::err::ErrorCode;
    use crate::iam::auth::login_generation::LoginGeneration;
    use crate::iam::oidc::continuation::LoginContinuation;
    use crate::iam::sess::test_support::{Pause, Stage};
    use crate::iam::sess::{issuance, registry};
    use crate::iam::{auth::jwt::jwt_config, pwd};
    use axum::body::Body;
    use db::ent::{CredentialType, OAuthClient, Profile, TrustedAuditActor, TrustedAuditContext};
    use http::{Method, Request, header::CONTENT_TYPE};
    use store::memory::faults;

    const PASSWORD: &str = "Str0ng-Passw0rd!";

    async fn user(email: &str, nickname: &str) -> String {
        let context = TrustedAuditContext::application(
            TrustedAuditActor::anonymous(),
            db::ent::TrustedAuditRequest::from_http(
                ulid::Ulid::generate().to_string(),
                None,
                None,
                None,
            ),
        );
        crate::data::db::create_user(
            Profile::new(email.to_string(), nickname.to_string()),
            CredentialType::Password,
            "TEST_PASSWORD_HASH",
            None,
            context,
        )
        .await
        .expect("create user")
        .id
    }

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
            vec!["https://orders.example/callback".to_string()],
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

    fn verify_request(token: &str) -> Request<Body> {
        Request::builder()
            .method(Method::GET)
            .uri("/account/credentials")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .expect("request")
    }

    fn change_password_request(token: &str) -> Request<Body> {
        let body = serde_json::json!({ "token": token, "password": PASSWORD });
        Request::builder()
            .method(Method::PUT)
            .uri("/account/credentials")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .expect("request")
    }

    async fn change_password(token: &str) -> crate::web::messages::MessageWithContinuation {
        put_credentials(change_password_request(token))
            .await
            .expect("password changes")
            .0
    }

    #[tokio::test]
    async fn an_app_started_reset_continues_there_after_the_interaction_expires() {
        with_test_database(async {
            app_client("orders", true, Some("https://orders.example/login")).await;
            let email = "ada@example.com";
            user(email, "ada").await;
            let query = crate::iam::oidc::request::AuthorizationRequest {
                client_id: Some("orders".to_string()),
                ..Default::default()
            };
            let interaction = crate::iam::oidc::interactions::park(query)
                .await
                .expect("parked request");
            let continuation = crate::iam::oidc::continuation::from_interaction(Some(&interaction))
                .await
                .expect("resolve continuation");
            // The parked request is gone by the time the emailed link is used.
            crate::iam::oidc::interactions::take(&interaction)
                .await
                .expect("take interaction")
                .expect("parked request");
            let token = pwd::reset::issue_change_password_request(email, continuation)
                .await
                .expect("pending reset");

            let response = change_password(&token).await;

            assert_eq!(
                response.message.code,
                crate::web::messages::MessageCode::PasswordChanged
            );
            assert_eq!(response.client_name.as_deref(), Some("Orders"));
            let url = url::Url::parse(response.continue_url.as_deref().expect("continue url"))
                .expect("absolute endpoint");
            let params = url
                .query_pairs()
                .collect::<std::collections::HashMap<_, _>>();
            assert_eq!(
                params.get("login_hint").map(|value| value.as_ref()),
                Some(email)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_verification_does_not_consume_the_token() {
        with_test_database(async {
            let email = "grace@example.com";
            user(email, "grace").await;
            let token = pwd::reset::issue_change_password_request(email, None)
                .await
                .expect("pending reset");

            let status = super::get_credentials(verify_request(&token))
                .await
                .expect("the token verifies");
            assert_eq!(status, http::StatusCode::NO_CONTENT);
            assert!(
                pwd::reset::validate_change_password_token(&token)
                    .await
                    .unwrap()
                    .is_some(),
                "verification leaves the request pending"
            );

            let response = change_password(&token).await;
            assert_eq!(
                response.message.code,
                crate::web::messages::MessageCode::PasswordChanged
            );
            let used = super::get_credentials(verify_request(&token))
                .await
                .unwrap_err();
            assert_eq!(used.code, ErrorCode::PasswordResetRequestInvalid);
        })
        .await;
    }

    #[tokio::test]
    async fn a_reset_without_an_app_ends_on_the_login_page() {
        with_test_database(async {
            let email = "grace@example.com";
            user(email, "grace").await;
            let token = pwd::reset::issue_change_password_request(email, None)
                .await
                .expect("pending reset");

            let response = change_password(&token).await;

            assert_eq!(response.continue_url, None);
            assert_eq!(response.client_name, None);
        })
        .await;
    }

    #[tokio::test]
    async fn a_client_disabled_before_the_reset_completes_has_no_continuation() {
        with_test_database(async {
            app_client("orders", true, Some("https://orders.example/login")).await;
            let email = "edsger@example.com";
            user(email, "edsger").await;
            let token = pwd::reset::issue_change_password_request(
                email,
                Some(LoginContinuation::new("orders", None)),
            )
            .await
            .expect("pending reset");
            crate::data::db::set_oauth_client_enabled("orders", false, admin_context())
                .await
                .expect("disable client");

            let response = change_password(&token).await;

            assert_eq!(response.continue_url, None);
        })
        .await;
    }

    #[tokio::test]
    async fn a_store_error_on_the_second_deletion_still_revokes_the_sessions() {
        const CHILD: &str = "STARGATE_TEST_RESET_SECOND_DELETION";
        if std::env::var_os(CHILD).is_none() {
            let output = tokio::task::spawn_blocking(|| {
                crate::conf::child_test::run(
                    "api::account::credentials::reset::tests::a_store_error_on_the_second_deletion_still_revokes_the_sessions",
                    |command| {
                        command.env(CHILD, "1");
                    },
                )
            })
            .await
            .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        with_test_database(async {
            let email = "linus@example.com";
            let user_id = user(email, "linus").await;
            let user = crate::data::db::get_user_by_id(&user_id)
                .await
                .expect("read user")
                .expect("user exists");
            let issued = issuance::start_user_session(
                user.clone(),
                jiff::Timestamp::now().as_second() as usize,
                None,
                vec!["pwd".to_string()],
                &LoginGeneration::read(&user.id).await.unwrap(),
            )
            .await
            .expect("session");
            let sid = jwt_config()
                .validate_session_access_token(&issued.access_token)
                .unwrap()
                .sid
                .unwrap();
            let reset_token = pwd::reset::issue_change_password_request(email, None)
                .await
                .expect("pending reset");
            let reset_key = store::keys::account::password_reset_lookup(email);

            // The latch starts after the reset consumed the request, so only
            // the second deletion can fail.
            let pause = Pause::new(Stage::ResetRequestConsumed);
            let reset = pause.scope(put_credentials(change_password_request(&reset_token)));
            let fail_the_second_deletion = async {
                pause.wait().await;
                faults::fail_keys_ending_with([reset_key.clone()]);
                pause.resume();
            };
            let (reset, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                tokio::join!(reset, fail_the_second_deletion)
            })
            .await
            .expect("the reset reached its concurrency barrier");

            let error = reset.expect_err("the reset reports the failed deletion");
            assert_eq!(
                super::test_support::notification_count(),
                1,
                "the owner is notified after the password changed"
            );
            let failed_keys = faults::failed_keys();
            let failures = faults::failures();
            faults::clear();
            assert_eq!(error.code, ErrorCode::AuthStateUnavailable);
            assert_eq!(failed_keys, vec![reset_key]);
            assert_eq!(failures, 1);

            let credential = crate::data::db::get_credential(&user_id, CredentialType::Password)
                .await
                .expect("read credential")
                .expect("credential exists");
            assert!(
                pwd::hash::check_password(PASSWORD.to_string(), credential.value)
                    .await
                    .expect("password check")
                    .valid,
                "the password was committed before the failed deletion"
            );
            assert!(
                registry::load_active_session(&sid)
                    .await
                    .expect("load session")
                    .is_none(),
                "the failed deletion must not skip the revocation"
            );
        })
        .await;
    }
}
