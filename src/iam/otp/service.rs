use crate::err::{ErrorCode, ErrorResponse};
use store::Store;

use super::auth::authenticated_user;
use super::challenge::{
    challenge_response, fake_challenge_response, store_mfa_verified_marker, verify_pending_login,
    verify_stored_challenge,
};
use super::delivery::{issue_email_challenge, send_email_otp, spawn_email_otp_delivery};
use super::policy::{
    ensure_method_allowed, ensure_passwordless_session_allowed, mfa_policy_for_user,
};
use super::rate::{
    check_and_record_login_mfa_request, check_and_record_passwordless_otp_request,
    check_and_record_step_up_request,
};
use super::types::{
    LoginMfaRequiredResponse, MfaMethodsResponse, MfaVerificationResponse, OtpChallengeResponse,
    OtpMethod, PendingMfaLogin, StoredOtpChallenge, VerifiedChallenge, VerifiedPendingLogin,
};
use super::util::{
    current_unix_time, email_otp_config, email_otp_pepper, invalid_or_expired_code,
    mfa_challenge_key, normalize_email, normalize_purpose, passwordless_email_key,
    pending_login_key, ttl_until, validate_challenge_id, validate_code, verification_error,
};
use super::{DEFAULT_MFA_PURPOSE, DEFAULT_PASSWORDLESS_PURPOSE};

pub(crate) async fn start_passwordless_email_otp(
    raw_email: &str,
    client: &str,
) -> Result<OtpChallengeResponse, ErrorResponse> {
    let email = normalize_email(raw_email)?;
    check_and_record_passwordless_otp_request(
        client,
        &format!("passwordless:{}", email.to_ascii_lowercase()),
    )
    .await?;
    // Charged for unknown addresses too, so a denial reveals no account.
    crate::iam::email_throttle::check_and_record_email_request(
        crate::iam::email_throttle::EmailFlow::PasswordlessOtp,
        &email,
    )
    .await?;

    let now = current_unix_time()?;
    let config = email_otp_config();
    let pepper = email_otp_pepper()?;
    let fake_response = fake_challenge_response(now, &config)?;
    let Some(user) = crate::data::db::get_user_by_email(&email)
        .await
        .map_err(ErrorResponse::internal)?
    else {
        return Ok(fake_response);
    };

    let issued = issue_email_challenge(
        &user,
        DEFAULT_PASSWORDLESS_PURPOSE,
        now,
        config,
        pepper.as_bytes(),
    )?;
    let challenge = StoredOtpChallenge {
        user_id: user.id.clone(),
        method: OtpMethod::Email,
        purpose: DEFAULT_PASSWORDLESS_PURPOSE.to_string(),
        record: issued.record.clone(),
        login_generation: None,
    };
    let response = challenge_response(&challenge);
    spawn_passwordless_challenge(user, challenge, issued, now);

    Ok(response)
}

/// Store the challenge and send its code after the response: the challenge is
/// created only for an existing account, so its store key must not be able to
/// time out or fail in the request. A failure is logged and the address can ask
/// again.
fn spawn_passwordless_challenge(
    user: db::ent::User,
    mut challenge: StoredOtpChallenge,
    issued: ::otp::IssuedMessageOtp,
    now: u64,
) {
    std::mem::drop(tokio::spawn(async move {
        // Read the fence before the challenge exists: a revocation that
        // advances it later makes the stored code unusable. This read stays
        // off the response path so a failing user slot cannot reveal that the
        // address belongs to an account.
        let generation =
            match crate::iam::auth::login_generation::LoginGeneration::read(&user.id).await {
                Ok(generation) => generation,
                Err(error) => {
                    tracing::error!(
                        %error,
                        flow = crate::iam::email_throttle::EmailFlow::PasswordlessOtp.name(),
                        "failed to read the passwordless login generation"
                    );
                    return;
                }
            };
        challenge.login_generation = Some(generation);
        let key = passwordless_email_key(&challenge.record.id_hex());
        let ttl = ttl_until(challenge.record.expires_at_unix, now);
        if let Err(error) = crate::data::store::use_store()
            .set(&key, &challenge, Some(ttl))
            .await
        {
            tracing::error!(
                %error,
                flow = crate::iam::email_throttle::EmailFlow::PasswordlessOtp.name(),
                "failed to store the passwordless challenge"
            );
            return;
        }
        spawn_email_otp_delivery(&user, &issued);
    }));
}

pub(crate) async fn complete_passwordless_email_otp(
    challenge_id: &str,
    code: &str,
) -> Result<
    (
        db::ent::User,
        usize,
        crate::iam::auth::login_generation::LoginGeneration,
    ),
    ErrorResponse,
