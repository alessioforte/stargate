//! Every path that starts a session confirms the user's full-revocation
//! fence after indexing it. A revocation that runs at any point of the flow
//! either prevents the confirmation or finds the indexed session.

use super::*;
use crate::err::ErrorCode;
use crate::iam::pwd;
use crate::iam::sess::test_support::{Pause, Stage};
use ::db::ent::OrganizationMembershipMutation;
use std::time::Duration;

const PASSWORD: &str = "Str0ng-Fence!42";

async fn user_with_password() -> User {
    let name = ulid::Ulid::generate().to_string();
    db::create_user(
        Profile::new(format!("{name}@example.test"), name),
        CredentialType::Password,
        &pwd::hash::hash_password(PASSWORD.to_string())
            .await
            .unwrap(),
        None,
        context(),
    )
    .await
    .unwrap()
}

async fn organization_with(user: &User) -> String {
    let org = db::create_organization("Fence", None, None, context())
        .await
        .unwrap();
    db::add_user_to_organization(
        &user.id,
        &org.id,
        "member",
        OrganizationMembershipMutation::Create,
        context(),
    )
    .await
    .unwrap();
    org.id
}

/// A session without a linked client: revoking it never starts the
/// back-channel delivery task, which runs outside the test database scope.
async fn session_for(
    user: &User,
    org_id: Option<&str>,
) -> (String, crate::iam::sess::issuance::IssuedSession) {
    let issued = issuance::start_user_session(
        user.clone(),
        chrono::Utc::now().timestamp() as usize,
        org_id,
        vec!["pwd".into()],
        &login_generation(user).await,
    )
    .await
    .unwrap();
    let sid = jwt_config()
        .validate_session_access_token(&issued.access_token)
        .unwrap()
        .sid
        .unwrap();
    (sid, issued)
}

async fn reset_password(user: &User) {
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
    let _ = crate::api::account::credentials::reset::put_credentials(
        Request::builder()
            .method("PUT")
            .uri("/account/credentials")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"token": token, "password": PASSWORD}).to_string(),
            ))
            .unwrap(),
    )
    .await
    .unwrap();
}

async fn assert_no_sessions(user: &User) {
    assert_eq!(
        use_store()
            .hlen(&store::keys::session::index(&user.id))
            .await
            .unwrap(),
        0
    );
}

/// `PUT /account/session/organization` reads the generation before validating
/// the old session; a reset that lands while the new session is registering
/// must prevent its confirmation.
async fn organization_switch_race() {
    let user = user_with_password().await;
    let first = organization_with(&user).await;
    let second = organization_with(&user).await;
    let (_, issued) = session_for(&user, Some(&first)).await;
    let access = issued.access_token;

    let request = Request::builder()
        .method("PUT")
        .uri("/account/session/organization")
        .header(header::AUTHORIZATION, bearer(&access))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"orgId": second}).to_string()))
        .unwrap();
    let pause = Pause::new(Stage::Registration);
    let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            pause.scope(crate::api::account::organizations::put_session_organization(request)),
            async {
                pause.wait().await;
                reset_password(&user).await;
                pause.resume();
            }
        )
    })
    .await
    .expect("the organization switch reached its concurrency barrier");

    assert_eq!(result.unwrap_err().code, ErrorCode::AuthTokenInvalid);
    assert_no_sessions(&user).await;
}

/// The passwordless challenge carries the generation read when it starts and
/// the session it creates is confirmed against it.
async fn passwordless_race() {
    use crate::iam::otp::{
        DEFAULT_PASSWORDLESS_PURPOSE, OtpMethod,
        types::StoredOtpChallenge,
        util::{email_otp_config, email_otp_pepper, passwordless_email_key},
    };

    let user = user_with_password().await;
    // A non-empty generation also covers the nested serialization of the
    // marker inside a passwordless challenge.
    registry::revoke_all_sessions(&user.id).await.unwrap();
    let generation = login_generation(&user).await;

    // The start endpoint stores the marker inside the challenge.
    let started = crate::iam::otp::service::start_passwordless_email_otp(
        &user.email,
        "2001:db8:fence:1::/64",
    )
    .await
    .unwrap();
    let key = passwordless_email_key(&started.challenge_id);
    let mut stored = None;
    for _ in 0..200 {
        stored = use_store().get::<StoredOtpChallenge>(&key).await.unwrap();
        if stored.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        stored
            .expect("the passwordless challenge is stored")
            .login_generation,
        Some(generation.clone())
    );

    // A known code lets the race pause after the code is verified and before
    // the session is registered.
    let now = chrono::Utc::now().timestamp() as u64;
    let issued = otp::issue_email_otp(
        user.email.clone(),
        DEFAULT_PASSWORDLESS_PURPOSE,
        email_otp_pepper().unwrap().as_bytes(),
        now,
        email_otp_config(),
    )
    .unwrap();
    let challenge_id = issued.record.id_hex();
    use_store()
        .set(
            &passwordless_email_key(&challenge_id),
            &StoredOtpChallenge {
                user_id: user.id.clone(),
                method: OtpMethod::Email,
                purpose: DEFAULT_PASSWORDLESS_PURPOSE.into(),
                record: issued.record,
                login_generation: Some(generation),
            },
            Some(300),
        )
        .await
        .unwrap();
    let request = Request::builder()
        .method("PUT")
        .uri("/account/login/otp/email")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"challengeId": challenge_id, "code": issued.code}).to_string(),
        ))
        .unwrap();

    let pause = Pause::new(Stage::Registration);
    let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            pause.scope(crate::api::account::otp::put_login_email_otp(request)),
            async {
                pause.wait().await;
                registry::revoke_all_sessions(&user.id).await.unwrap();
                pause.resume();
            }
        )
    })
    .await
    .expect("the passwordless login reached its concurrency barrier");

    assert_eq!(result.unwrap_err().code, ErrorCode::AuthTokenInvalid);
    assert_no_sessions(&user).await;
}

