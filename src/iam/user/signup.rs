use crate::data::store::use_store;
use crate::iam::oidc::continuation::LoginContinuation;
use serde::{Deserialize, Serialize};
use store::Store;
use tools::Locale;

/// Lifetime of a pending signup: the verification request, its address
/// lookup, and the copy created once the address is verified share it, so the
/// link just sent lives exactly as long as the request behind it.
pub const PENDING_SIGNUP_TTL_SECS: u64 = 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingSignupProfile {
    pub email: String,
    #[serde(default)]
    pub locale: Locale,
    /// The app the flow began in, when it should receive the user afterwards.
    pub continuation: Option<LoginContinuation>,
}

impl PendingSignupProfile {
    /// A self-registration: only the address and its chosen language are
    /// known until the verification link is opened.
    pub fn self_service(email: impl Into<String>, locale: Locale) -> Self {
        Self {
            email: email.into(),
            locale,
            continuation: None,
        }
    }
}

pub async fn store_signup_request(
    sid: &str,
    profile: &PendingSignupProfile,
) -> Result<(), store::StoreError> {
    let store = use_store();

    let key = store::keys::account::signup(sid);
    let ttl = Some(PENDING_SIGNUP_TTL_SECS);
    store.set(key.as_str(), profile, ttl).await
}

pub async fn get_signup_request(
    sid: &str,
) -> Result<Option<PendingSignupProfile>, store::StoreError> {
    let store = use_store();
    let key = store::keys::account::signup(sid);
    store.get::<PendingSignupProfile>(key.as_str()).await
}

pub async fn delete_signup_request(sid: &str) -> Result<bool, store::StoreError> {
    let store = use_store();
    let key = store::keys::account::signup(sid);
    store.delete(key.as_str()).await
}

#[cfg(test)]
mod tests {
    use super::PendingSignupProfile;
    use crate::iam::oidc::continuation::LoginContinuation;
    use tools::Locale;

    #[test]
    fn pending_profile_roundtrips_email_locale_and_continuation() {
        let profile: PendingSignupProfile = serde_json::from_value(serde_json::json!({
            "email": "member@example.com",
            "locale": "it",
            "continuation": {
                "clientId": "orders",
                "targetLinkUri": "https://orders.example/inbox"
            }
        }))
        .expect("deserialize pending signup");

        assert_eq!(profile.email, "member@example.com");
        assert_eq!(profile.locale, Locale::It);
        assert_eq!(
            profile.continuation,
            Some(LoginContinuation::new(
                "orders",
                Some("https://orders.example/inbox".to_string())
            ))
        );
    }
}
