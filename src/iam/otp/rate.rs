use crate::err::{ErrorCode, ErrorResponse};
use store::AtomicStore;

use super::{
    MAX_OTP_MFA_USER_REQUESTS, MAX_OTP_SOURCE_REQUESTS, MAX_OTP_SUBJECT_REQUESTS,
    OTP_REQUEST_LOCKOUT_SECS,
};

/// Charge a passwordless code to the client network and to the subject on that
/// network. Passwordless login runs before any account is known, so the
/// per-recipient address throttle in `iam::email_throttle` bounds it as well.
pub(crate) async fn check_and_record_passwordless_otp_request(
    client: &str,
    subject: &str,
) -> Result<(), ErrorResponse> {
    let source_attempts = charge(&store::keys::otp::request_ip(client)).await?;
    let subject_attempts = charge(&store::keys::otp::request_subject(subject, client)).await?;

    if source_attempts > i64::from(MAX_OTP_SOURCE_REQUESTS) {
        return Err(rate_limited());
    }
    ensure_within(subject_attempts, MAX_OTP_SUBJECT_REQUESTS)
}

/// Charge a login MFA code to the user's budget, shared with step-up and
/// independent of the client network: whoever knows one password cannot make
/// codes reach the victim from many networks.
pub(crate) async fn check_and_record_login_mfa_request(user_id: &str) -> Result<(), ErrorResponse> {
    charge_mfa_code(user_id).await
}

/// Charge a step-up code to the user's budget, shared with login MFA.
pub(crate) async fn check_and_record_step_up_request(user_id: &str) -> Result<(), ErrorResponse> {
    charge_mfa_code(user_id).await
}

async fn charge_mfa_code(user_id: &str) -> Result<(), ErrorResponse> {
    let attempts = charge(&store::keys::otp::request_user(user_id)).await?;
    ensure_within(attempts, MAX_OTP_MFA_USER_REQUESTS)
}

async fn charge(key: &str) -> Result<i64, ErrorResponse> {
    Ok(crate::data::store::use_store()
        .incr_i64(key, 1, Some(OTP_REQUEST_LOCKOUT_SECS))
        .await?
        .unwrap_or(i64::MAX))
}

fn ensure_within(attempts: i64, limit: i32) -> Result<(), ErrorResponse> {
    if attempts > i64::from(limit) {
        return Err(rate_limited());
    }
    Ok(())
}

fn rate_limited() -> ErrorResponse {
    let mut err = ErrorResponse::new(ErrorCode::OtpRequestRateLimited);
    err.insert_header("Retry-After", &OTP_REQUEST_LOCKOUT_SECS.to_string());
    err
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_OTP_MFA_USER_REQUESTS, MAX_OTP_SOURCE_REQUESTS, MAX_OTP_SUBJECT_REQUESTS,
        OTP_REQUEST_LOCKOUT_SECS, check_and_record_login_mfa_request,
        check_and_record_passwordless_otp_request, check_and_record_step_up_request,
    };
    use crate::err::ErrorCode;
    use axum::response::IntoResponse;

    /// The Redis fixture needs its pool; the in-memory store is always ready.
    async fn init_store() {
        #[cfg(feature = "redis")]
        crate::data::store::init().await.unwrap();
    }

    fn random_network() -> String {
        format!("2001:db8:{}::/64", ulid::Ulid::generate())
    }

    fn random_user() -> String {
        ulid::Ulid::generate().to_string()
    }

    fn assert_rate_limited(error: &crate::err::ErrorResponse) {
        assert_eq!(error.code, ErrorCode::OtpRequestRateLimited);
        let response = error.clone().into_response();
        assert_eq!(response.status(), http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            response.headers()["retry-after"],
            OTP_REQUEST_LOCKOUT_SECS.to_string()
        );
    }

    #[tokio::test]
    #[cfg_attr(feature = "redis", ignore = "requires the disposable Redis fixture")]
    async fn mfa_codes_of_different_users_ignore_the_client_network_budget() {
        init_store().await;
        let office = random_network();

        // The office exhausts the passwordless budget of its network, which
        // every passwordless code from that address shares.
        for _ in 0..MAX_OTP_SOURCE_REQUESTS {
            check_and_record_passwordless_otp_request(&office, &random_user())
                .await
                .unwrap();
        }
        assert_rate_limited(
            &check_and_record_passwordless_otp_request(&office, &random_user())
                .await
                .unwrap_err(),
        );

        // MFA codes are charged to each user, so the exhausted network budget
        // leaves the same office free to sign in.
        for _ in 0..=MAX_OTP_SOURCE_REQUESTS {
            check_and_record_login_mfa_request(&random_user())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    #[cfg_attr(feature = "redis", ignore = "requires the disposable Redis fixture")]
    async fn login_and_step_up_share_one_per_user_budget_across_networks() {
        init_store().await;
        let user = random_user();

        // Both flows charge the same counter, so their codes add up.
        for index in 0..MAX_OTP_MFA_USER_REQUESTS {
            if index % 2 == 0 {
                check_and_record_login_mfa_request(&user).await.unwrap();
            } else {
                check_and_record_step_up_request(&user).await.unwrap();
            }
        }
        assert_rate_limited(&check_and_record_login_mfa_request(&user).await.unwrap_err());
        assert_rate_limited(&check_and_record_step_up_request(&user).await.unwrap_err());

        // Another account keeps its own budget.
        check_and_record_login_mfa_request(&random_user())
            .await
            .unwrap();
    }

    #[tokio::test]
    #[cfg_attr(feature = "redis", ignore = "requires the disposable Redis fixture")]
    async fn passwordless_codes_stay_limited_per_client_network() {
        init_store().await;
        let network = random_network();

        for _ in 0..MAX_OTP_SOURCE_REQUESTS {
            check_and_record_passwordless_otp_request(&network, &random_user())
                .await
                .unwrap();
        }
        assert_rate_limited(
            &check_and_record_passwordless_otp_request(&network, &random_user())
                .await
                .unwrap_err(),
        );

        // Another network has its own budget.
        check_and_record_passwordless_otp_request(&random_network(), &random_user())
            .await
            .unwrap();
    }

    #[tokio::test]
    #[cfg_attr(feature = "redis", ignore = "requires the disposable Redis fixture")]
    async fn an_exhausted_passwordless_subject_budget_keeps_its_rate_limit_answer() {
        init_store().await;
        let network = random_network();
        let subject = random_user();
        for _ in 0..MAX_OTP_SUBJECT_REQUESTS {
            check_and_record_passwordless_otp_request(&network, &subject)
                .await
                .unwrap();
        }

        assert_rate_limited(
            &check_and_record_passwordless_otp_request(&network, &subject)
                .await
                .unwrap_err(),
        );

        // Another subject behind the same address has its own budget.
        check_and_record_passwordless_otp_request(&network, &random_user())
            .await
            .unwrap();
    }
}
