//! Fence password logins against a concurrent password change or full revocation.

use crate::data::store::{commit_confirmed_rebuilt, use_store};
use crate::err::{ErrorCode, ErrorResponse};
use serde::{Deserialize, Serialize};
use store::{Store, StoreResult, Transaction};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LoginGeneration {
    /// The marker's value; `None` before any full revocation. The named field
    /// keeps `Some(LoginGeneration { value: None })` distinct from an absent
    /// marker when the value is serialized inside another `Option`.
    value: Option<[u8; 16]>,
}

impl LoginGeneration {
    /// Read before loading the credential, so a password change cannot pair
    /// an old hash with the generation that follows its revocation.
    pub(crate) async fn read(user_id: &str) -> StoreResult<Self> {
        use_store()
            .get(&store::keys::account::login_generation(user_id))
            .await
            .map(|value| Self { value })
    }

    pub(crate) async fn check(&self, user_id: &str) -> Result<(), ErrorResponse> {
        if !self.is_current(user_id).await? {
            return Err(ErrorResponse::new(ErrorCode::AuthInvalidCredentials));
        }
        Ok(())
    }

    /// Whether the store still holds this generation.
    pub(crate) async fn is_current(&self, user_id: &str) -> StoreResult<bool> {
        Ok(Self::read(user_id).await? == *self)
    }

    /// The value a device cookie carries: lowercase hex, absent before any
    /// full revocation.
    pub(crate) fn token(&self) -> Option<String> {
        self.value
            .map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// Whether `token` is this generation: a stale cookie follows the normal
    /// limits.
    pub(crate) fn matches_token(&self, token: Option<&str>) -> bool {
        self.token().as_deref() == token
    }

    pub(super) fn require(
        &self,
        transaction: Transaction,
        user_id: &str,
    ) -> StoreResult<Transaction> {
        let key = store::keys::account::login_generation(user_id);
        match self.value {
            Some(generation) => transaction.require_equal(&key, &generation),
            None => Ok(transaction.require_absent(&key)),
        }
    }
}

/// Advancing the generation and forgetting recognized networks is one write.
/// Run before reading the session index. A login indexed later must fail its
/// final comparison; one confirmed earlier is visible to the index read. A
/// deleted user's marker keeps fencing in-flight authentications only until
/// `ttl_secs`, then it disappears with them; a live account keeps it forever.
pub(crate) async fn invalidate_with_ttl(user_id: &str, ttl_secs: Option<u64>) -> StoreResult<()> {
    commit_confirmed_rebuilt(|| {
        let generation = ulid::Ulid::generate().to_bytes();
        let transaction = match ttl_secs {
            Some(ttl_secs) => Transaction::new().set(
                &store::keys::account::login_generation(user_id),
                &generation,
                ttl_secs,
            ),
            None => Transaction::new().persist(
                &store::keys::account::login_generation(user_id),
                &generation,
            ),
        };
        transaction
            .map(|transaction| transaction.delete(&store::keys::account::login_known(user_id)))
    })
    .await?;
    Ok(())
}

#[cfg(test)]
impl LoginGeneration {
    /// A generation without a store, for tests that only compare values.
    pub(crate) fn synthetic(seed: u8) -> Self {
        Self {
            value: Some([seed; 16]),
        }
    }
}
