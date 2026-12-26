//! Exercise the sign-in routes together with local providers and an SMTP inbox.
use super::*;
use crate::iam::{
    oidc::{interactions, request::AuthorizationRequest},
    otp, pwd,
};
use ::db::DbStore;
use axum::{
    Json,
    response::Response,
    routing::{get, post},
};
use oidc::authentication::{ACR_MULTI_FACTOR, AssuranceLevel};
use std::time::Duration;
use store::AtomicStore;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::{Mutex, mpsc},
};

const EMAIL: &str = "alex@example.test";
const PASSWORD: &str = "Example-Passw0rd!";
const RETURN_TO: &str = "/oauth/authorize?interaction=example";
const CHILD: &str = "STARGATE_TEST_LOGIN_MFA";

/// Each child gets fresh process-wide settings, an empty database and its own
/// working directory. The parent serves both providers and the inbox.
#[tokio::test]
async fn every_sign_in_observes_the_login_mfa_policy() {
    if let Ok(case) = std::env::var(CHILD) {
        db::with_test_database(run(&case)).await;
        return;
    }

    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", provider.local_addr().unwrap());
    let smtp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = smtp.local_addr().unwrap().port();
    let (sender, inbox) = mpsc::channel(16);
    tokio::spawn(receive_mail(smtp, sender));
    let inbox = Arc::new(Mutex::new(inbox));
    let app = Router::new()
        .route(
            "/token",
            post(|| async { Json(json!({"access_token": "fixture"})) }),
        )
        .route(
            "/github",
            get(|| async { Json(json!({"id": 7, "login": "alex"})) }),
        )
        .route(
            "/emails",
            get(|| async { Json(json!([{"email": EMAIL, "primary": true, "verified": true}])) }),
        )
        .route(
            "/google",
            get(|| async { Json(json!({"id": "7", "email": EMAIL, "verified_email": true})) }),
        )
        .route(
            "/mail",
            get(move || async move { inbox.lock().await.recv().await.unwrap() }),
        );
    tokio::spawn(async move { axum::serve(provider, app).await.unwrap() });

    for case in ["required", "opt-in", "super-admin", "single-factor"] {
        let base = base.clone();
        let mode = if case == "required" {
            "required"
        } else {
            "optional"
        };
        let output = tokio::task::spawn_blocking(move || {
            crate::conf::child_test::run(
                "api::session_tests::login_mfa::every_sign_in_observes_the_login_mfa_policy",
                |command| {
                    command
                        .env(CHILD, case)
                        .env("MFA_MODE", mode)
                        .env(
                            "MFA_REQUIRED_FOR_SUPER_ADMIN",
                            (case == "super-admin").to_string(),
                        )
                        .env("PASSWORDLESS_LOGIN_ENABLED", (case == "opt-in").to_string())
                        .env("PASSWORD_POLICY_MAX_AGE_DAYS", "1")
                        .env("EMAIL_OTP_PEPPER", "synthetic-login-pepper")
                        .env("SMTP_HOST", "127.0.0.1")
                        .env("SMTP_PORT", port.to_string())
                        .env("SMTP_TLS", "none")
                        .env("STARGATE_TEST_INBOX", format!("{base}/mail"))
                        .env("GITHUB_OAUTH_EMAILS_URL", format!("{base}/emails"));
                    for name in ["GITHUB", "GOOGLE"] {
                        command
                            .env(format!("{name}_OAUTH_CLIENT_ID"), "fixture")
                            .env(format!("{name}_OAUTH_CLIENT_SECRET"), "fixture")
                            .env(format!("{name}_OAUTH_TOKEN_URL"), format!("{base}/token"))
                            .env(
                                format!("{name}_OAUTH_USER_URL"),
                                format!("{base}/{}", name.to_lowercase()),
                            );
                    }
                },
            )
        })
        .await
        .unwrap();
        assert!(
            output.status.success(),
            "{case}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

async fn receive_mail(listener: TcpListener, sender: mpsc::Sender<String>) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = socket.split();
        let mut lines = BufReader::new(reader).lines();
        writer.write_all(b"220 localhost\r\n").await.unwrap();
        while let Some(line) = lines.next_line().await.unwrap() {
            if line == "QUIT" {
                writer.write_all(b"221 bye\r\n").await.unwrap();
                break;
            }
            if line == "DATA" {
                writer.write_all(b"354 send message\r\n").await.unwrap();
                while let Some(line) = lines.next_line().await.unwrap() {
                    if line == "." {
                        break;
                    }
                    if let Some(code) = line.strip_prefix("Code: ") {
                        sender.send(code.to_owned()).await.unwrap();
                    }
                }
            }
            writer.write_all(b"250 OK\r\n").await.unwrap();
        }
    }
}

async fn email_code() -> String {
    let inbox = std::env::var("STARGATE_TEST_INBOX").unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        reqwest::get(inbox).await.unwrap().text().await.unwrap()
    })
    .await
    .expect("a code was delivered")
}

