use super::*;
use crate::api::account::login::{post_login, verify_login_password};
use crate::iam::auth::login_generation::LoginGeneration;
use crate::iam::sess::test_support::{Pause, Stage};

const OLD_PASSWORD: &str = "Previous-Passw0rd!17";

async fn change_password_request_token(user: &User) -> String {
    let sid = pwd::reset::issue_change_password_request(&user.email, None)
        .await
        .unwrap();
    jwt_config()
        .generate_password_reset_token(
            jwt::Claims::default()
                .sub_id(user.id.clone())
                .email(user.email.clone())
                .sid(sid),
        )
        .unwrap()
}

async fn reset_password(user: &User) {
    let token = change_password_request_token(user).await;
    let _ = put_credentials(request(
        "/account/credentials",
        json!({"token": token, "password": PASSWORD}),
    ))
    .await
    .unwrap();
}

/// Put the password past the organization's one-day max age.
async fn expire_password(user: &User) {
    let organization = crate::data::db::create_organization(
        &ulid::Ulid::generate().to_string(),
        None,
        Some(&json!({"password_policy": {"max_age_days": 1}})),
        admin_context(),
    )
    .await
    .unwrap();
    crate::data::db::add_user_to_organization(
        &user.id,
        &organization.id,
        "member",
        OrganizationMembershipMutation::Create,
        admin_context(),
    )
    .await
    .unwrap();
    assert_eq!(
        crate::data::db::service()
            .set_credential_updated_at(
                &user.id,
                db::Timestamp::now() - jiff::SignedDuration::from_hours(2 * 24),
            )
            .await
            .unwrap(),
        1
    );
}

async fn assert_no_login(user: &User, ip: &str) {
    assert_eq!(
        crate::data::store::use_store()
            .hlen(&store::keys::session::index(&user.id))
            .await
            .unwrap(),
        0
    );
    assert_remembered(user, &client_network(ip), false).await;
}

async fn json_and_form_races(hash: &str) {
    for (number, stage) in [
        Stage::PasswordVerified,
        Stage::Registration,
        Stage::Indexed,
        Stage::LoginConfirmation,
    ]
    .into_iter()
    .enumerate()
    {
        for form in [false, true] {
            // Exercise a plain full revocation as well as a real password reset.
            for reset in [false, true] {
                let user = create_user_with_password_hash(hash).await;
                let ip = format!(
                    "2001:db8:{number}:{}::1",
                    u8::from(form) * 2 + u8::from(reset)
                );
                let pause = Pause::new(stage);
                let login = pause.scope(async {
                    if !form {
                        post_login(login_request(
                            &ip,
                            "/account/login",
                            json!({"username":user.email,"password":OLD_PASSWORD}),
                        ))
                        .await
                        .map_err(|error| error.code)
                    } else {
                        let interaction = crate::iam::oidc::interactions::park(
                            crate::iam::oidc::request::AuthorizationRequest::default(),
                        )
                        .await
                        .unwrap();
                        let body = url::form_urlencoded::Serializer::new(String::new())
                            .append_pair("username", &user.email)
                            .append_pair("password", OLD_PASSWORD)
                            .finish();
                        let mut req = login_request(&ip, "/oauth/login", Value::Null);
                        *req.body_mut() = Body::from(body);
                        req.headers_mut().insert(
                            CONTENT_TYPE,
                            "application/x-www-form-urlencoded".parse().unwrap(),
                        );
                        req.headers_mut().insert(
                            http::header::COOKIE,
                            format!("oauth_interaction={interaction}").parse().unwrap(),
                        );
                        Ok(crate::api::oidc::login::post_login(req).await)
                    }
                });
                let revoke = async {
                    pause.wait().await;
                    if reset {
                        reset_password(&user).await;
                    } else {
                        registry::revoke_all_sessions(&user.id).await.unwrap();
                    }
                    pause.resume();
                };
                let (result, ()) =
                    tokio::time::timeout(std::time::Duration::from_secs(30), async {
                        tokio::join!(login, revoke)
                    })
                    .await
                    .expect("password login reached its concurrency barrier");
                if form {
                    let response = result.unwrap();
                    assert_eq!(response.status(), StatusCode::SEE_OTHER);
                    assert!(
                        response.headers()[http::header::LOCATION]
                            .to_str()
                            .unwrap()
                            .contains("error=invalid_credentials")
                    );
                    assert!(!response.headers().contains_key(http::header::SET_COOKIE));
                } else {
                    assert_eq!(result.unwrap_err(), ErrorCode::AuthInvalidCredentials);
                }
                assert_no_login(&user, &ip).await;
                if reset {
                    let response = post_login(login_request(
                        &ip,
                        "/account/login",
                        json!({"username":user.email,"password":PASSWORD}),
                    ))
                    .await
                    .unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    assert_remembered(&user, &client_network(&ip), true).await;
                    registry::revoke_all_sessions(&user.id).await.unwrap();
                }
            }
        }
    }
}

