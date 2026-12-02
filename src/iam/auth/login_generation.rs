//! Fence password logins against a concurrent password change or full revocation.

use crate::data::store::{commit_confirmed_rebuilt, use_store};
use crate::err::{ErrorCode, ErrorResponse};
use serde::{Deserialize, Serialize};
use store::{Store, StoreResult, Transaction};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LoginGeneration(Option<[u8; 16]>);

impl LoginGeneration {
    /// Read before loading the credential, so a password change cannot pair
    /// an old hash with the generation that follows its revocation.
    pub(crate) async fn read(user_id: &str) -> StoreResult<Self> {
        use_store()
            .get(&store::keys::account::login_generation(user_id))
            .await
            .map(Self)
    }

    pub(crate) async fn check(&self, user_id: &str) -> Result<(), ErrorResponse> {
        if Self::read(user_id).await? != *self {
            return Err(ErrorResponse::new(ErrorCode::AuthInvalidCredentials));
        }
        Ok(())
    }

    pub(super) fn require(
        &self,
        transaction: Transaction,
        user_id: &str,
    ) -> StoreResult<Transaction> {
        let key = store::keys::account::login_generation(user_id);
        match self.0 {
            Some(generation) => transaction.require_equal(&key, &generation),
            None => Ok(transaction.require_absent(&key)),
        }
    }
}

/// Advancing the generation and forgetting recognized networks is one write.
/// Run before reading the session index. A login indexed later must fail its
/// final comparison; one confirmed earlier is visible to the index read.
pub(crate) async fn invalidate(user_id: &str) -> StoreResult<()> {
    commit_confirmed_rebuilt(|| {
        Transaction::new()
            .persist(
                &store::keys::account::login_generation(user_id),
                &ulid::Ulid::generate().to_bytes(),
            )
            .map(|transaction| transaction.delete(&store::keys::account::login_known(user_id)))
    })
    .await?;
    Ok(())
}
