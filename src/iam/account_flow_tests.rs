//! The public account flows answer the same whether or not the address has an
//! account, even when the store fails on the keys only an address with state
//! touches.
//!
//! The store latch is process-wide, so the test runs in a child process and
//! never reaches the other tests of the binary.
use crate::data::db::with_test_database;
use crate::err::ErrorResponse;
use crate::iam::otp::types::OtpChallengeResponse;
use axum::Json;
use db::ent::{
    CredentialType, Profile, TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest,
};
use http::{Request, header::CONTENT_TYPE};
use store::memory::faults;

const CHILD: &str = "STARGATE_TEST_PARTIAL_STORE_FAILURE";

/// The keys the three flows touch only for an address with state.
const ACCOUNT_KEYS: [&str; 4] = [
    "}:password-reset",
    "}:verification",
    "}:verification-lookup",
    "}:passwordless",
];

/// One of those keys per flow, each reached by the background write: the
/// pending reset, the pending-signup lookup and the passwordless challenge.
const FLOW_KEYS: [&str; 3] = [
    "}:password-reset",
    "}:verification-lookup",
    "}:passwordless",
];

async fn create_user(email: &str) {
    let context = TrustedAuditContext::application(
        TrustedAuditActor::anonymous(),
        TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
    );
    crate::data::db::create_user(
        Profile::new(
            email.to_string(),
            format!("nick-{}", ulid::Ulid::generate()),
        ),
        CredentialType::Password,
        "TEST_PASSWORD_HASH",
        None,
        context,
    )
    .await
    .expect("create user");
}

async fn reset(email: &str) -> serde_json::Value {
    let response = crate::api::account::credentials::forgot::post_credentials(Json(
        crate::api::account::credentials::forgot::ForgotPasswordRequestBody {
            email: email.to_string(),
            interaction_id: None,
        },
    ))
    .await
    .expect("password reset requested");
    serde_json::to_value(response.0).expect("response json")
}

async fn signup(email: &str) -> serde_json::Value {
    let response = crate::api::signup::request::post_signup(
        http::HeaderMap::new(),
        Json(crate::api::signup::SignupRequestBody {
            email: email.to_string(),
            interaction_id: None,
        }),
    )
    .await
    .expect("signup requested");
    serde_json::to_value(response.0).expect("response json")
}

async fn passwordless(email: &str) -> Result<Json<OtpChallengeResponse>, ErrorResponse> {
    let request = Request::builder()
        .method("POST")
        .uri("/account/login/otp/email")
        .header(CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            serde_json::to_vec(&serde_json::json!({ "email": email })).expect("request body"),
        ))
        .expect("request");
    crate::api::account::otp::post_login_email_otp(request).await
}

/// The flows write after their response: wait until each one's background
/// write has reached its latched key, so the comparison above ran against a
/// store that really failed only on the account's own keys.
async fn wait_for_latched_flows() {
    for _ in 0..500 {
        let failed = faults::failed_keys();
        if FLOW_KEYS
            .iter()
            .all(|suffix| failed.iter().any(|key| key.ends_with(suffix)))
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!(
        "the flows never reached their latched keys: {:?}",
        faults::failed_keys()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_public_flows_answer_the_same_when_the_store_fails_on_account_keys() {
    if std::env::var_os(CHILD).is_none() {
        let output = tokio::task::spawn_blocking(|| {
            crate::conf::child_test::run(
                "iam::account_flow_tests::the_public_flows_answer_the_same_when_the_store_fails_on_account_keys",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env("SIGNUP_MODE", "open")
                        .env("PASSWORDLESS_LOGIN_ENABLED", "true")
                        .env("EMAIL_OTP_PEPPER", "synthetic-partial-store-pepper")
                        .env("MFA_MODE", "optional");
                },
            )
        })
        .await
        .expect("child test task");

        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    with_test_database(async {
        let known = "known@example.com";
        create_user(known).await;

        // The per-recipient and per-address throttles keep answering for every
        // address; only the keys an address with state touches fail.
        faults::fail_keys_ending_with(ACCOUNT_KEYS);

        let known_reset = reset(known).await;
        let unknown_reset = reset("unknown-reset@example.com").await;
        assert_eq!(known_reset, unknown_reset, "password reset");
        assert_eq!(known_reset["code"], "password.reset_requested");

        let known_signup = signup(known).await;
        let unknown_signup = signup("unknown-signup@example.com").await;
        assert_eq!(known_signup, unknown_signup, "signup");
        assert_eq!(known_signup["code"], "signup.requested");

        let known_otp = passwordless(known).await.expect("known passwordless").0;
        let unknown_otp = passwordless("unknown-otp@example.com")
            .await
            .expect("unknown passwordless")
            .0;
        assert_eq!(known_otp.method, unknown_otp.method);
        assert_eq!(known_otp.ttl_seconds, unknown_otp.ttl_seconds);
        assert_eq!(known_otp.max_attempts, unknown_otp.max_attempts);
        assert!(
            known_otp
                .expires_at_unix
                .abs_diff(unknown_otp.expires_at_unix)
                <= 1,
            "{} and {}",
            known_otp.expires_at_unix,
            unknown_otp.expires_at_unix
        );

        wait_for_latched_flows().await;
        faults::clear();
    })
    .await;
}
