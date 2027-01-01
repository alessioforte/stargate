//! `attrs.skip_consent` removes only the consent page: it neither grants the
//! first-party trust that opens `/admin` or `/account/profile`, nor keeps
//! renewals working after the option is removed without a stored consent.

use super::*;
use ::db::DbStore;

const SKIP_CLIENT_ID: &str = "skip-consent-tests";
const SKIP_REDIRECT_URI: &str = "https://skip-consent.example.test/callback";
const CODE_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

async fn skip_consent_client() {
    db::create_oauth_client(
        OAuthClient::new(
            SKIP_CLIENT_ID.into(),
            None,
            "Skip consent test".into(),
            None,
            "none".into(),
            vec!["authorization_code".into(), "refresh_token".into()],
            vec!["code".into()],
            vec![SKIP_REDIRECT_URI.into()],
            vec!["openid".into(), "offline_access".into()],
            Vec::new(),
            json!({"skip_consent": true}),
        ),
        context(),
    )
    .await
    .unwrap();
}

fn authorize_path(state: &str, prompt: Option<&str>) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("response_type", "code")
        .append_pair("client_id", SKIP_CLIENT_ID)
        .append_pair("redirect_uri", SKIP_REDIRECT_URI)
        .append_pair("scope", "openid offline_access")
        .append_pair("state", state)
        .append_pair("code_challenge", &oidc::pkce::s256_challenge(CODE_VERIFIER))
        .append_pair("code_challenge_method", "S256");
    if let Some(prompt) = prompt {
        query.append_pair("prompt", prompt);
    }
    format!("/oauth/authorize?{}", query.finish())
}

fn navigation(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, format!("jwt={cookie}"))
        .body(Body::empty())
        .unwrap()
}

fn redirect_location(response: axum::response::Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_string()
}

fn query_param(location: &str, name: &str) -> String {
    let url = url::Url::parse(location).unwrap();
    url.query_pairs()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("missing {name} in {location}"))
        .1
        .into_owned()
}

fn token_request(fields: &[(&str, &str)]) -> Request<Body> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", SKIP_CLIENT_ID)
        .extend_pairs(fields.iter().copied())
        .finish();
    Request::post("/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

async fn authorize(
    router: &Router,
    cookie: &str,
    state: &str,
    prompt: Option<&str>,
) -> axum::response::Response {
    router
        .clone()
        .oneshot(navigation(&authorize_path(state, prompt), cookie))
        .await
        .unwrap()
}

async fn exchange_code(router: &Router, code: &str) -> Value {
    send(
        router,
        token_request(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", SKIP_REDIRECT_URI),
            ("code_verifier", CODE_VERIFIER),
        ]),
        StatusCode::OK,
    )
    .await
}

pub(super) async fn run(router: &Router) {
    skip_consent_client().await;

    let user = create_user().await;
    let (sid, native, _, _) = start_session(&user, None).await;

    let response = authorize(router, &native, "skip-state", None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = redirect_location(response);
    assert_eq!(location.split('?').next(), Some(SKIP_REDIRECT_URI));
    assert_eq!(query_param(&location, "state"), "skip-state");
    let code = query_param(&location, "code");

    let tokens = exchange_code(router, &code).await;
    let refresh_token = tokens["refresh_token"].as_str().unwrap().to_string();
    let refreshed = send(
        router,
        token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh_token),
        ]),
        StatusCode::OK,
    )
    .await;
    let refreshed_token = refreshed["refresh_token"].as_str().unwrap().to_string();

    let response = authorize(router, &native, "skip-none", Some("none")).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = redirect_location(response);
    assert_eq!(location.split('?').next(), Some(SKIP_REDIRECT_URI));
    assert_eq!(query_param(&location, "state"), "skip-none");
    assert!(!query_param(&location, "code").is_empty());
    assert!(
        db::get_active_oauth_consent(&user.id, SKIP_CLIENT_ID)
            .await
            .unwrap()
            .is_none()
    );

    // A super-admin's token from this client gains no admin or profile trust.
    let name = ulid::Ulid::generate().to_string();
    let super_admin = db::service()
        .create_super_admin_user(
            Profile::new(format!("{name}@example.test"), name),
            CredentialType::Password,
            "fixture-password-hash",
            TrustedAuditContext::system_control_plane(),
        )
        .await
        .unwrap();
    let (admin_sid, admin_native, _, _) = start_session(&super_admin, None).await;
    let response = authorize(router, &admin_native, "admin-state", None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = redirect_location(response);
    assert_eq!(location.split('?').next(), Some(SKIP_REDIRECT_URI));
    let admin_code = query_param(&location, "code");
    let admin_tokens = exchange_code(router, &admin_code).await;
    let admin_token = admin_tokens["access_token"].as_str().unwrap().to_string();

    let body = send(
        router,
        Request::get("/admin/me")
            .header(header::AUTHORIZATION, bearer(&admin_token))
            .body(Body::empty())
            .unwrap(),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(body["code"], "auth.insufficient_permissions");
    let body = send(
        router,
        Request::get("/account/profile")
            .header(header::AUTHORIZATION, bearer(&admin_token))
            .body(Body::empty())
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(body["code"], "auth.token_invalid");
    let body = send(
        router,
        Request::put("/account/profile")
            .header(header::AUTHORIZATION, bearer(&admin_token))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"locale":"it"}"#))
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(body["code"], "auth.token_invalid");

    // Removing the option restores consent and rejects renewal without a
    // stored consent.
    let mut client = db::get_oauth_client_by_client_id(SKIP_CLIENT_ID)
        .await
        .unwrap()
        .unwrap();
    client.attrs = json!({});
    db::update_oauth_client(client, context()).await.unwrap();
    crate::iam::oidc::client_cache::invalidate(SKIP_CLIENT_ID);

    let failed = send(
        router,
        token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refreshed_token),
        ]),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(failed["error"], "invalid_grant");

    let response = authorize(router, &native, "consent-state", None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = redirect_location(response);
    assert!(
        location.contains("/consent?interaction="),
        "expected the consent page, got {location}"
    );

    let response = authorize(router, &native, "none-state", Some("none")).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = redirect_location(response);
    assert_eq!(location.split('?').next(), Some(SKIP_REDIRECT_URI));
    assert_eq!(query_param(&location, "state"), "none-state");
    assert_eq!(query_param(&location, "error"), "consent_required");

    registry::revoke_session(&sid).await.unwrap();
    registry::revoke_session(&admin_sid).await.unwrap();
}
