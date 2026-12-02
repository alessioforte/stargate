use crate::error::{StoreError, StoreResult};
use crate::keys;
use crate::store::SerializeValue;

/// Writes to keys of one hash tag, applied together and only while every
/// requirement holds.
///
/// Redis runs a transaction as one Lua script, so its keys must share a hash
/// tag (one Redis Cluster slot); a transaction that spans tags is rejected
/// before it reaches the server. The memory store applies transactions one at
/// a time: a key that transactions write must be written only by
/// transactions there.
#[derive(Debug, Default)]
pub struct Transaction {
    pub(crate) requirements: Vec<Requirement>,
    pub(crate) writes: Vec<Write>,
}

/// Values are MessagePack; each store applies its own encoding on commit.
#[derive(Debug)]
pub(crate) enum Requirement {
    Exists(String),
    Absent(String),
    Equals(String, Vec<u8>),
}

#[derive(Debug)]
pub(crate) enum Write {
    Set(String, Vec<u8>, u64),
    Persist(String, Vec<u8>),
    HashSet(String, String, Vec<u8>, u64),
    /// Only after an `Equals` requirement on the same key, which guarantees
    /// the key exists and keeps an expiry to preserve.
    Replace(String, Vec<u8>),
    Expire(String, u64),
    Delete(String),
}

impl Requirement {
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Exists(key) | Self::Absent(key) | Self::Equals(key, _) => key,
        }
    }
}

impl Write {
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Set(key, ..)
            | Self::Persist(key, _)
            | Self::HashSet(key, ..)
            | Self::Replace(key, _)
            | Self::Expire(key, _)
            | Self::Delete(key) => key,
        }
    }
}

fn encode<T: SerializeValue>(value: &T) -> StoreResult<Vec<u8>> {
    rmp_serde::to_vec(value)
        .map_err(|e| StoreError::SerializationFailed(format!("Failed to serialize value: {e}")))
}

impl Transaction {
    pub fn new() -> Self {
        Self::default()
    }

    /// Require `key` to hold a value.
    pub fn require(mut self, key: &str) -> Self {
        self.requirements.push(Requirement::Exists(key.to_owned()));
        self
    }

    /// Require `key` to hold `value`, compared in serialized form like
    /// [`crate::Store::compare_and_swap`].
    pub fn require_equal<T: SerializeValue>(mut self, key: &str, value: &T) -> StoreResult<Self> {
        self.requirements
            .push(Requirement::Equals(key.to_owned(), encode(value)?));
        Ok(self)
    }

    /// Require `key` to be absent.
    pub fn require_absent(mut self, key: &str) -> Self {
        self.requirements.push(Requirement::Absent(key.to_owned()));
        self
    }

    /// Store a value without expiration, for a revocation generation that
    /// must never return to its initial (absent) state.
    pub fn persist<T: SerializeValue>(mut self, key: &str, value: &T) -> StoreResult<Self> {
        self.writes
            .push(Write::Persist(key.to_owned(), encode(value)?));
        Ok(self)
    }

