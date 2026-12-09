use super::*;
use crate::iam::oidc::codes::{self, AuthorizationCodeRecord};

const CLIENT_ID: &str = "code-replay-tests";
const CLIENT_SECRET: &str = "code-replay-client-secret";

fn oauth_request(path: &str, fields: &[(&str, &str)]) -> Request<Body> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", CLIENT_ID)
        .append_pair("client_secret", CLIENT_SECRET)
        .extend_pairs(fields.iter().copied())
        .finish();
    Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

async fn oauth_form(router: &Router, path: &str, fields: &[(&str, &str)]) -> Value {
    send(router, oauth_request(path, fields), StatusCode::OK).await
}

async fn replay_revokes_issued_tokens() {
    let redirect_uri = "https://app.example.test/callback";
    db::create_oauth_client(
        OAuthClient::new(
            CLIENT_ID.into(),
            Some(pw::hash_api_key(CLIENT_SECRET)),
            "Code replay test".into(),
            None,
            "client_secret_post".into(),
            vec!["authorization_code".into(), "refresh_token".into()],
            vec!["code".into()],
            vec![redirect_uri.into()],
            vec!["openid".into(), "offline_access".into()],
            vec![AUDIENCE.into()],
            json!({"first_party": true}),
        ),
        context(),
    )
    .await
    .unwrap();
    let user = create_user().await;
    let generation = super::login_generation(&user).await;
    let native = issuance::start_user_session(
        user.clone(),
        jiff::Timestamp::now().as_second() as usize,
        None,
        vec!["pwd".into()],
        &generation,
    )
    .await
    .unwrap();
    let sid = jwt_config()
        .validate_session_access_token(&native.access_token)
        .unwrap()
        .sid
        .unwrap();
    let code = oidc::codes::authorization_code();
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    codes::store(
        &pw::hash_api_key(&code),
        AuthorizationCodeRecord {
            client_id: CLIENT_ID.into(),
            user_id: user.id.clone(),
            redirect_uri: redirect_uri.into(),
            scope: "openid offline_access".into(),
            audience: Some(AUDIENCE.into()),
            nonce: None,
            code_challenge: oidc::pkce::s256_challenge(verifier),
            code_challenge_method: "S256".into(),
            auth_time: jiff::Timestamp::now(),
            sid: Some(sid.clone()),
            authentication: oidc::authentication::Authentication {
                amr: vec!["pwd".into()],
                acr: oidc::authentication::ACR_SINGLE_FACTOR.into(),
            },
        },
        60,
    )
    .await
    .unwrap();
    let router = super::super::router();
    let exchange = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    let issued = oauth_form(&router, "/oauth/token", &exchange).await;
    let access = issued["access_token"].as_str().unwrap();
    userinfo(&router, access, StatusCode::OK).await;
    assert_eq!(
        oauth_form(&router, "/oauth/introspect", &[("token", access)]).await["active"],
        true
    );
    assert!(verify_bearer(Some(access.into())).await.unwrap().is_some());

    // RFC 6749 §4.1.2: replay revokes the tokens issued for this code.
    let replay = send(
        &router,
        oauth_request("/oauth/token", &exchange),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(replay["error"], "invalid_grant");
    userinfo(&router, access, StatusCode::UNAUTHORIZED).await;
    assert_eq!(
        oauth_form(&router, "/oauth/introspect", &[("token", access)]).await,
        json!({"active": false})
    );
    assert!(verify_bearer(Some(access.into())).await.unwrap().is_none());
    let refresh = send(
        &router,
        oauth_request(
            "/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", issued["refresh_token"].as_str().unwrap()),
            ],
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(refresh["error"], "invalid_grant");
    assert!(registry::load_active_session(&sid).await.unwrap().is_some());
}

#[tokio::test]
#[cfg_attr(
    feature = "redis",
    ignore = "requires the disposable PostgreSQL/Redis fixture"
)]
async fn authorization_code_replay_revokes_session_access_token() {
    crate::srv::tls::install_crypto_provider();
    #[cfg(feature = "memory")]
    db::with_test_database(replay_revokes_issued_tokens()).await;
    #[cfg(feature = "redis")]
    {
        crate::data::store::init().await.unwrap();
        db::init().await.unwrap();
        replay_revokes_issued_tokens().await;
    }
}
