use crate::data::store::use_store;
use crate::iam::oidc::continuation::LoginContinuation;
use crate::iam::user::link_token;
use crate::iam::user::signup::{PENDING_SIGNUP_TTL_SECS, PendingSignupProfile};
use store::Store;
use tools::Locale;

/// How many times an issue retries when another request replaced the token
/// between its read and its write.
const ISSUE_ATTEMPTS: usize = 3;

/// Issue the link token for a self-service signup: create the pending request,
/// or replace the one already stored for the address. A new token invalidates
/// the previous link because the plain token is never kept, and the address
/// lookup always names the newest one.
pub async fn issue_email_verification_request(
    email: &str,
    continuation: Option<LoginContinuation>,
    new_locale: Locale,
) -> Result<(String, Locale), store::StoreError> {
    let store = use_store();
    for _ in 0..ISSUE_ATTEMPTS {
        let previous = check_email_verification_request(email).await?;
        let mut profile = match &previous {
            Some(token_hash) => get_email_verification_request(token_hash)
                .await?
                .unwrap_or_else(|| PendingSignupProfile::self_service(email, new_locale)),
            None => PendingSignupProfile::self_service(email, new_locale),
        };
        if let Some(continuation) = continuation.clone() {
            profile.continuation = Some(continuation);
        }
        let locale = profile.locale;
        let token = link_token::generate();
        let token_hash = link_token::hash(&token);

        let ttl = Some(PENDING_SIGNUP_TTL_SECS);
        store
            .set(
                store::keys::account::email_verification(&token_hash).as_str(),
                &profile,
                ttl,
            )
            .await?;
        let lookup = store::keys::account::email_verification_lookup(email);
        let stored = match &previous {
            Some(previous) => {
                store
                    .compare_and_swap(lookup.as_str(), previous, &token_hash, ttl)
                    .await?
            }
            None => {
                store
                    .set_if_absent(lookup.as_str(), &token_hash, ttl)
                    .await?
            }
        };
        if !stored {
            let _ = store
                .delete(store::keys::account::email_verification(&token_hash).as_str())
                .await;
            continue;
        }
        if let Some(previous) = previous
            && let Err(error) = store
                .delete(store::keys::account::email_verification(&previous).as_str())
                .await
        {
            // The index already names the new token, so the leftover record is
            // unusable; losing the new link over its cleanup would be worse.
            tracing::warn!(%error, "failed to remove the replaced signup record");
        }
        return Ok((token, locale));
    }
    Err(store::StoreError::Conflict(
        "signup token kept changing during its renewal".to_string(),
    ))
}

/// The address's current verification token digest, `None` when no request is
/// pending.
pub async fn check_email_verification_request(
    email: &str,
) -> Result<Option<String>, store::StoreError> {
    let store = use_store();
    let key = store::keys::account::email_verification_lookup(email);
    store.get::<String>(key.as_str()).await
}

pub async fn get_email_verification_request(
    token_hash: &str,
) -> Result<Option<PendingSignupProfile>, store::StoreError> {
    let store = use_store();
    let key = store::keys::account::email_verification(token_hash);
    store.get::<PendingSignupProfile>(key.as_str()).await
}

/// The request the token still names. A resend replaces the address lookup, so
/// a record left behind by an interrupted cleanup is not usable.
pub async fn validate_email_verification_token(
    token_hash: &str,
) -> Result<Option<PendingSignupProfile>, store::StoreError> {
    let Some(profile) = get_email_verification_request(token_hash).await? else {
        return Ok(None);
    };
    let current = check_email_verification_request(&profile.email).await?;
    Ok((current.as_deref() == Some(token_hash)).then_some(profile))
}

pub async fn delete_email_verification_request(token_hash: &str) -> Result<(), store::StoreError> {
    let store = use_store();
    let Some(profile) = get_email_verification_request(token_hash).await? else {
        return Ok(());
    };
    store
        .delete(store::keys::account::email_verification(token_hash).as_str())
        .await?;
    if check_email_verification_request(&profile.email)
        .await?
        .as_deref()
        == Some(token_hash)
    {
        store
            .delete(store::keys::account::email_verification_lookup(&profile.email).as_str())
            .await?;
    }
    Ok(())
}

#[cfg(all(test, feature = "memory"))]
mod tests {
    use super::{
        check_email_verification_request, delete_email_verification_request,
        issue_email_verification_request, validate_email_verification_token,
    };
    use crate::data::store::use_store;
    use crate::iam::oidc::continuation::LoginContinuation;
    use crate::iam::user::link_token;
    use store::Store;
    use store::keys;
    use tools::Locale;

    /// A renewal starts from keys created a while ago, so a key left at its
    /// original deadline is visible.
    async fn wait_for_the_clock() {
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }

    fn within_one_second(first: i64, second: i64) -> bool {
        (first - second).abs() < 1000
    }

    #[tokio::test]
    async fn a_new_link_replaces_the_previous_one_and_renews_both_keys() {
        let email = "self@example.com";
        let (first, locale) = issue_email_verification_request(email, None, Locale::En)
            .await
            .unwrap();
        assert_eq!(locale, Locale::En);
        let store = use_store();
        let first_hash = link_token::hash(&first);
        let before = store
            .expiry(&keys::account::email_verification(&first_hash))
            .expect("record deadline");
        wait_for_the_clock().await;

        let (second, locale) = issue_email_verification_request(
            email,
            Some(LoginContinuation::new("orders", None)),
            Locale::It,
        )
        .await
        .unwrap();
        assert_eq!(locale, Locale::En, "the request keeps its language");

        let second_hash = link_token::hash(&second);
        assert!(
            validate_email_verification_token(&first_hash)
                .await
                .unwrap()
                .is_none(),
            "the previous link no longer opens"
        );
        assert_eq!(
            validate_email_verification_token(&second_hash)
                .await
                .unwrap()
                .unwrap()
                .continuation,
            Some(LoginContinuation::new("orders", None)),
            "the new link works"
        );
        let record_deadline = store
            .expiry(&keys::account::email_verification(&second_hash))
            .expect("record deadline");
        let lookup_deadline = store
            .expiry(&keys::account::email_verification_lookup(email))
            .expect("lookup deadline");
        assert!(
            record_deadline > before + 1000,
            "the record deadline is renewed"
        );
        assert!(
            within_one_second(record_deadline, lookup_deadline),
            "{record_deadline} and {lookup_deadline} differ"
        );
        assert_eq!(
            check_email_verification_request(email).await.unwrap(),
            Some(second_hash.clone())
        );
        assert!(
            !store
                .exists(&keys::account::email_verification(&first_hash))
                .await
                .unwrap(),
            "the previous record is removed"
        );

        delete_email_verification_request(&second_hash)
            .await
            .unwrap();
        assert_eq!(check_email_verification_request(email).await.unwrap(), None);
    }
}