/// Deliver an email code for a pending login MFA challenge.
async fn park_mfa_login(user: &User, ip: &str) -> (String, String) {
    use crate::iam::otp::{
        DEFAULT_MFA_PURPOSE, OtpMethod,
        types::{PendingMfaLogin, StoredOtpChallenge},
        util,
    };
    let (_, _, generation, _) =
        verify_login_password(&client_network(ip), None, &user.email, OLD_PASSWORD)
            .await
            .unwrap();
    let now = jiff::Timestamp::now().as_second() as u64;
    let issued = otp::issue_email_otp(
        &user.email,
        DEFAULT_MFA_PURPOSE,
        util::email_otp_pepper().unwrap().as_bytes(),
        now,
        util::email_otp_config(),
    )
    .unwrap();
    let id = issued.record.id_hex();
    let pending = PendingMfaLogin {
        login_generation: generation,
        user_id: user.id.clone(),
        method: OtpMethod::Email,
        challenge: StoredOtpChallenge {
            user_id: user.id.clone(),
            method: OtpMethod::Email,
            purpose: DEFAULT_MFA_PURPOSE.into(),
            record: issued.record,
            login_generation: None,
        },
        auth_time: now as usize,
        requested_org_id: None,
        created_at_unix: now,
        expires_at_unix: now + 300,
    };
    crate::data::store::use_store()
        .set(&util::pending_login_key(&id), &pending, Some(300))
        .await
        .unwrap();
    (id, issued.code)
}

async fn mfa_races(hash: &str) {
    // None completes an already delivered challenge after the reset. The other
    // cases reset while completion is registering or confirming its session.
    for (number, stage) in [
        None,
        Some(Stage::Registration),
        Some(Stage::Indexed),
        Some(Stage::LoginConfirmation),
    ]
    .into_iter()
    .enumerate()
    {
        let user = create_user_with_password_hash(hash).await;
        let ip = format!("2001:db8:20:{number}::1");
        let (id, code) = park_mfa_login(&user, &ip).await;
        let complete = crate::api::account::otp::put_login_mfa_challenge(
            axum::extract::Path(id),
            login_request(
                &ip,
                "/account/login/mfa/challenges/test",
                json!({"code": code}),
            ),
        );
        let result = if let Some(stage) = stage {
            let pause = Pause::new(stage);
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                tokio::join!(pause.scope(complete), async {
                    pause.wait().await;
                    reset_password(&user).await;
                    pause.resume();
                })
            })
            .await
            .expect("MFA completion reached its concurrency barrier");
            result
        } else {
            reset_password(&user).await;
            complete.await
        };
        assert_eq!(result.unwrap_err().code, ErrorCode::AuthInvalidCredentials);
        assert_no_login(&user, &ip).await;
    }
}

async fn expired_password_login_after_reset_issues_no_token(hash: &str) {
    let user = create_user_with_password_hash(hash).await;
    expire_password(&user).await;
    let ip = "2001:db8:30::1";
    let pause = Pause::new(Stage::PasswordExpiry);
    let login = pause.scope(post_login(login_request(
        ip,
        "/account/login",
        json!({"username": user.email, "password": OLD_PASSWORD}),
    )));
    // The reset lands after the login's generation check and before the
    // change-password token is issued.
    let reset = async {
        pause.wait().await;
        reset_password(&user).await;
        pause.resume();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(login, reset)
    })
    .await
    .expect("expired-password login reached its concurrency barrier");
    assert_eq!(result.unwrap_err().code, ErrorCode::AuthInvalidCredentials);
    assert_no_login(&user, ip).await;
    // The login must not recreate the request the reset consumed: no token
    // was handed out and no pending link survives.
    assert!(
        pwd::reset::get_change_password_request(&user.email)
            .await
            .unwrap()
            .is_none()
    );
}

async fn expired_password_mfa_completion_after_reset_issues_no_token(hash: &str) {
    let user = create_user_with_password_hash(hash).await;
    expire_password(&user).await;
    let ip = "2001:db8:31::1";
    let (id, code) = park_mfa_login(&user, ip).await;
    let pause = Pause::new(Stage::PasswordExpiry);
    let complete = pause.scope(crate::api::account::otp::put_login_mfa_challenge(
        axum::extract::Path(id),
        login_request(
            ip,
            "/account/login/mfa/challenges/test",
            json!({"code": code}),
        ),
    ));
    let reset = async {
        pause.wait().await;
        reset_password(&user).await;
        pause.resume();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(complete, reset)
    })
    .await
    .expect("MFA completion reached its concurrency barrier");
    assert_eq!(result.unwrap_err().code, ErrorCode::AuthInvalidCredentials);
    assert_no_login(&user, ip).await;
    assert!(
        pwd::reset::get_change_password_request(&user.email)
            .await
            .unwrap()
            .is_none()
    );
}

