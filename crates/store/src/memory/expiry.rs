//! Ordered expiration index of the memory store.
//!
//! The sweep must not walk every live entry: the store holds hundreds of
//! thousands of them and almost all have a deadline, so a scan over the map is
//! work proportional to occupancy. Instead every write records the new
//! deadline (and the deadline of every hash field) here, under the entry lock
//! that made the change. Deadlines share second-wide buckets to avoid a set
//! allocation per distinct millisecond. Buckets become due at their upper
//! boundary, so rounding never expires a live entry early; lazy reads still
//! enforce the exact millisecond deadline.
//!
//! The index is split into shards, hashed by key, so writers spread across
//! shards and a sweep holds one shard's mutex for a bounded batch of entries
//! only. The mutex is never held while touching the store's map: the sweep
//! takes a batch out, releases the index, and then removes each entry under its
//! own short lock. That keeps the index out of the lock order between the map
//! and the index, and bounds the work done under each index lock.

use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Index shards and entries per lock acquisition. Fixed so the work one lock
/// hold covers never depends on how many entries the store holds.
const SHARDS: usize = 64;
const BATCH: usize = 128;
const EMPTY_BATCH: usize = 32;

/// The first whole second at or after a millisecond deadline. Division before
/// rounding also handles the saturated far-future deadline without overflow.
fn expiry_second(deadline: i64) -> i64 {
    deadline.div_euclid(1_000) + i64::from(deadline.rem_euclid(1_000) != 0)
}

/// Entries whose deadline came due, taken out of the index by one batch.
#[derive(Debug, Default)]
pub(super) struct Due {
    /// Whole keys whose deadline is due.
    pub keys: Vec<String>,
    /// Hash fields whose own deadline is due.
    pub fields: Vec<(String, String)>,
    /// Hashes that an expired field left empty.
    pub empty_hashes: Vec<String>,
}

impl Due {
    pub(super) fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.fields.is_empty() && self.empty_hashes.is_empty()
    }
}

#[derive(Debug, Default)]
pub(super) struct Shard {
    /// Whole-key deadlines grouped by second, ordered so the sweep can stop
    /// at the first future bucket without walking the rest.
    keys: BTreeMap<i64, HashSet<String>>,
    /// Hash-field deadlines, keyed independently of the hash's own deadline.
    fields: BTreeMap<i64, HashSet<(String, String)>>,
    /// Hashes left without fields by an expired field, for the sweep to drop.
    empty_hashes: HashSet<String>,
}

impl Shard {
    fn insert_key(&mut self, deadline: i64, key: &str) {
        let deadline = expiry_second(deadline);
        self.keys
            .entry(deadline)
            .or_default()
            .insert(key.to_owned());
    }

    fn remove_key(&mut self, deadline: i64, key: &str) {
        let deadline = expiry_second(deadline);
        if let Some(keys) = self.keys.get_mut(&deadline) {
            keys.remove(key);
            if keys.is_empty() {
                self.keys.remove(&deadline);
            }
        }
    }

    fn insert_field(&mut self, deadline: i64, key: &str, field: &str) {
        let deadline = expiry_second(deadline);
        self.fields
            .entry(deadline)
            .or_default()
            .insert((key.to_owned(), field.to_owned()));
    }

    fn remove_field(&mut self, deadline: i64, key: &str, field: &str) {
        let deadline = expiry_second(deadline);
        if let Some(fields) = self.fields.get_mut(&deadline) {
            fields.remove(&(key.to_owned(), field.to_owned()));
            if fields.is_empty() {
                self.fields.remove(&deadline);
            }
        }
    }