async fn run(case: &str) {
    std::fs::create_dir_all(".stargate/transactional").unwrap();
    std::fs::write(
        ".stargate/transactional/email-otp.en.html",
        "Code: {{code}}",
    )
    .unwrap();
    std::fs::write(
        ".stargate/transactional/subjects.json",
        r#"{"en":{"email-otp":"Login"}}"#,
    )
    .unwrap();

    let user = create_account(case).await;
    let router = crate::api::social::router()
        .merge(crate::api::account::router())
        .merge(crate::api::oidc::router());

    if case == "single-factor" {
        single_factor(&router, &user).await;
        return;
    }
    if case == "opt-in" {
        password_and_passwordless(&router, &user).await;
    }
    social_login_requires_email(&router, &user).await;
    if case == "required" {
        revocation_ends_pending_login(&router, &user).await;
        challenge_errors(&router, &user).await;
    }
}

async fn create_account(case: &str) -> User {
    let profile = Profile::new(EMAIL.into(), "alex".into());
    let hash = pwd::hash::hash_password(PASSWORD.into()).await.unwrap();
    if case == "super-admin" {
        db::service()
            .create_super_admin_user(
                profile,
                CredentialType::Password,
                &hash,
                TrustedAuditContext::system_control_plane(),
            )
            .await
            .unwrap()
    } else {
        let profile = profile.attrs(json!({"mfa":{"enabled": case == "opt-in"}}));
        db::create_user(profile, CredentialType::Password, &hash, None, context())
            .await
            .unwrap()
    }
}

async fn social_login_requires_email(router: &Router, user: &User) {
    // A social login uses the provider even when the local password has expired.
    let old = ::db::Timestamp::now() - jiff::SignedDuration::from_hours(48);
    assert_eq!(
        db::service()
            .set_credential_updated_at(&user.id, old)
            .await
            .unwrap(),
        1
    );
    assert!(pwd::policy::password_expired(&user.id, old).await);
    for provider in ["github", "google"] {
        for browser in [false, true] {
            let response = callback(router, provider, browser).await;
            let challenge = if browser {
                let url = browser_redirect(response, "/auth/login/mfa");
                query(&url, "challenge_id")
            } else {
                json_challenge(response).await
            };
            assert_no_session(user).await;
            let code = email_code().await;
            let wrong = if code == "000000" { "111111" } else { "000000" };
            let failed = verify(router, &challenge, wrong).await;
            assert_eq!(failed.status(), StatusCode::UNAUTHORIZED);
            assert!(!failed.headers().contains_key(header::SET_COOKIE));
            assert_eq!(body(failed).await["code"], "otp.code_invalid");
            assert_no_session(user).await;
            let response = verify(router, &challenge, &code).await;
            let session = json_session(response).await;
            assert_eq!(session.user_id, user.id);
            assert_eq!(session.amr, ["fed", "otp", "mfa"]);
            assert_eq!(AssuranceLevel::of(&session.amr).acr(), ACR_MULTI_FACTOR);
            assert_eq!(
                use_store()
                    .hlen(&store::keys::account::login_known(&user.id))
                    .await
                    .unwrap(),
                0
            );
            registry::revoke_all_sessions(&user.id).await.unwrap();
        }
    }
}

async fn revocation_ends_pending_login(router: &Router, user: &User) {
    let challenge = json_challenge(callback(router, "github", false).await).await;
    registry::revoke_all_sessions(&user.id).await.unwrap();
    let response = verify(router, &challenge, &email_code().await).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body(response).await["code"], "auth.invalid_credentials");
    assert_no_session(user).await;
}

async fn challenge_errors(router: &Router, user: &User) {
    std::fs::remove_file(".stargate/transactional/email-otp.en.html").unwrap();
    let failed = browser_redirect(callback(router, "google", true).await, "/auth/login");
    assert_eq!(query(&failed, "error"), "server_error");

    // Spend the rest of the same user's budget on step-up requests.
    let key = store::keys::otp::request_user(&user.id);
    let used = use_store().get_i64(&key).await.unwrap().unwrap();
    for _ in used..i64::from(otp::MAX_OTP_MFA_USER_REQUESTS) {
        otp::rate::check_and_record_step_up_request(&user.id)
            .await
            .unwrap();
    }
    let limited = browser_redirect(callback(router, "github", true).await, "/auth/login");
    assert_eq!(query(&limited, "error"), "too_many_attempts");
    let response = callback(router, "google", false).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()[header::RETRY_AFTER], "300");
    assert_no_session(user).await;
}

async fn request(router: &Router, mut request: Request<Body>) -> Response {
    request.extensions_mut().insert(crate::srv::test_connection(
        "127.0.0.1:1234".parse().unwrap(),
    ));
    crate::srv::client_ip::prepare(&mut request);
    router.clone().oneshot(request).await.unwrap()
}

async fn json_call(router: &Router, method: &str, path: &str, data: Value) -> Response {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(data.to_string()))
        .unwrap();
    request(router, req).await
}