async fn expired_password_login_during_reset_issues_no_usable_token(hash: &str) {
    let user = create_user_with_password_hash(hash).await;
    expire_password(&user).await;
    let ip = "2001:db8:32::1";
    let token = change_password_request_token(&user).await;
    let pause = Pause::new(Stage::ResetRequestConsumed);
    // The reset consumes the pending request and then waits before committing
    // the new credential.
    let reset = pause.scope(put_credentials(request(
        "/account/credentials",
        json!({"token": token, "password": PASSWORD}),
    )));
    let login = async {
        pause.wait().await;
        let response = post_login(login_request(
            ip,
            "/account/login",
            json!({"username": user.email, "password": OLD_PASSWORD}),
        ))
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let token = body["resetToken"].as_str().unwrap().to_string();
        pause.resume();
        token
    };
    let (reset, token) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(reset, login)
    })
    .await
    .expect("password reset reached its concurrency barrier");
    let _ = reset.unwrap();
    // The reset deletes the request the login recreated after its own
    // consumption, so the token the login returned no longer changes anything.
    assert!(
        pwd::reset::get_change_password_request(&user.email)
            .await
            .unwrap()
            .is_none()
    );
    let error = put_credentials(request(
        "/account/credentials",
        json!({"token": token, "password": "Another-Passw0rd!42"}),
    ))
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::PasswordResetRequestInvalid);
}

async fn reset_after_request_renewal_issues_no_token(hash: &str) {
    let user = create_user_with_password_hash(hash).await;
    expire_password(&user).await;
    let ip = "2001:db8:33::1";
    let pause = Pause::new(Stage::PasswordRequestIssued);
    let login = pause.scope(post_login(login_request(
        ip,
        "/account/login",
        json!({"username": user.email, "password": OLD_PASSWORD}),
    )));
    // The reset completes while the login has already renewed the request but
    // has not signed its token yet.
    let reset = async {
        pause.wait().await;
        reset_password(&user).await;
        pause.resume();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(login, reset)
    })
    .await
    .expect("expired-password login reached its concurrency barrier");
    assert_eq!(result.unwrap_err().code, ErrorCode::AuthInvalidCredentials);
    assert_no_login(&user, ip).await;
    assert!(
        pwd::reset::get_change_password_request(&user.email)
            .await
            .unwrap()
            .is_none()
    );
}

async fn changed_credential_without_generation_change_issues_no_token(hash: &str) {
    let user = create_user_with_password_hash(hash).await;
    expire_password(&user).await;
    let credential = crate::data::db::get_credential(&user.id, CredentialType::Password)
        .await
        .unwrap()
        .unwrap();
    let generation = LoginGeneration::read(&user.id).await.unwrap();
    // A reset writes the credential before revoking sessions; a failing
    // revocation leaves the generation behind until the worker retries.
    let changed_at = db::Timestamp::now() - jiff::SignedDuration::from_hours(24);
    assert_eq!(
        crate::data::db::service()
            .set_credential_updated_at(&user.id, changed_at)
            .await
            .unwrap(),
        1
    );
    let error = maybe_password_expired_response(&user, Some(&credential), &generation)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::AuthInvalidCredentials);
    assert!(
        pwd::reset::get_change_password_request(&user.email)
            .await
            .unwrap()
            .is_none()
    );
}

async fn suite() {
    let hash = pwd::hash::hash_password(OLD_PASSWORD.into()).await.unwrap();
    json_and_form_races(&hash).await;
    mfa_races(&hash).await;
    expired_password_login_after_reset_issues_no_token(&hash).await;
    expired_password_login_during_reset_issues_no_usable_token(&hash).await;
    reset_after_request_renewal_issues_no_token(&hash).await;
    expired_password_mfa_completion_after_reset_issues_no_token(&hash).await;
    changed_credential_without_generation_change_issues_no_token(&hash).await;
    // The generation survives every revocation and cannot return to absence.
    let id = ulid::Ulid::generate().to_string();
    let initial = LoginGeneration::read(&id).await.unwrap();
    registry::revoke_all_sessions(&id).await.unwrap();
    let next = LoginGeneration::read(&id).await.unwrap();
    assert_ne!(initial, next);
    registry::revoke_all_sessions(&id).await.unwrap();
    assert_ne!(next, LoginGeneration::read(&id).await.unwrap());
}

#[tokio::test]
#[cfg_attr(
    feature = "redis",
    ignore = "requires the disposable PostgreSQL/Redis fixture"
)]
async fn password_logins_cannot_outlive_concurrent_reset_or_revocation() {
    const CHILD: &str = "STARGATE_TEST_CONCURRENT_PASSWORD_LOGIN";
    if std::env::var_os(CHILD).is_none() {
        let output = tokio::task::spawn_blocking(|| crate::conf::child_test::run(
            "api::account::credentials::credential_security::password_concurrency::password_logins_cannot_outlive_concurrent_reset_or_revocation",
            |command| { command.env(CHILD, "1").env("MFA_MODE", "optional").env("EMAIL_OTP_PEPPER", "synthetic-concurrency-pepper"); },
        )).await.unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    #[cfg(feature = "memory")]
    crate::data::db::with_test_database(suite()).await;
    #[cfg(feature = "redis")]
    {
        crate::data::store::init().await.unwrap();
        crate::data::db::init().await.unwrap();
        suite().await;
    }
}