    /// Takes at most one batch of due keys, fields and emptied hashes. Every
    /// loop is bounded by the batch constants, so the caller's lock hold does
    /// not grow with the number of entries that share a deadline.
    pub(super) fn take_due(&mut self, now: i64) -> Due {
        let now = now.div_euclid(1_000);
        let mut due = Due::default();

        while due.empty_hashes.len() < EMPTY_BATCH {
            let Some(key) = self.empty_hashes.iter().next().cloned() else {
                break;
            };
            self.empty_hashes.remove(&key);
            due.empty_hashes.push(key);
        }

        while due.keys.len() < BATCH {
            let Some((&deadline, _)) = self.keys.first_key_value() else {
                break;
            };
            if deadline > now {
                break;
            }
            let keys = self.keys.get_mut(&deadline).expect("deadline is present");
            let take = (BATCH - due.keys.len()).min(keys.len());
            let batch: Vec<String> = keys.iter().take(take).cloned().collect();
            for key in &batch {
                keys.remove(key);
            }
            if keys.is_empty() {
                self.keys.remove(&deadline);
            }
            due.keys.extend(batch);
        }

        while due.fields.len() < BATCH {
            let Some((&deadline, _)) = self.fields.first_key_value() else {
                break;
            };
            if deadline > now {
                break;
            }
            let fields = self.fields.get_mut(&deadline).expect("deadline is present");
            let take = (BATCH - due.fields.len()).min(fields.len());
            let batch: Vec<(String, String)> = fields.iter().take(take).cloned().collect();
            for field in &batch {
                fields.remove(field);
            }
            if fields.is_empty() {
                self.fields.remove(&deadline);
            }
            due.fields.extend(batch);
        }

        due
    }
}

/// The store-wide, sharded expiration index.
#[derive(Debug, Default)]
pub(super) struct ExpiryIndex {
    shards: Vec<Mutex<Shard>>,
}

impl ExpiryIndex {
    pub(super) fn new() -> Self {
        Self {
            shards: (0..SHARDS).map(|_| Mutex::new(Shard::default())).collect(),
        }
    }

    fn shard(&self, key: &str) -> &Mutex<Shard> {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        &self.shards[(hasher.finish() as usize) % self.shards.len()]
    }

    fn lock(&self, key: &str) -> MutexGuard<'_, Shard> {
        self.shard(key)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a whole key and its hash fields, all with the given deadlines.
    /// `None` deadlines are not indexed.
    pub(super) fn add_entries(
        &self,
        key: &str,
        deadline: Option<i64>,
        fields: impl Iterator<Item = (String, Option<i64>)>,
    ) {
        let fields: Vec<(String, i64)> = fields
            .filter_map(|(field, deadline)| deadline.map(|deadline| (field, deadline)))
            .collect();
        if deadline.is_none() && fields.is_empty() {
            return;
        }
        let mut shard = self.lock(key);
        if let Some(deadline) = deadline {
            shard.insert_key(deadline, key);
        }
        for (field, deadline) in fields {
            shard.insert_field(deadline, key, &field);
        }
    }

    /// Removes a whole key and its hash fields from the index. A deadline that
    /// is no longer present is ignored: the sweep may already have taken it.
    pub(super) fn remove_entries(
        &self,
        key: &str,
        deadline: Option<i64>,
        fields: impl Iterator<Item = (String, Option<i64>)>,
    ) {
        let fields: Vec<(String, i64)> = fields
            .filter_map(|(field, deadline)| deadline.map(|deadline| (field, deadline)))
            .collect();
        if deadline.is_none() && fields.is_empty() {
            return;
        }
        let mut shard = self.lock(key);
        if let Some(deadline) = deadline {
            shard.remove_key(deadline, key);
        }
        for (field, deadline) in fields {
            shard.remove_field(deadline, key, &field);
        }
    }

    pub(super) fn add_key(&self, key: &str, deadline: Option<i64>) {
        let Some(deadline) = deadline else {
            return;
        };
        self.lock(key).insert_key(deadline, key);
    }

    pub(super) fn remove_key(&self, key: &str, deadline: Option<i64>) {
        let Some(deadline) = deadline else {
            return;
        };
        self.lock(key).remove_key(deadline, key);
    }

    pub(super) fn add_field(&self, key: &str, field: &str, deadline: Option<i64>) {
        let Some(deadline) = deadline else {
            return;
        };
        self.lock(key).insert_field(deadline, key, field);
    }

    pub(super) fn remove_field(&self, key: &str, field: &str, deadline: Option<i64>) {
        let Some(deadline) = deadline else {
            return;
        };
        self.lock(key).remove_field(deadline, key, field);
    }