    /// Store a hash field with its own lifetime.
    pub fn hset<T: SerializeValue>(
        mut self,
        key: &str,
        field: &str,
        value: &T,
        ttl: u64,
    ) -> StoreResult<Self> {
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput("Field cannot be empty".into()));
        }
        self.writes.push(Write::HashSet(
            key.to_owned(),
            field.to_owned(),
            encode(value)?,
            ttl,
        ));
        Ok(self)
    }

    /// Store `value` under `key` for `ttl` seconds.
    pub fn set<T: SerializeValue>(mut self, key: &str, value: &T, ttl: u64) -> StoreResult<Self> {
        self.writes
            .push(Write::Set(key.to_owned(), encode(value)?, ttl));
        Ok(self)
    }

    /// Require `key` to hold `expected`, then store `value` with the key's
    /// remaining lifetime.
    pub fn swap<T: SerializeValue>(self, key: &str, expected: &T, value: &T) -> StoreResult<Self> {
        let mut transaction = self.require_equal(key, expected)?;
        transaction
            .writes
            .push(Write::Replace(key.to_owned(), encode(value)?));
        Ok(transaction)
    }

    /// Set the remaining lifetime of `key` when it exists.
    pub fn expire(mut self, key: &str, ttl: u64) -> Self {
        self.writes.push(Write::Expire(key.to_owned(), ttl));
        self
    }

    /// Delete `key`.
    pub fn delete(mut self, key: &str) -> Self {
        self.writes.push(Write::Delete(key.to_owned()));
        self
    }

    /// Reject what a store could not apply atomically or at all.
    pub(crate) fn validate(&self) -> StoreResult<()> {
        let mut keys = self
            .requirements
            .iter()
            .map(Requirement::key)
            .chain(self.writes.iter().map(Write::key));
        let Some(first) = keys.next() else {
            return Err(StoreError::InvalidInput(
                "Transaction has no keys".to_string(),
            ));
        };
        let slot = keys::slot(first);
        for key in std::iter::once(first).chain(keys) {
            if key.trim().is_empty() {
                return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
            }
            if keys::slot(key) != slot {
                return Err(StoreError::InvalidInput(format!(
                    "Transaction keys must share one hash tag: '{first}' and '{key}'"
                )));
            }
        }
        // A hash write must not encounter a value type introduced by an
        // earlier write in this transaction. Reject mixed value kinds before
        // applying anything, including in Redis where Lua has no rollback.
        for write in &self.writes {
            if let Write::HashSet(key, ..) = write
                && self.writes.iter().any(|other| {
                    other.key() == key
                        && matches!(
                            other,
                            Write::Set(..)
                                | Write::Persist(..)
                                | Write::Replace(..)
                                | Write::Delete(..)
                        )
                })
            {
                return Err(StoreError::InvalidInput(
                    "Hash and simple writes cannot share a transaction key".into(),
                ));
            }
        }
        if self.writes.iter().any(|write| {
            matches!(
                write,
                Write::Set(_, _, 0) | Write::HashSet(_, _, _, 0) | Write::Expire(_, 0)
            )
        }) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "memory")]
    #[tokio::test]
    async fn revocation_fences_hash_writes() {
        use crate::{MemoryStore, Store};
        let store = MemoryStore::new();
        let generation = keys::account::login_generation("fenced-user");
        let known = keys::account::login_known("fenced-user");
        let initial = Transaction::new()
            .require_absent(&generation)
            .hset(&known, "2001:db8::/64", &1, 60)
            .unwrap();
        assert!(store.commit(&initial).await.unwrap());
        let revoke = Transaction::new()
            .persist(&generation, &1)
            .unwrap()
            .delete(&known);
        assert!(store.commit(&revoke).await.unwrap());
        assert!(!store.commit(&initial).await.unwrap());
        assert_eq!(store.hlen(&known).await.unwrap(), 0);
        let current = Transaction::new()
            .require_equal(&generation, &1)
            .unwrap()
            .hset(&known, "2001:db8::/64", &2, 60)
            .unwrap();
        assert!(store.commit(&current).await.unwrap());
        assert_eq!(
            store.hget::<i32>(&known, "2001:db8::/64").await.unwrap(),
            Some(2)
        );
        assert!(
            Transaction::new()
                .persist(&known, &3)
                .unwrap()
                .hset(&known, "field", &4, 60)
                .unwrap()
                .validate()
                .is_err()
        );
        // A bad hash type is rejected before the preceding persistent write.
        let bad = Transaction::new()
            .persist(&known, &3)
            .unwrap()
            .hset(&generation, "field", &4, 60)
            .unwrap();
        assert!(store.commit(&bad).await.is_err());
        assert_eq!(
            store.hget::<i32>(&known, "2001:db8::/64").await.unwrap(),
            Some(2)
        );
    }

    #[test]
    fn keys_must_share_one_hash_tag() {
        let subject = keys::scoped("s:a", "subject");
        let record = keys::scoped("s:a", "session");
        let index = keys::scoped("u:a", "sessions");

        let same = Transaction::new()
            .require(&subject)
            .set(&record, &1, 60)
            .unwrap();
        assert!(same.validate().is_ok());

        let crossing = Transaction::new().require(&subject).delete(&index);
        assert!(matches!(
            crossing.validate(),
            Err(StoreError::InvalidInput(message)) if message.contains("one hash tag")
        ));
    }

    #[test]
    fn empty_keys_zero_ttls_and_empty_transactions_are_rejected() {
        assert!(Transaction::new().validate().is_err());
        assert!(Transaction::new().delete("").validate().is_err());
        assert!(Transaction::new().expire("key", 0).validate().is_err());
        assert!(
            Transaction::new()
                .set("key", &1, 0)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}

#[cfg(all(test, feature = "memory"))]
mod generation_replay_tests {
    use super::Transaction;
    use crate::{MemoryStore, Store, keys};

    #[tokio::test]
    async fn replayed_invalidation_cannot_restore_an_observed_generation() {
        let store = MemoryStore::new();
        let generation = keys::account::login_generation("concurrent-reset-user");
        let known = keys::account::login_known("concurrent-reset-user");
        let first = Transaction::new()
            .persist(&generation, &[1u8; 16])
            .unwrap()
            .delete(&known);
        let second = Transaction::new()
            .persist(&generation, &[2u8; 16])
            .unwrap()
            .delete(&known);

        // The first write applied, but its caller lost the response.
        assert!(store.commit(&first).await.unwrap());
        let login_observed = store.get::<[u8; 16]>(&generation).await.unwrap();
        // Another password change revokes the login that read the first value.
        assert!(store.commit(&second).await.unwrap());
        assert_ne!(
            store.get::<[u8; 16]>(&generation).await.unwrap(),
            login_observed
        );
        // The retry reconstructs a fresh invalidation after the lost reply.
        let retry = Transaction::new()
            .persist(&generation, &[3u8; 16])
            .unwrap()
            .delete(&known);
        assert!(store.commit(&retry).await.unwrap());
        let current = store.get::<[u8; 16]>(&generation).await.unwrap();
        assert_ne!(current, login_observed);
        assert_ne!(current, Some([2; 16]));
    }
}