async fn body(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn assert_no_session(user: &User) {
    assert_eq!(
        use_store()
            .hlen(&store::keys::session::index(&user.id))
            .await
            .unwrap(),
        0
    );
}

async fn json_challenge(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    let data = body(response).await;
    assert_eq!(data["mfaRequired"], true);
    assert_eq!(data["method"], "email");
    assert_eq!(data["ttlSeconds"], 300);
    assert_eq!(data["maxAttempts"], 5);
    assert!(data["expiresAtUnix"].is_number());
    assert!(data.get("accessToken").is_none() && data.get("refreshToken").is_none());
    data["challengeId"].as_str().unwrap().to_string()
}

async fn password_and_passwordless(router: &Router, user: &User) {
    let login = json_call(
        router,
        "POST",
        "/account/login",
        json!({"username": EMAIL, "password": PASSWORD}),
    )
    .await;
    json_challenge(login).await;
    email_code().await;
    assert_no_session(user).await;

    let id = interactions::park(AuthorizationRequest::default())
        .await
        .unwrap();
    let mut form = oauth_request(
        "/oauth/login",
        &[("username", EMAIL), ("password", PASSWORD)],
    );
    form.headers_mut().insert(
        header::COOKIE,
        format!("oauth_interaction={id}").parse().unwrap(),
    );
    let response = request(router, form).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        response.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .contains("error=javascript_required")
    );
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    assert_no_session(user).await;

    let path = "/account/login/otp/email";
    let challenge = body(json_call(router, "POST", path, json!({"email": EMAIL})).await).await;
    let code = email_code().await;
    let response = json_call(
        router,
        "PUT",
        path,
        json!({"challengeId": challenge["challengeId"], "code": code}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(body(response).await["code"], "passwordless.mfa_required");
    assert_no_session(user).await;
}

async fn callback(router: &Router, provider: &str, browser: bool) -> Response {
    let state = if browser {
        let path = format!(
            "/oauth/{provider}/start?return_to={}",
            url::form_urlencoded::byte_serialize(RETURN_TO.as_bytes()).collect::<String>()
        );
        let start = request(router, Request::get(path).body(Body::empty()).unwrap()).await;
        query(&location(&start), "state")
    } else {
        let state = request(
            router,
            Request::post("/oauth/state").body(Body::empty()).unwrap(),
        )
        .await;
        body(state).await["state"].as_str().unwrap().to_string()
    };
    let mut req = Request::get(format!("/oauth/{provider}?state={state}&code=fixture"));
    if browser {
        req = req.header(header::COOKIE, format!("social_state={state}"));
    }
    request(router, req.body(Body::empty()).unwrap()).await
}

fn location(response: &Response) -> url::Url {
    url::Url::parse("http://localhost/")
        .unwrap()
        .join(response.headers()[header::LOCATION].to_str().unwrap())
        .unwrap()
}

fn query(url: &url::Url, key: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .unwrap()
        .1
        .into_owned()
}

fn browser_redirect(response: Response, path: &str) -> url::Url {
    assert_eq!(response.status(), StatusCode::FOUND);
    let cookie = only_cookie(&response);
    assert!(cookie.starts_with("social_state=;") && cookie.contains("Max-Age=0"));
    let url = location(&response);
    assert_eq!(url.path(), path);
    assert_eq!(query(&url, "return_to"), RETURN_TO);
    assert_eq!(url.query_pairs().count(), 2);
    url
}

async fn verify(router: &Router, id: &str, code: &str) -> Response {
    json_call(
        router,
        "PUT",
        &format!("/account/login/mfa/challenges/{id}"),
        json!({"code": code}),
    )
    .await
}

fn only_cookie(response: &Response) -> &str {
    let mut cookies = response.headers().get_all(header::SET_COOKIE).iter();
    let cookie = cookies.next().unwrap();
    assert!(cookies.next().is_none());
    cookie.to_str().unwrap()
}

async fn json_session(response: Response) -> registry::SessionRecord {
    assert_eq!(response.status(), StatusCode::OK);
    assert!(only_cookie(&response).starts_with("jwt="));
    let data = body(response).await;
    assert!(data.get("resetToken").is_none());
    assert!(data["refreshToken"].is_string());
    let sid = jwt_config()
        .validate_session_access_token(data["accessToken"].as_str().unwrap())
        .unwrap()
        .sid
        .unwrap();
    registry::load_active_session(&sid)
        .await
        .unwrap()
        .unwrap()
        .0
}

async fn single_factor(router: &Router, user: &User) {
    for provider in ["github", "google"] {
        let session = json_session(callback(router, provider, false).await).await;
        assert_eq!(session.user_id, user.id);
        assert_eq!(session.amr, ["fed"]);
        let response = callback(router, provider, true).await;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(location(&response).path(), "/auth/select-organization");
        assert_eq!(query(&location(&response), "return_to"), RETURN_TO);
        assert!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|cookie| cookie.to_str().unwrap().starts_with("jwt="))
        );
    }
}