    pub(super) fn add_empty_hash(&self, key: &str) {
        self.lock(key).empty_hashes.insert(key.to_owned());
    }

    pub(super) fn shards(&self) -> &[Mutex<Shard>] {
        &self.shards
    }

    pub(super) fn clear(&self) {
        for shard in &self.shards {
            let mut shard = shard.lock().unwrap_or_else(PoisonError::into_inner);
            shard.keys.clear();
            shard.fields.clear();
            shard.empty_hashes.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_batches_stop_at_future_deadlines_and_respect_the_bound() {
        let index = ExpiryIndex::new();
        for number in 0..(BATCH * 2 + 5) {
            index.add_key(&format!("key-{number}"), Some(1_000));
        }
        index.add_key("future", Some(1_001));

        let mut taken = 0;
        let mut saw_future = false;
        for shard in index.shards() {
            loop {
                let due = shard.lock().unwrap().take_due(1_000);
                if due.is_empty() {
                    break;
                }
                assert!(due.keys.len() <= BATCH);
                taken += due.keys.len();
                saw_future |= due.keys.contains(&"future".to_owned());
            }
        }
        assert!(!saw_future);
        // The due keys are all keys but the future one.
        assert_eq!(taken, BATCH * 2 + 5);
    }

    #[test]
    fn distinct_milliseconds_share_a_bucket_until_its_upper_boundary() {
        let mut shard = Shard::default();
        for deadline in 1_001..=2_000 {
            shard.insert_key(deadline, &format!("key-{deadline}"));
            shard.insert_field(deadline, "hash", &format!("field-{deadline}"));
        }
        assert_eq!(shard.keys.len(), 1);
        assert_eq!(shard.fields.len(), 1);
        assert!(shard.take_due(1_999).is_empty());

        let mut keys = 0;
        let mut fields = 0;
        loop {
            let due = shard.take_due(2_000);
            if due.is_empty() {
                break;
            }
            assert!(due.keys.len() <= BATCH);
            assert!(due.fields.len() <= BATCH);
            keys += due.keys.len();
            fields += due.fields.len();
        }
        assert_eq!(keys, 1_000);
        assert_eq!(fields, 1_000);
    }

    #[test]
    fn rounded_deadlines_support_the_full_millisecond_range() {
        for deadline in [
            i64::MIN,
            -1_001,
            -1_000,
            -999,
            -1,
            0,
            1,
            999,
            1_000,
            i64::MAX,
        ] {
            let boundary = i128::from(expiry_second(deadline)) * 1_000;
            let delay = boundary - i128::from(deadline);
            assert!((0..1_000).contains(&delay));
        }
    }

    #[test]
    fn removal_is_exact_and_ignores_what_the_sweep_already_took() {
        let index = ExpiryIndex::new();
        index.add_key("key", Some(10));
        index.remove_key("key", Some(10));
        index.remove_key("key", Some(10));
        for shard in index.shards() {
            assert!(shard.lock().unwrap().take_due(10).is_empty());
        }

        index.add_field("hash", "field", Some(20));
        index.remove_field("hash", "field", Some(20));
        for shard in index.shards() {
            assert!(shard.lock().unwrap().take_due(20).fields.is_empty());
        }
    }

    #[test]
    fn a_deadline_shared_by_many_keys_is_taken_in_batches() {
        let index = ExpiryIndex::new();
        // Many keys share one deadline, so one BTreeMap bucket holds them
        // all; the sweep must still take them out in bounded batches.
        for number in 0..(BATCH * 2 + 3) {
            index.add_key("shared", Some(1_000));
            index.add_key(&format!("shared-{number}"), Some(1_000));
        }
        let mut taken = 0;
        for shard in index.shards() {
            loop {
                let due = shard.lock().unwrap().take_due(1_000);
                if due.is_empty() {
                    break;
                }
                assert!(due.keys.len() <= BATCH);
                taken += due.keys.len();
            }
        }
        // "shared" and every "shared-N" share the single bucket.
        assert_eq!(taken, BATCH * 2 + 4);
    }
}
