use crate::data::store::use_store;
use crate::iam::oidc::continuation::LoginContinuation;
use crate::iam::user::link_token;
use serde::{Deserialize, Serialize};
use store::Store;

/// Lifetime of a change-password request and the token minted for it.
pub const CHANGE_PASSWORD_REQUEST_TTL_SECS: u64 = 60 * 60;

/// How many times an issue retries when another request replaced the token
/// between its read and its write.
const ISSUE_ATTEMPTS: usize = 3;

/// A pending reset: the address it changes, and the app the reset started
/// from, so the link works in another tab too. The token itself names this
/// record and is never stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordRequest {
    pub email: String,
    #[serde(default)]
    pub continuation: Option<LoginContinuation>,
}

impl ChangePasswordRequest {
    fn new(email: &str) -> Self {
        Self {
            email: email.to_string(),
            continuation: None,
        }
    }

    fn with_continuation(mut self, continuation: Option<LoginContinuation>) -> Self {
        if let Some(continuation) = continuation {
            self.continuation = Some(continuation);
        }
        self
    }
}

/// Issue a reset token for an address: create the pending request, or replace
/// the one already stored. The returned plain token is the only copy; a new
/// issue always ends the previous link.
///
/// A replacement only writes the request it read: a reset consumed in the
/// meantime must never be brought back, because its token would allow a
/// second password change after the first one succeeded.
pub async fn issue_change_password_request(
    email: &str,
    continuation: Option<LoginContinuation>,
) -> Result<String, store::StoreError> {
    let store = use_store();
    for _ in 0..ISSUE_ATTEMPTS {
        let previous = current_token_hash(email).await?;
        let request = match &previous {
            Some(token_hash) => store
                .get::<ChangePasswordRequest>(
                    store::keys::account::password_reset(token_hash).as_str(),
                )
                .await?
                .unwrap_or_else(|| ChangePasswordRequest::new(email)),
            None => ChangePasswordRequest::new(email),
        }
        .with_continuation(continuation.clone());

        let token = link_token::generate();
        let token_hash = link_token::hash(&token);
        let ttl = Some(CHANGE_PASSWORD_REQUEST_TTL_SECS);
        store
            .set(
                store::keys::account::password_reset(&token_hash).as_str(),
                &request,
                ttl,
            )
            .await?;

        let lookup = store::keys::account::password_reset_lookup(email);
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
                .delete(store::keys::account::password_reset(&token_hash).as_str())
                .await;
            continue;
        }
        if let Some(previous) = previous
            && let Err(error) = store
                .delete(store::keys::account::password_reset(&previous).as_str())
                .await
        {
            // The index already names the new token, so the leftover record is
            // unusable; losing the new link over its cleanup would be worse.
            tracing::warn!(%error, "failed to remove the replaced password-reset record");
        }
        return Ok(token);
    }
    Err(store::StoreError::Conflict(
        "change-password token kept changing during its renewal".to_string(),
    ))
}

async fn current_token_hash(email: &str) -> Result<Option<String>, store::StoreError> {
    let store = use_store();
    let key = store::keys::account::password_reset_lookup(email);
    store.get::<String>(key.as_str()).await
}

#[cfg(test)]
pub async fn get_change_password_request(
    email: &str,
) -> Result<Option<ChangePasswordRequest>, store::StoreError> {
    let store = use_store();
    let Some(token_hash) = current_token_hash(email).await? else {
        return Ok(None);
    };
    store
        .get::<ChangePasswordRequest>(store::keys::account::password_reset(&token_hash).as_str())
        .await
}

/// The pending request a reset token still names. A record left behind by an
/// interrupted replacement is not usable: the address lookup must name the
/// same token.
pub async fn validate_change_password_token(
    token: &str,
) -> Result<Option<ChangePasswordRequest>, store::StoreError> {
    let store = use_store();
    let token_hash = link_token::hash(token);
    let Some(request) = store
        .get::<ChangePasswordRequest>(store::keys::account::password_reset(&token_hash).as_str())
        .await?
    else {
        return Ok(None);
    };
    let current = current_token_hash(&request.email).await?;
    Ok((current.as_deref() == Some(token_hash.as_str())).then_some(request))
}

/// Consume the token atomically before the password changes, so only one
/// request can use it. `None` means it was already consumed or replaced.
pub async fn take_change_password_request(
    token_hash: &str,
) -> Result<Option<ChangePasswordRequest>, store::StoreError> {
    let store = use_store();
    let Some(request) = store
        .take::<ChangePasswordRequest>(store::keys::account::password_reset(token_hash).as_str())
        .await?
    else {
        return Ok(None);
    };
    let lookup = store::keys::account::password_reset_lookup(&request.email);
    if current_token_hash(&request.email).await?.as_deref() == Some(token_hash) {
        store.delete(lookup.as_str()).await?;
    }
    Ok(Some(request))
}

pub async fn delete_change_password_request(email: &str) -> Result<bool, store::StoreError> {
    let store = use_store();
    let Some(token_hash) = current_token_hash(email).await? else {
        return Ok(false);
    };
    store
        .delete(store::keys::account::password_reset(&token_hash).as_str())
        .await?;
    store
        .delete(store::keys::account::password_reset_lookup(email).as_str())
        .await?;
    Ok(true)
}

#[cfg(all(test, feature = "memory"))]
mod tests {
    use super::{
        delete_change_password_request, get_change_password_request, issue_change_password_request,
        take_change_password_request, validate_change_password_token,
    };
    use crate::iam::oidc::continuation::LoginContinuation;
    use crate::iam::user::link_token;

    #[tokio::test]
    async fn a_consumed_request_cannot_be_written_back() {
        let email = "consumed@example.com";
        let token = issue_change_password_request(email, None).await.unwrap();
        let observed = validate_change_password_token(&token)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(observed.email, email);

        let token_hash = link_token::hash(&token);
        assert!(
            take_change_password_request(&token_hash)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            take_change_password_request(&token_hash)
                .await
                .unwrap()
                .is_none(),
            "only one request consumes the token"
        );
        assert!(
            validate_change_password_token(&token)
                .await
                .unwrap()
                .is_none(),
            "the consumed token no longer validates"
        );
        assert!(get_change_password_request(email).await.unwrap().is_none());
        assert!(!delete_change_password_request(email).await.unwrap());
    }

    #[tokio::test]
    async fn a_new_token_ends_the_previous_one_and_keeps_the_request() {
        let email = "issued@example.com";
        let first = issue_change_password_request(email, None).await.unwrap();
        let second =
            issue_change_password_request(email, Some(LoginContinuation::new("orders", None)))
                .await
                .unwrap();
        assert_ne!(second, first);
        assert!(
            validate_change_password_token(&first)
                .await
                .unwrap()
                .is_none(),
            "the previous link no longer validates"
        );
        assert_eq!(
            validate_change_password_token(&second)
                .await
                .unwrap()
                .unwrap()
                .continuation,
            Some(LoginContinuation::new("orders", None)),
            "the new link works"
        );
        assert_eq!(
            get_change_password_request(email)
                .await
                .unwrap()
                .unwrap()
                .email,
            email
        );

        assert!(delete_change_password_request(email).await.unwrap());
        let replacement = issue_change_password_request(email, None).await.unwrap();
        assert!(
            validate_change_password_token(&replacement)
                .await
                .unwrap()
                .is_some(),
            "a request after consumption issues a working token"
        );
        let _ = delete_change_password_request(email).await;
    }
}
