use super::*;
use crate::api::account::login::{post_login, verify_login_password};
use crate::iam::auth::login_guard::{self, Admission, LoginThrottle};

fn login_request_with_cookie(ip: &str, body: Value, cookie: &str) -> Request<Body> {
    let mut request = login_request(ip, "/account/login", body);
    request.headers_mut().insert(
        http::header::COOKIE,
        format!("stargate_device={cookie}").parse().unwrap(),
    );
    request
}

fn credentials(user: &User) -> Value {
    json!({ "username": user.email, "password": PASSWORD })
}

fn oauth_form(ip: &str, body: &str, cookie: &str) -> Request<Body> {
    let mut request = login_request(ip, "/oauth/login", Value::Null);
    *request.method_mut() = http::method::Method::POST;
    *request.body_mut() = Body::from(body.to_string());
    request.headers_mut().insert(
        CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    request
        .headers_mut()
        .insert(http::header::COOKIE, cookie.parse().unwrap());
    request
}

/// The no-JavaScript form reads the same cookie as the JSON login: with a
/// valid entry it resumes the parked request during an account pause, without
/// it the browser goes back to the login page.
async fn oauth_form_uses_the_device_cookie() {
    use crate::iam::oidc::{interactions, request::AuthorizationRequest};

    let hash = pwd::hash::hash_password(PASSWORD.into()).await.unwrap();
    let user = create_user_with_password_hash(&hash).await;
    let response = post_login(login_request(
        "2001:db8:e4::1",
        "/account/login",
        credentials(&user),
    ))
    .await
    .unwrap();
    let cookie = device_cookie(&response).unwrap();
    login_guard::seed_account_backoff(&user.id).await;
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("username", &user.email)
        .append_pair("password", PASSWORD)
        .finish();

    let interaction = interactions::park(AuthorizationRequest::default())
        .await
        .unwrap();
    let response = crate::api::oidc::login::post_login(oauth_form(
        "2001:db8:e5::1",
        &body,
        &format!("oauth_interaction={interaction}; stargate_device={cookie}"),
    ))
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        response.headers()[http::header::LOCATION]
            .to_str()
            .unwrap()
            .ends_with(&interaction)
    );

    // Without the cookie the paused account sends the browser back to the
    // login page with the rate-limit code.
    let interaction = interactions::park(AuthorizationRequest::default())
        .await
        .unwrap();
    let response = crate::api::oidc::login::post_login(oauth_form(
        "2001:db8:e6::1",
        &body,
        &format!("oauth_interaction={interaction}"),
    ))
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()[http::header::LOCATION]
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.contains("error=too_many_attempts"), "{location}");
}

async fn office_with_a_known_browser() {
    let hash = pwd::hash::hash_password(PASSWORD.into()).await.unwrap();
    let user = create_user_with_password_hash(&hash).await;
    let office = "2001:db8:e1::1";
    let network = client_network(office);

    let response = post_login(login_request(office, "/account/login", credentials(&user)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = device_cookie(&response).expect("a completed login returns a device cookie");

    // Attempts without the cookie spend the office's whole allowance; each
    // reservation is what a failed attempt leaves charged.
    for index in 0..20 {
        let throttle = LoginThrottle::for_identifier(&network, &format!("office-spray-{index}"));
        assert!(matches!(
            throttle.reserve().await.unwrap(),
            Admission::Allowed(_)
        ));
    }

    // The colleague's own browser still signs in and renews its cookie.
    login_guard::seed_account_backoff(&user.id).await;
    let response = post_login(login_request_with_cookie(
        office,
        credentials(&user),
        &cookie,
    ))
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(device_cookie(&response).is_some());

    // The same request without the cookie is refused by the network budget.
    assert_eq!(
        post_login(login_request(office, "/account/login", credentials(&user)))
            .await
            .unwrap_err()
            .code,
        ErrorCode::AuthLoginRateLimited
    );
}

async fn password_reset_retires_device_cookies() {
    let hash = pwd::hash::hash_password(PASSWORD.into()).await.unwrap();
    let user = create_user_with_password_hash(&hash).await;
    let ip = "2001:db8:e2::1";
    let network = client_network(ip);

    let response = post_login(login_request(ip, "/account/login", credentials(&user)))
        .await
        .unwrap();
    let cookie = device_cookie(&response).unwrap();

    // The browser's own allowance carries it past the account pause.
    login_guard::seed_account_backoff(&user.id).await;
    assert!(
        verify_login_password(&network, Some(&cookie), &user.email, PASSWORD)
            .await
            .is_ok()
    );

    let sid = pwd::reset::issue_change_password_request(&user.email, None)
        .await
        .unwrap();
    let token = jwt_config()
        .generate_password_reset_token(
            jwt::Claims::default()
                .sub_id(user.id.clone())
                .email(user.email.clone())
                .sid(sid),
        )
        .unwrap();
    let _ = put_credentials(request(
        "/account/credentials",
        json!({"token": token, "password": PASSWORD}),
    ))
    .await
    .unwrap();

    // The reset advanced the login generation: the cookie no longer names a
    // usable device.
    login_guard::seed_account_backoff(&user.id).await;
    assert_eq!(
        verify_login_password(&network, Some(&cookie), &user.email, PASSWORD)
            .await
            .unwrap_err()
            .code,
        ErrorCode::AuthLoginRateLimited
    );
}

async fn a_cookie_names_one_account() {
    let hash = pwd::hash::hash_password(PASSWORD.into()).await.unwrap();
    let user = create_user_with_password_hash(&hash).await;
    let other = create_user_with_password_hash(&hash).await;
    let ip = "2001:db8:e3::1";
    let network = client_network(ip);

    let response = post_login(login_request(ip, "/account/login", credentials(&user)))
        .await
        .unwrap();
    let cookie = device_cookie(&response).unwrap();

    login_guard::seed_account_backoff(&other.id).await;
    assert_eq!(
        verify_login_password(&network, Some(&cookie), &other.email, PASSWORD)
            .await
            .unwrap_err()
            .code,
        ErrorCode::AuthLoginRateLimited
    );

    login_guard::seed_account_backoff(&user.id).await;
    assert!(
        verify_login_password(&network, Some(&cookie), &user.email, PASSWORD)
            .await
            .is_ok()
    );
}

async fn device_cookie_suite() {
    office_with_a_known_browser().await;
    oauth_form_uses_the_device_cookie().await;
    password_reset_retires_device_cookies().await;
    a_cookie_names_one_account().await;
}

#[tokio::test]
#[cfg_attr(
    feature = "redis",
    ignore = "requires the disposable PostgreSQL/Redis fixture"
)]
async fn device_cookies_keep_colleagues_apart() {
    #[cfg(feature = "memory")]
    crate::data::db::with_test_database(device_cookie_suite()).await;
    #[cfg(feature = "redis")]
    {
        crate::data::store::init().await.unwrap();
        crate::data::db::init().await.unwrap();
        device_cookie_suite().await;
    }
}
