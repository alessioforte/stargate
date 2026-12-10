//! The memory bound of a [`super::MemoryStore`].
//!
//! Like Redis with `maxmemory-policy noeviction`, a full store evicts nothing
//! and refuses to create entries, so sessions and revocations are never lost to
//! make room. Updates of existing entries still apply, and revocations are
//! recorded even when the store is full: ending access must not wait for
//! memory. Callers see [`StoreError::Full`]: traffic limits follow their
//! `on_store_error` policy and security state fails closed, as with a full
//! Redis.
//!
//! The estimate is maintained by the writes themselves: a new key, hash or
//! hash field reserves its size, a replaced value adjusts it and a removal
//! credits it. The sweep only subtracts what it removes, so it never walks the
//! live entries to recount them.

use crate::error::{StoreError, StoreResult};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Default)]
pub(crate) struct Capacity {
    /// Bytes the store may hold; zero leaves it unbounded.
    limit: usize,
    /// Bytes of the entries the store currently holds, as the writes counted them.
    used: AtomicUsize,
}

impl Capacity {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }

    /// Reserves `bytes` for a new entry of `key`, or refuses it when the store
    /// would exceed its limit. Revocation keys are always admitted.
    pub(crate) fn admit(&self, key: &str, bytes: usize) -> StoreResult<()> {
        if self.limit == 0 || crate::keys::admitted_when_full(key) {
            self.used.fetch_add(bytes, Ordering::Relaxed);
            return Ok(());
        }
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                let total = used.checked_add(bytes)?;
                (total <= self.limit).then_some(total)
            })
            .map(|_| ())
            .map_err(|_| StoreError::Full)
    }

    /// Adds the bytes of a value an update grows. Updates of existing entries
    /// always apply, so this never refuses.
    pub(crate) fn grow(&self, bytes: usize) {
        self.used.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Credits bytes of an entry or field the store no longer holds.
    pub(crate) fn credit(&self, bytes: usize) {
        self.used
            .update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.saturating_sub(bytes)
            });
    }

    /// Replaces the estimate with a freshly measured one, on restore.
    pub(crate) fn reset(&self, used: usize) {
        self.used.store(used, Ordering::Relaxed);
    }

    /// Estimated bytes in use.
    pub(crate) fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }
}

#[cfg(test)]
mod tests {
    use super::Capacity;
    use crate::error::StoreError;

    #[test]
    fn a_full_store_refuses_new_entries_but_records_revocations() {
        let capacity = Capacity::new(100);
        capacity
            .admit("stargate:v1:{ip:a}:ingress:gateway", 60)
            .unwrap();
        assert!(matches!(
            capacity.admit("stargate:v1:{ip:b}:ingress:gateway", 41),
            Err(StoreError::Full)
        ));
        capacity
            .admit("stargate:v1:{ip:b}:ingress:gateway", 40)
            .unwrap();
        assert_eq!(capacity.used(), 100);

        capacity.admit("stargate:v1:{j:jti}:revoked", 50).unwrap();
        assert_eq!(capacity.used(), 150);
        capacity
            .admit("stargate:v1:{u:user}:login-generation", 50)
            .unwrap();
        assert_eq!(capacity.used(), 200);
        assert!(matches!(
            capacity.admit("stargate:v1:{ip:c}:ingress:gateway", 1),
            Err(StoreError::Full)
        ));
    }

    #[test]
    fn updates_adjust_the_estimate_and_removals_free_room() {
        let capacity = Capacity::new(100);
        capacity.admit("a", 90).unwrap();
        // An update of an existing entry is always allowed, larger too.
        capacity.grow(50);
        capacity.credit(90);
        assert_eq!(capacity.used(), 50);
        // A removal frees room for a new entry.
        capacity.credit(50);
        capacity.admit("b", 100).unwrap();
        assert_eq!(capacity.used(), 100);
        // Credits never underflow the estimate.
        capacity.credit(101);
        assert_eq!(capacity.used(), 0);
    }

    #[test]
    fn a_restore_replaces_the_estimate() {
        let capacity = Capacity::new(100);
        capacity.admit("a", 10).unwrap();
        capacity.reset(70);
        assert_eq!(capacity.used(), 70);
    }

    #[test]
    fn an_unbounded_store_admits_everything() {
        let capacity = Capacity::new(0);
        capacity.admit("a", 1 << 40).unwrap();
        capacity.admit("b", 1 << 40).unwrap();
        assert_eq!(capacity.limit(), 0);
    }
}