/// A social callback reads the generation as soon as the provider returns the
/// account; a revocation during registration prevents its confirmation.
async fn social_race() {
    let user = create_user().await;
    let pause = Pause::new(Stage::Registration);
    let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            pause.scope(crate::api::social::start_federated_session(user.clone())),
            async {
                pause.wait().await;
                registry::revoke_all_sessions(&user.id).await.unwrap();
                pause.resume();
            }
        )
    })
    .await
    .expect("the social sign-in reached its concurrency barrier");

    match result {
        Err(error) => assert_eq!(error.code, ErrorCode::AuthTokenInvalid),
        Ok(_) => panic!("issued an unconfirmed social session"),
    }
    assert_no_sessions(&user).await;
}

async fn suite() {
    organization_switch_race().await;
    passwordless_race().await;
    social_race().await;
}

#[tokio::test]
#[cfg_attr(
    feature = "redis",
    ignore = "requires the disposable PostgreSQL/Redis fixture"
)]
async fn new_sessions_cannot_outlive_concurrent_revocation() {
    const CHILD: &str = "STARGATE_TEST_SESSION_CREATION_FENCE";
    if std::env::var_os(CHILD).is_none() {
        let output = tokio::task::spawn_blocking(|| {
            crate::conf::child_test::run(
                "api::session_tests::creation_fence::new_sessions_cannot_outlive_concurrent_revocation",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env("MFA_MODE", "optional")
                        .env("EMAIL_OTP_PEPPER", "synthetic-session-fence-pepper");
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
    #[cfg(feature = "memory")]
    db::with_test_database(suite()).await;
    #[cfg(feature = "redis")]
    {
        crate::data::store::init().await.unwrap();
        db::init().await.unwrap();
        suite().await;
    }
}

async fn generation_has_expiry(key: &str) -> bool {
    #[cfg(feature = "memory")]
    {
        crate::data::store::use_store().expiry(key).is_some()
    }
    #[cfg(feature = "redis")]
    {
        let store = crate::data::store::use_store();
        let key = store.prefixed_key(key);
        let mut connection = store.get_connection();
        let ttl: i64 = redis::cmd("PTTL")
            .arg(key.as_ref())
            .query_async(&mut connection)
            .await
            .unwrap();
        ttl > 0
    }
}

async fn deleted_user_suite() {
    let user = create_user().await;
    let (sid, _) = session_for(&user, None).await;
    db::delete_user(&user.id, context()).await.unwrap();
    crate::iam::cleanup::retry_resource("user", &user.id)
        .await
        .unwrap();

    assert!(registry::load_active_session(&sid).await.unwrap().is_none());
    let key = store::keys::account::login_generation(&user.id);
    assert!(
        generation_has_expiry(&key).await,
        "a deleted user's marker must expire"
    );
    assert!(
        crate::iam::cleanup::deleted_user_generation_ttl_secs()
            > crate::iam::otp::util::email_otp_config().ttl_seconds,
        "the marker must outlive an in-flight challenge"
    );

    // The same write with a short lifetime really disappears.
    registry::revoke_all_sessions_with_generation_ttl(&user.id, Some(1))
        .await
        .unwrap();
    assert!(use_store().exists(&key).await.unwrap());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(!use_store().exists(&key).await.unwrap());
}

#[tokio::test]
#[cfg_attr(
    feature = "redis",
    ignore = "requires the disposable PostgreSQL/Redis fixture"
)]
async fn a_deleted_users_generation_expires() {
    const CHILD: &str = "STARGATE_TEST_DELETED_GENERATION_EXPIRY";
    if std::env::var_os(CHILD).is_none() {
        let output = tokio::task::spawn_blocking(|| {
            crate::conf::child_test::run(
                "api::session_tests::creation_fence::a_deleted_users_generation_expires",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env("MFA_MODE", "optional")
                        .env("EMAIL_OTP_PEPPER", "synthetic-deleted-generation-pepper");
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
    #[cfg(feature = "memory")]
    db::with_test_database(deleted_user_suite()).await;
    #[cfg(feature = "redis")]
    {
        crate::data::store::init().await.unwrap();
        db::init().await.unwrap();
        deleted_user_suite().await;
    }
}
