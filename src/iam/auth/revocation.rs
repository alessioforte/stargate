use crate::data::store::commit_confirmed_rebuilt;
use jiff::Timestamp;
use store::{Store, StoreError, StoreResult};

pub(crate) fn key(claims: &jwt::Claims) -> Option<String> {
    claims
        .jti
        .as_deref()
        .map(|jti| store::keys::session::revoked_jti(jti, claims.sid.as_deref()))
}

fn ttl_until_exp(exp: usize) -> Option<u64> {
    let now = Timestamp::now().as_second();
    let exp = i64::try_from(exp).ok()?;
    (exp > now).then_some((exp - now) as u64)
}

pub async fn is_revoked(claims: &jwt::Claims) -> Result<bool, StoreError> {
    let Some(key) = key(claims) else {
        return Ok(false);
    };
    crate::data::store::use_store().exists(&key).await
}

/// A replication shortfall still leaves the write applied on the primary.
#[derive(Default)]
pub(crate) struct RevocationConfirmations(Option<StoreError>);

impl RevocationConfirmations {
    pub(crate) fn record<T>(&mut self, result: StoreResult<T>) -> StoreResult<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error @ StoreError::ReplicationShortfall { .. }) => {
                self.0.get_or_insert(error);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn finish<T>(self, value: T) -> StoreResult<T> {
        self.0.map_or(Ok(value), Err)
    }
}

/// Stop a token: revoke its `jti` until it expires, and end its session when
/// it is a refresh token or has no `jti` to revoke.
pub async fn revoke_claims(claims: &jwt::Claims) -> Result<(), StoreError> {
    let mut confirmations = RevocationConfirmations::default();
    let mut jti_revoked = false;

    if let Some(key) = key(claims)
        && let Some(ttl) = ttl_until_exp(claims.exp)
    {
        confirmations.record(
            commit_confirmed_rebuilt(|| store::Transaction::new().set(&key, &true, ttl)).await,
        )?;
        jti_revoked = true;
    }

    if claims.typ.as_deref() == Some("refresh") || !jti_revoked {
        confirmations.record(crate::iam::sess::registry::end_token_session(claims).await)?;
    }

    confirmations.finish(())
}