> {
    validate_challenge_id(challenge_id)?;
    validate_code(code)?;

    let pepper = email_otp_pepper()?;
    let now = current_unix_time()?;
    let key = passwordless_email_key(challenge_id);
    let result = verify_stored_challenge(&key, code, pepper.as_bytes(), now).await?;

    let challenge = match result {
        VerifiedChallenge::Valid(challenge) => challenge,
        VerifiedChallenge::Rejected(result) => return Err(verification_error(result)),
    };
    let generation = challenge
        .login_generation
        .clone()
        .ok_or_else(invalid_or_expired_code)?;

    let user = crate::data::db::get_user_by_id(&challenge.user_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(invalid_or_expired_code)?;
    ensure_passwordless_session_allowed(&user).await?;
    if !generation.is_current(&user.id).await? {
        return Err(invalid_or_expired_code());
    }

    let auth_time = jiff::Timestamp::now().as_second() as usize;
    Ok((user, auth_time, generation))
}

/// Whether the user can verify an email code in a signed-in session, which
/// adds a factor to it (OIDC step-up). False when MFA is off or email is not
/// one of the user's methods.
pub(crate) async fn email_mfa_available(user: &db::ent::User) -> Result<bool, ErrorResponse> {
    let policy = mfa_policy_for_user(user).await?;
    Ok(ensure_method_allowed(&policy, OtpMethod::Email).is_ok())
}

/// Whether signing in this user needs an MFA step, without starting one.
pub(crate) async fn login_mfa_required(user: &db::ent::User) -> Result<bool, ErrorResponse> {
    Ok(mfa_policy_for_user(user).await?.required)
}

pub(crate) async fn maybe_start_login_mfa(
    user: &db::ent::User,
    auth_time: usize,
    requested_org_id: Option<&str>,
    generation: &crate::iam::auth::login_generation::LoginGeneration,
) -> Result<Option<LoginMfaRequiredResponse>, ErrorResponse> {
    let policy = mfa_policy_for_user(user).await?;
    if !policy.required {
        return Ok(None);
    }

    let method = policy.preferred_method.ok_or_else(|| {
        tracing::error!(user_id = %user.id, "MFA is required but no method is available");
        ErrorResponse::new(ErrorCode::MfaUnavailable)
    })?;
    ensure_method_allowed(&policy, method)?;
    check_and_record_login_mfa_request(&user.id).await?;

    match method {
        OtpMethod::Email => start_email_login_mfa(
            user,
            method,
            auth_time,
            requested_org_id,
            generation,
            current_unix_time()?,
        )
        .await
        .map(Some),
    }
}

async fn start_email_login_mfa(
    user: &db::ent::User,
    method: OtpMethod,
    auth_time: usize,
    requested_org_id: Option<&str>,
    generation: &crate::iam::auth::login_generation::LoginGeneration,
    now: u64,
) -> Result<LoginMfaRequiredResponse, ErrorResponse> {
    let pepper = email_otp_pepper()?;
    let issued = issue_email_challenge(
        user,
        DEFAULT_MFA_PURPOSE,
        now,
        email_otp_config(),
        pepper.as_bytes(),
    )?;
    let challenge = StoredOtpChallenge {
        user_id: user.id.clone(),
        method,
        purpose: DEFAULT_MFA_PURPOSE.to_string(),
        record: issued.record.clone(),
        login_generation: None,
    };
    let response = challenge_response(&challenge);
    let pending = PendingMfaLogin {
        login_generation: generation.clone(),
        user_id: user.id.clone(),
        method,
        challenge,
        auth_time,
        requested_org_id: requested_org_id.map(str::to_string),
        created_at_unix: now,
        expires_at_unix: response.expires_at_unix,
    };
    let key = pending_login_key(&response.challenge_id);
    let store = crate::data::store::use_store();
    store
        .set(
            &key,
            &pending,
            Some(ttl_until(pending.expires_at_unix, now)),
        )
        .await?;

    if let Err(error) = send_email_otp(user, &issued).await {
        let _ = store.delete(&key).await;
        return Err(error);
    }

    Ok(LoginMfaRequiredResponse {
        mfa_required: true,
        challenge_id: response.challenge_id,
        method: response.method,
        expires_at_unix: response.expires_at_unix,
        ttl_seconds: response.ttl_seconds,
        max_attempts: response.max_attempts,
    })
}

pub(crate) async fn complete_login_mfa(
    challenge_id: &str,
    code: &str,
) -> Result<
    (
        db::ent::User,
        usize,
        Option<String>,
        crate::iam::auth::login_generation::LoginGeneration,
    ),
    ErrorResponse,
> {
    validate_challenge_id(challenge_id)?;
    validate_code(code)?;

    let pepper = email_otp_pepper()?;
    let now = current_unix_time()?;
    let key = pending_login_key(challenge_id);
    let result = verify_pending_login(&key, code, pepper.as_bytes(), now).await?;
    let pending = match result {
        VerifiedPendingLogin::Valid(pending) => pending,
        VerifiedPendingLogin::Rejected(result) => return Err(verification_error(result)),
    };

    let user = crate::data::db::get_user_by_id(&pending.user_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(invalid_or_expired_code)?;

    pending.login_generation.check(&user.id).await?;
    Ok((
        user,
        pending.auth_time,
        pending.requested_org_id,
        pending.login_generation,
    ))
}

pub(crate) async fn list_mfa_methods(
    token: Option<String>,
) -> Result<MfaMethodsResponse, ErrorResponse> {
    let auth = authenticated_user(token).await?;
    let policy = mfa_policy_for_user(&auth.user).await?;

    Ok(MfaMethodsResponse {
        mode: policy.mode,
        required: policy.required,
        methods: policy.methods,
        preferred_method: policy.preferred_method,
    })
}

pub(crate) async fn start_mfa_challenge(
    token: Option<String>,
    method: OtpMethod,
    purpose: Option<&str>,
) -> Result<OtpChallengeResponse, ErrorResponse> {
    let auth = authenticated_user(token).await?;
    let purpose = normalize_purpose(purpose, DEFAULT_MFA_PURPOSE)?;
    let policy = mfa_policy_for_user(&auth.user).await?;
    ensure_method_allowed(&policy, method)?;
    check_and_record_step_up_request(&auth.user.id).await?;

    match method {
        OtpMethod::Email => {
            start_email_mfa_challenge(&auth.user, &purpose, current_unix_time()?).await
        }
    }
}

async fn start_email_mfa_challenge(
    user: &db::ent::User,
    purpose: &str,
    now: u64,
) -> Result<OtpChallengeResponse, ErrorResponse> {
    let pepper = email_otp_pepper()?;
    let issued = issue_email_challenge(user, purpose, now, email_otp_config(), pepper.as_bytes())?;
    let challenge = StoredOtpChallenge {
        user_id: user.id.clone(),
        method: OtpMethod::Email,
        purpose: purpose.to_string(),
        record: issued.record.clone(),
        login_generation: None,
    };
    let response = challenge_response(&challenge);
    let key = mfa_challenge_key(&user.id, &response.challenge_id);
    let store = crate::data::store::use_store();
    store
        .set(
            &key,
            &challenge,
            Some(ttl_until(challenge.record.expires_at_unix, now)),
        )
        .await?;

    if let Err(error) = send_email_otp(user, &issued).await {
        let _ = store.delete(&key).await;
        return Err(error);
    }

    Ok(response)
}

pub(crate) async fn complete_mfa_challenge(
    token: Option<String>,
    challenge_id: &str,
    code: &str,
) -> Result<MfaVerificationResponse, ErrorResponse> {
    validate_challenge_id(challenge_id)?;
    let auth = authenticated_user(token).await?;
    validate_code(code)?;

    let pepper = email_otp_pepper()?;
    let now = current_unix_time()?;
    let key = mfa_challenge_key(&auth.user.id, challenge_id);
    let result = verify_stored_challenge(&key, code, pepper.as_bytes(), now).await?;
    let challenge = match result {
        VerifiedChallenge::Valid(challenge) => challenge,
        VerifiedChallenge::Rejected(result) => return Err(verification_error(result)),
    };

    if challenge.user_id != auth.user.id {
        return Err(invalid_or_expired_code());
    }

    let marker =
        store_mfa_verified_marker(&auth, challenge.method, &challenge.purpose, now).await?;
    // The code is also a factor of the session itself (OIDC `amr` / `acr`).
    crate::iam::sess::registry::add_otp_factor(&auth.sid, &auth.user.id).await?;
    Ok(MfaVerificationResponse {
        method: marker.method,
        purpose: marker.purpose,
        verified_at_unix: marker.verified_at_unix,
        expires_at_unix: marker.expires_at_unix,
    })
}

#[cfg(all(test, feature = "memory", feature = "sqlite"))]
mod tests {
    use super::{complete_passwordless_email_otp, start_passwordless_email_otp};
    use crate::data::db::with_test_database;
    use crate::err::ErrorCode;
    use crate::iam::otp::DEFAULT_PASSWORDLESS_PURPOSE;
    use crate::iam::otp::types::StoredOtpChallenge;
    use crate::iam::otp::util::{current_unix_time, email_otp_config, passwordless_email_key};
    use db::ent::{
        CredentialType, Profile, TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest,
    };
    use store::Store;

    const CHILD: &str = "STARGATE_TEST_PASSWORDLESS_ANSWERS";

    async fn create_user(email: &str) {
        let context = TrustedAuditContext::application(
            TrustedAuditActor::anonymous(),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        );
        crate::data::db::create_user(
            Profile::new(email.to_string(), ulid::Ulid::generate().to_string()),
            CredentialType::Password,
            "TEST_PASSWORD_HASH",
            None,
            context,
        )
        .await
        .unwrap();
    }

    fn pepper() -> String {
        std::env::var("EMAIL_OTP_PEPPER").expect("the child configures the code pepper")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn passwordless_start_answers_generically_and_verification_keeps_its_codes() {
        if std::env::var_os(CHILD).is_none() {
            let output = tokio::task::spawn_blocking(|| {
                crate::conf::child_test::run(
                    "iam::otp::service::tests::passwordless_start_answers_generically_and_verification_keeps_its_codes",
                    |command| {
                        command
                            .env(CHILD, "1")
                            .env("EMAIL_OTP_PEPPER", "synthetic-passwordless-answers-pepper");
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
            let known_email = "known-passwordless@example.com";
            create_user(known_email).await;

            let known = start_passwordless_email_otp(known_email, "203.0.113.70")
                .await
                .unwrap();
            let unknown =
                start_passwordless_email_otp("unknown-passwordless@example.com", "203.0.113.71")
                    .await
                    .unwrap();

            // The public start answers the same shape whether or not the
            // address has an account; only the random challenge id differs.
            assert_eq!(known.method, unknown.method);
            assert_eq!(known.ttl_seconds, unknown.ttl_seconds);
            assert_eq!(known.max_attempts, unknown.max_attempts);
            assert!(
                known.expires_at_unix.abs_diff(unknown.expires_at_unix) <= 1,
                "{} and {}",
                known.expires_at_unix,
                unknown.expires_at_unix
            );

            let store = crate::data::store::use_store();
            let key = passwordless_email_key(&known.challenge_id);
            // The challenge is stored after the response; wait for its
            // background task instead of reading the store immediately.
            let mut pending = None;
            for _ in 0..200 {
                pending = store.get::<StoredOtpChallenge>(&key).await.unwrap();
                if pending.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let stored = pending.expect("the known address has a delivered challenge");
            assert!(
                !store
                    .exists(&passwordless_email_key(&unknown.challenge_id))
                    .await
                    .unwrap(),
                "an unknown address has no stored challenge"
            );

            // A wrong code keeps the challenge and reports the remaining attempts.
            let wrong = (0..1000)
                .map(|number| format!("{number:06}"))
                .find(|code| {
                    let mut probe = stored.record.clone();
                    matches!(
                        probe.verify(code, pepper().as_bytes(), stored.record.issued_at_unix + 1),
                        ::otp::MessageOtpVerification::Invalid { .. }
                    )
                })
                .expect("a six-digit code that does not match");
            let error = complete_passwordless_email_otp(&known.challenge_id, &wrong)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::OtpCodeInvalid);
            assert_eq!(error.status, http::StatusCode::UNAUTHORIZED);
            assert!(store.exists(&key).await.unwrap());

            // An expired record answers the generic expired code and is gone.
            let mut expired = stored.clone();
            expired.record.expires_at_unix = 1;
            store.set(&key, &expired, Some(10)).await.unwrap();
            let error = complete_passwordless_email_otp(&known.challenge_id, "000000")
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::OtpCodeInvalidOrExpired);
            assert!(!store.exists(&key).await.unwrap());

            // Exhausted attempts answer the dedicated rate limit.
            let mut exhausted = stored.clone();
            exhausted.record.attempts_used = exhausted.record.max_attempts;
            exhausted.record.expires_at_unix = u64::MAX;
            store.set(&key, &exhausted, Some(300)).await.unwrap();
            let error = complete_passwordless_email_otp(&known.challenge_id, "000000")
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::OtpAttemptsExceeded);
            assert_eq!(error.status, http::StatusCode::TOO_MANY_REQUESTS);
            assert!(!store.exists(&key).await.unwrap());

            // The issued code completes the challenge once.
            let now = current_unix_time().unwrap();
            let issued = ::otp::issue_email_otp(
                known_email.to_string(),
                DEFAULT_PASSWORDLESS_PURPOSE,
                pepper().as_bytes(),
                now,
                email_otp_config(),
            )
            .unwrap();
            let challenge_id = issued.record.id_hex();
            store
                .set(
                    &passwordless_email_key(&challenge_id),
                    &StoredOtpChallenge {
                        user_id: stored.user_id.clone(),
                        method: known.method,
                        purpose: DEFAULT_PASSWORDLESS_PURPOSE.to_string(),
                        record: issued.record,
                        login_generation: stored.login_generation.clone(),
                    },
                    Some(300),
                )
                .await
                .unwrap();
            let (user, _, _) = complete_passwordless_email_otp(&challenge_id, &issued.code)
                .await
                .unwrap();
            assert_eq!(user.email, known_email);
        })
        .await;
    }
}
