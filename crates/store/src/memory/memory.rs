use super::capacity::Capacity;
use super::config::MemoryStoreConfig;
use super::expiry::ExpiryIndex;
use super::now_millis;
use super::stats::{
    AtomicOperationStats, MemoryEfficiencyStats, MemoryStorePerformanceMetrics, StorageStats,
};
use crate::error::{StoreError, StoreResult};
use crate::store::{AtomicStore, DeserializeValue, SerializeValue, Store};
use crate::transaction::{Requirement, Transaction, Write};
use async_trait::async_trait;
use dashmap::DashMap;
use dashmap::mapref::entry::Entry as DashEntry;
use portable_atomic::AtomicI64;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

pub type Data = Arc<[u8]>;
pub type HashFields = DashMap<String, (Data, Option<i64>)>;

/// The test latch fails an operation on a latched key before it touches the
/// store; shipped builds resolve it to nothing.
#[cfg(feature = "test-support")]
fn check_fault(key: &str) -> StoreResult<()> {
    super::faults::check(key)
}

#[cfg(not(feature = "test-support"))]
#[inline]
fn check_fault(_key: &str) -> StoreResult<()> {
    Ok(())
}

#[derive(Debug, Clone)]
pub enum StoreValue {
    Simple(Data, Option<i64>),
    Hash(HashFields, Option<i64>),
    AtomicI64(Arc<AtomicI64>, Option<i64>),
}

/// Shards of a hash value. A write to a hash already holds its key's slot in
/// the outer map, so more shards would only add memory: each is a lock padded
/// to a cache line.
const HASH_SHARDS: usize = 2;
const HASH_SHARD_BYTES: usize = 128;
/// Reference counts in front of an `Arc` allocation.
const ARC_HEADER_BYTES: usize = 2 * std::mem::size_of::<usize>();

/// An empty hash value.
pub(crate) fn new_hash() -> HashFields {
    DashMap::with_shard_amount(HASH_SHARDS)
}

/// Estimated bytes one entry holds: its slot in the map, the key and the
/// value's allocations. Allocator and table overhead are left out; the
/// estimate bounds memory, it does not account for it exactly.
fn entry_size(key: &str, value: &StoreValue) -> usize {
    slot_size(key)
        + match value {
            StoreValue::Simple(data, _) => ARC_HEADER_BYTES + data.len(),
            StoreValue::AtomicI64(..) => ARC_HEADER_BYTES + std::mem::size_of::<AtomicI64>(),
            StoreValue::Hash(fields, _) => {
                HASH_SHARDS * HASH_SHARD_BYTES
                    + fields
                        .iter()
                        .map(|field| field_size(field.key(), &field.value().0))
                        .sum::<usize>()
            }
        }
}

/// Estimated bytes of a key's slot in the map, before its value.
fn slot_size(key: &str) -> usize {
    std::mem::size_of::<(String, StoreValue)>() + key.len()
}

/// Estimated bytes one hash field adds.
fn field_size(field: &str, data: &Data) -> usize {
    std::mem::size_of::<(String, (Data, Option<i64>))>()
        + field.len()
        + ARC_HEADER_BYTES
        + data.len()
}

pub struct MemoryStore {
    pub(crate) data: Arc<DashMap<String, StoreValue>>,
    pub(crate) stats: Arc<AtomicOperationStats>,
    config: MemoryStoreConfig,
    capacity: Arc<Capacity>,
    /// Deadlines the writes recorded, so the sweep visits only expired entries.
    expiry: Arc<ExpiryIndex>,
    /// Held while a transaction checks and writes its keys.
    transactions: Arc<Mutex<()>>,
}

impl Clone for MemoryStore {
    fn clone(&self) -> Self {
        MemoryStore {
            data: Arc::clone(&self.data),
            stats: Arc::clone(&self.stats),
            config: self.config.clone(),
            capacity: Arc::clone(&self.capacity),
            expiry: Arc::clone(&self.expiry),
            transactions: Arc::clone(&self.transactions),
        }
    }
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::with_config(MemoryStoreConfig::default())
    }
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryStore {
    pub fn with_config(config: MemoryStoreConfig) -> Self {
        let data = if config.initial_capacity > 0 {
            Arc::new(DashMap::with_capacity(config.initial_capacity))
        } else {
            Arc::new(DashMap::new())
        };

        Self {
            data,
            stats: Arc::new(AtomicOperationStats::default()),
            capacity: Arc::new(Capacity::new(config.max_memory_usage)),
            expiry: Arc::new(ExpiryIndex::new()),
            config,
            transactions: Arc::default(),
        }
    }

    pub fn get_config(&self) -> &MemoryStoreConfig {
        &self.config
    }

    /// Replace this store's contents with the contents of `other` and reset
    /// operational stats. Intended for restoring a snapshot into an already
    /// initialized (e.g. global) store.
    ///
    /// A restored snapshot is never truncated: if it exceeds the memory limit,
    /// the store creates nothing until expiry frees room.
    pub fn absorb(&self, other: &MemoryStore) {
        self.data.clear();
        for entry in other.data.iter() {
            self.data.insert(entry.key().clone(), entry.value().clone());
        }
        self.rebuild_expiry_index();
        self.capacity.reset(other.measured_usage());
        self.reset_stats();
        self.sweep();
    }

    /// Get cached current time to reduce syscalls.
    fn get_cached_now(&self) -> i64 {
        if !self.config.enable_time_caching {
            return now_millis();
        }

        thread_local! {
            static CACHED_TIME: std::cell::Cell<Option<(i64, std::time::Instant)>> = const { std::cell::Cell::new(None) };
        }

        CACHED_TIME.with(|cached| {
            let now_instant = std::time::Instant::now();
            match cached.get() {
                Some((cached_millis, cached_instant))
                    if now_instant.duration_since(cached_instant)
                        < std::time::Duration::from_millis(50) =>
                {
                    cached_millis
                }
                _ => {
                    let now = now_millis();
                    cached.set(Some((now, now_instant)));
                    now
                }
            }
        })
    }

    /// Compute an absolute expiration from a TTL in seconds.
    ///
    /// Out-of-range TTLs saturate to the far future instead of wrapping
    /// negative.
    #[inline]
    fn expiration_from_ttl(&self, ttl: Option<u64>) -> Option<i64> {
        ttl.map(|seconds| {
            i64::try_from(seconds)
                .ok()
                .and_then(|seconds| seconds.checked_mul(1000))
                .and_then(|millis| self.get_cached_now().checked_add(millis))
                .unwrap_or(i64::MAX)
        })
    }

    #[inline]
    fn wrong_type_error(&self) -> StoreError {
        StoreError::TypeMismatch(
            "WRONGTYPE Operation against a key holding the wrong kind of value".to_string(),
        )
    }

    /// Writes `value` under `key`, replacing any value; a new key needs room.
    fn insert(&self, key: &str, value: StoreValue) -> StoreResult<()> {
        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(entry) => {
                self.capacity.admit(key, entry_size(key, &value))?;
                self.index_add_value(key, &value);
                let guard = entry.insert(value);
                drop(guard);
            }
            DashEntry::Occupied(mut entry) => {
                let added = entry_size(key, &value);
                let removed = entry_size(key, entry.get());
                self.index_remove_value(key, entry.get());
                *entry.get_mut() = value;
                self.index_add_value(key, entry.get());
                self.capacity.grow(added);
                self.capacity.credit(removed);
            }
        }
        Ok(())
    }

    /// The entry of a counter, created at zero when absent and room allows.
    fn counter(
        &self,
        key: &str,
    ) -> StoreResult<dashmap::mapref::one::RefMut<'_, String, StoreValue>> {
        match self.data.entry(key.to_string()) {
            DashEntry::Occupied(entry) => Ok(entry.into_ref()),
            DashEntry::Vacant(entry) => {
                let value = StoreValue::AtomicI64(Arc::new(AtomicI64::new(0)), None);
                self.capacity.admit(key, entry_size(key, &value))?;
                Ok(entry.insert(value))
            }
        }
    }

    #[inline]
    fn is_expired_at(&self, exp: &Option<i64>, now: i64) -> bool {
        exp.is_some_and(|date| now > date)
    }

    #[inline]
    fn store_value_is_expired_at(&self, value: &StoreValue, now: i64) -> bool {
        match value {
            StoreValue::Simple(_, exp) => self.is_expired_at(exp, now),
            StoreValue::Hash(_, exp) => self.is_expired_at(exp, now),
            StoreValue::AtomicI64(_, exp) => self.is_expired_at(exp, now),
        }
    }

    /// Records the deadlines of a whole value in the sweep index. The caller
    /// holds the value's entry lock, so the index never observes a deadline
    /// that the map does not hold.
    fn index_add_value(&self, key: &str, value: &StoreValue) {
        match value {
            StoreValue::Simple(_, expiration) | StoreValue::AtomicI64(_, expiration) => {
                self.expiry.add_key(key, *expiration);
            }
            StoreValue::Hash(fields, expiration) => {
                let fields: Vec<(String, Option<i64>)> = fields
                    .iter()
                    .map(|field| (field.key().clone(), field.value().1))
                    .collect();
                self.expiry
                    .add_entries(key, *expiration, fields.into_iter());
            }
        }
    }

    /// Removes a whole value's deadlines from the sweep index.
    fn index_remove_value(&self, key: &str, value: &StoreValue) {
        match value {
            StoreValue::Simple(_, expiration) | StoreValue::AtomicI64(_, expiration) => {
                self.expiry.remove_key(key, *expiration);
            }
            StoreValue::Hash(fields, expiration) => {
                let fields: Vec<(String, Option<i64>)> = fields
                    .iter()
                    .map(|field| (field.key().clone(), field.value().1))
                    .collect();
                self.expiry
                    .remove_entries(key, *expiration, fields.into_iter());
            }
        }
    }

    /// Moves a key-level deadline in the index without touching its fields.
    fn reindex_key(&self, key: &str, old: Option<i64>, new: Option<i64>) {
        if old == new {
            return;
        }
        self.expiry.remove_key(key, old);
        self.expiry.add_key(key, new);
    }

    /// Replaces a whole entry and its indexed deadlines under one key lock.
    /// Returns the bytes the capacity should add and remove; the caller
    /// settles them (a transaction reserves its batch before applying).
    fn write_value_raw(&self, key: &str, value: StoreValue) -> (usize, usize) {
        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(entry) => {
                let added = entry_size(key, &value);
                self.index_add_value(key, &value);
                let guard = entry.insert(value);
                drop(guard);
                (added, 0)
            }
            DashEntry::Occupied(mut entry) => {
                let added = entry_size(key, &value);
                let removed = entry_size(key, entry.get());
                self.index_remove_value(key, entry.get());
                *entry.get_mut() = value;
                self.index_add_value(key, entry.get());
                (added, removed)
            }
        }
    }

    /// Removes `key` when it is still expired at `now`, crediting its bytes and
    /// clearing its deadlines while its slot is locked.
    #[inline]
    fn remove_key_if_expired_at(&self, key: &str, now: i64) -> bool {
        let DashEntry::Occupied(entry) = self.data.entry(key.to_string()) else {
            return false;
        };
        if !self.store_value_is_expired_at(entry.get(), now) {
            return false;
        }
        self.index_remove_value(key, entry.get());
        let value = entry.remove();
        self.capacity.credit(entry_size(key, &value));
        true
    }

    /// Removes `field` from `hash` while it is still expired at `now`,
    /// crediting its bytes. The caller holds no guard on that field.
    #[inline]
    fn remove_field_if_expired_at(
        &self,
        key: &str,
        hash: &HashFields,
        field: &str,
        now: i64,
    ) -> bool {
        let DashEntry::Occupied(entry) = hash.entry(field.to_string()) else {
            return false;
        };
        let expiration = entry.get().1;
        if !self.is_expired_at(&expiration, now) {
            return false;
        }
        self.expiry.remove_field(key, field, expiration);
        let (data, _) = entry.remove();
        self.capacity.credit(field_size(field, &data));
        if hash.is_empty() {
            // The sweep drops an emptied hash on its next batch; the read paths
            // cannot remove the outer key while they hold its read guard.
            self.expiry.add_empty_hash(key);
        }
        true
    }

    /// Drops a hash whose last field is gone. The outer key lock decides
    /// whether a writer added a field in the meantime.
    fn remove_if_empty_hash(&self, key: &str) -> bool {
        let DashEntry::Occupied(entry) = self.data.entry(key.to_string()) else {
            return false;
        };
        if !matches!(entry.get(), StoreValue::Hash(fields, _) if fields.is_empty()) {
            return false;
        }
        self.index_remove_value(key, entry.get());
        let value = entry.remove();
        self.capacity.credit(entry_size(key, &value));
        true
    }

    /// The bytes the store counts for every live and expired entry, recomputed
    /// from the map. Only restore and diagnostics use it: the sweep relies on
    /// the estimate the writes maintain.
    fn measured_usage(&self) -> usize {
        self.data
            .iter()
            .map(|entry| entry_size(entry.key(), entry.value()))
            .sum()
    }

    /// Replaces the estimate with a fresh measurement. Restore paths that
    /// insert entries directly call it once they are done.
    pub(super) fn refresh_capacity(&self) {
        self.capacity.reset(self.measured_usage());
    }

    /// Rebuilds the expiration index from the map. Restore paths insert the
    /// snapshot directly, so they call this once they are done; hashes the
    /// snapshot left empty are queued for the sweep like an `hdel` result.
    pub(super) fn rebuild_expiry_index(&self) {
        self.expiry.clear();
        for entry in self.data.iter() {
            self.index_add_value(entry.key(), entry.value());
            if matches!(entry.value(), StoreValue::Hash(fields, _) if fields.is_empty()) {
                self.expiry.add_empty_hash(entry.key());
            }
        }
    }

    pub fn is_expired(&self, exp: &Option<i64>) -> bool {
        self.is_expired_at(exp, self.get_cached_now())
    }

    /// Remove `key` if still expired at `now`, updating cleanup stats.
    /// The caller must not hold a guard for `key` (would deadlock the shard).
    fn remove_expired_key(&self, key: &str, now: i64) {
        if self.remove_key_if_expired_at(key, now) {
            self.stats
                .expired_entries_cleaned
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Check whether a key exists and is not expired, removing it when expired.
    /// Only takes a shard write lock when an expired entry actually needs removal.
    fn key_exists_unexpired(&self, key: &str) -> bool {
        if let Some(entry) = self.data.get(key) {
            let now = self.get_cached_now();
            if self.store_value_is_expired_at(entry.value(), now) {
                drop(entry);
                self.remove_expired_key(key, now);
                return false;
            }
            true
        } else {
            false
        }
    }

    /// Atomically get a value if it exists and is not expired
    fn get_if_not_expired<T: DeserializeValue>(&self, key: &str) -> StoreResult<Option<T>> {
        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Simple(value, exp) => {
                    // Atomic check and access
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry); // Release read lock
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }

                    self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
                    let deserialized = self.deserialize(value)?;
                    Ok(Some(deserialized))
                }
                other => {
                    // Expired key of another type behaves as missing (Redis
                    // semantics); only a live value is a type error.
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }
                    self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                    Err(self.wrong_type_error())
                }
            }
        } else {
            self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }
    }

    pub fn get_storage_stats(&self) -> StorageStats {
        let mut total_keys = 0;
        let mut simple_keys = 0;
        let mut hash_keys = 0;
        let mut total_hash_fields = 0;

        for entry in self.data.iter() {
            total_keys += 1;
            let value = entry.value();

            match value {
                StoreValue::Simple(_, _) => {
                    simple_keys += 1;
                }
                StoreValue::Hash(hash_map, _) => {
                    hash_keys += 1;
                    total_hash_fields += hash_map.len();
                }
                StoreValue::AtomicI64(_, _) => {
                    // Count AtomicI64 as simple key for stats purposes
                    simple_keys += 1;
                }
            }
        }

        StorageStats {
            total_keys,
            simple_keys,
            hash_keys,
            total_hash_fields,
            estimated_memory_bytes: self.capacity.used(),
            operations: self.stats.to_operation_stats(),
        }
    }

    pub fn reset_stats(&self) {
        // Use SeqCst for consistency when resetting stats
        self.stats.gets.store(0, Ordering::SeqCst);
        self.stats.sets.store(0, Ordering::SeqCst);
        self.stats.deletes.store(0, Ordering::SeqCst);
        self.stats.exists_checks.store(0, Ordering::SeqCst);
        self.stats.hash_gets.store(0, Ordering::SeqCst);
        self.stats.hash_sets.store(0, Ordering::SeqCst);
        self.stats.hash_deletes.store(0, Ordering::SeqCst);
        self.stats.hash_exists_checks.store(0, Ordering::SeqCst);
        self.stats.hash_getalls.store(0, Ordering::SeqCst);
        self.stats.hash_keys_calls.store(0, Ordering::SeqCst);
        self.stats.hash_vals_calls.store(0, Ordering::SeqCst);
        self.stats.hash_len_calls.store(0, Ordering::SeqCst);
        self.stats.cache_hits.store(0, Ordering::SeqCst);
        self.stats.cache_misses.store(0, Ordering::SeqCst);
        self.stats
            .expired_entries_cleaned
            .store(0, Ordering::SeqCst);
    }

    pub fn get_memory_usage_bytes(&self) -> usize {
        self.capacity.used()
    }

    pub fn get_total_keys(&self) -> usize {
        self.data.len()
    }

    /// When `key` expires, for diagnostics and tests. `None` for a missing key
    /// or one stored without a deadline.
    pub fn expiry(&self, key: &str) -> Option<i64> {
        let now = self.get_cached_now();
        let expiration = match self.data.get(key)?.value() {
            StoreValue::Simple(_, expiration)
            | StoreValue::Hash(_, expiration)
            | StoreValue::AtomicI64(_, expiration) => *expiration,
        };
        expiration.filter(|expiration| *expiration > now)
    }

    pub fn get_cache_hit_ratio(&self) -> f64 {
        let hits = self.stats.cache_hits.load(Ordering::Relaxed);
        let misses = self.stats.cache_misses.load(Ordering::Relaxed);
        let total = hits + misses;
        if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        }
    }

    /// Returns a monotonic approximation of persistence-relevant mutations.
    /// This is intentionally conservative: some no-op writes may still advance it.
    pub fn persistence_revision(&self) -> u64 {
        self.stats.sets.load(Ordering::Relaxed)
            + self.stats.deletes.load(Ordering::Relaxed)
            + self.stats.hash_sets.load(Ordering::Relaxed)
            + self.stats.hash_deletes.load(Ordering::Relaxed)
            + self.stats.expired_entries_cleaned.load(Ordering::Relaxed)
    }

    fn serialize<T: SerializeValue>(&self, value: &T) -> StoreResult<Vec<u8>> {
        rmp_serde::to_vec(value).map_err(|e| {
            StoreError::SerializationFailed(format!("Failed to serialize value: {}", e))
        })
    }

    fn deserialize<T: DeserializeValue>(&self, data: &[u8]) -> StoreResult<T> {
        rmp_serde::from_slice(data).map_err(|e| {
            StoreError::DeserializationFailed(format!("Failed to deserialize value: {}", e))
        })
    }

    fn holds(&self, requirement: &Requirement, now: i64) -> StoreResult<bool> {
        let Some(entry) = self.data.get(requirement.key()) else {
            return Ok(matches!(requirement, Requirement::Absent(_)));
        };
        if self.store_value_is_expired_at(entry.value(), now) {
            return Ok(matches!(requirement, Requirement::Absent(_)));
        }
        match (requirement, entry.value()) {
            (Requirement::Absent(_), _) => Ok(false),
            (Requirement::Exists(_), _) => Ok(true),
            (Requirement::Equals(_, expected), StoreValue::Simple(current, _)) => {
                Ok(current.as_ref() == expected.as_slice())
            }
            (Requirement::Equals(..), _) => Err(self.wrong_type_error()),
        }
    }

    /// Writes one hash field and its indexed deadline under the hash's key
    /// lock. Returns the bytes added and removed, without settling capacity:
    /// the caller either admitted first or reserves the whole transaction.
    fn write_hash_field_raw(
        &self,
        key: &str,
        field: &str,
        value: &[u8],
        expiration: Option<i64>,
        now: i64,
    ) -> (usize, usize) {
        let data: Data = value.into();
        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(entry) => {
                let hash = new_hash();
                hash.insert(field.to_string(), (data, expiration));
                let value = StoreValue::Hash(hash, None);
                let added = entry_size(key, &value);
                self.index_add_value(key, &value);
                let guard = entry.insert(value);
                drop(guard);
                (added, 0)
            }
            DashEntry::Occupied(mut entry) => {
                if self.store_value_is_expired_at(entry.get(), now) {
                    let hash = new_hash();
                    hash.insert(field.to_string(), (data, expiration));
                    let value = StoreValue::Hash(hash, None);
                    let added = entry_size(key, &value);
                    let removed = entry_size(key, entry.get());
                    self.index_remove_value(key, entry.get());
                    *entry.get_mut() = value;
                    self.index_add_value(key, entry.get());
                    return (added, removed);
                }
                let StoreValue::Hash(fields, _) = entry.get_mut() else {
                    return (0, 0);
                };
                match fields.entry(field.to_string()) {
                    DashEntry::Occupied(mut existing) => {
                        let old_expiration = existing.get().1;
                        self.expiry.remove_field(key, field, old_expiration);
                        let added = field_size(field, &data);
                        let (old, _) = existing.insert((data, expiration));
                        let removed = field_size(field, &old);
                        self.expiry.add_field(key, field, expiration);
                        (added, removed)
                    }
                    DashEntry::Vacant(vacant) => {
                        let added = field_size(field, &data);
                        self.expiry.add_field(key, field, expiration);
                        vacant.insert((data, expiration));
                        (added, 0)
                    }
                }
            }
        }
    }

    /// Applies one transaction write and returns the bytes it actually added
    /// and removed under the entry locks. Capacity is settled by `commit`
    /// after every write lands.
    fn apply(&self, write: &Write, now: i64) -> (usize, usize) {
        match write {
            Write::Set(key, value, ttl) => {
                let expiration = self.expiration_from_ttl(Some(*ttl));
                let settled = self
                    .write_value_raw(key, StoreValue::Simple(value.as_slice().into(), expiration));
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                settled
            }
            Write::Persist(key, value) => {
                let settled =
                    self.write_value_raw(key, StoreValue::Simple(value.as_slice().into(), None));
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                settled
            }
            Write::HashSet(key, field, value, ttl) => {
                let expiration = self.expiration_from_ttl(Some(*ttl));
                let settled = self.write_hash_field_raw(key, field, value, expiration, now);
                self.stats.hash_sets.fetch_add(1, Ordering::Relaxed);
                settled
            }
            Write::Replace(key, value) => {
                let Some(mut entry) = self.data.get_mut(key) else {
                    return (0, 0);
                };
                let StoreValue::Simple(current, _) = entry.value_mut() else {
                    return (0, 0);
                };
                let data: Data = value.as_slice().into();
                let added = ARC_HEADER_BYTES + data.len();
                let removed = ARC_HEADER_BYTES + current.len();
                *current = data;
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                (added, removed)
            }
            Write::Expire(key, ttl) => {
                let Some(mut entry) = self.data.get_mut(key) else {
                    return (0, 0);
                };
                let (StoreValue::Simple(_, expiration)
                | StoreValue::Hash(_, expiration)
                | StoreValue::AtomicI64(_, expiration)) = entry.value_mut();
                if !self.is_expired_at(expiration, now) {
                    let new = self.expiration_from_ttl(Some(*ttl));
                    self.reindex_key(key, *expiration, new);
                    *expiration = new;
                    self.stats.sets.fetch_add(1, Ordering::Relaxed);
                }
                (0, 0)
            }
            Write::Delete(key) => {
                let DashEntry::Occupied(entry) = self.data.entry(key.to_string()) else {
                    return (0, 0);
                };
                let removed = entry_size(key, entry.get());
                self.index_remove_value(key, entry.get());
                let _ = entry.remove();
                self.stats.deletes.fetch_add(1, Ordering::Relaxed);
                (0, removed)
            }
        }
    }
}

#[async_trait]
impl Store for MemoryStore {
    async fn ping(&self) -> StoreResult<()> {
        Ok(())
    }

    async fn get<T: DeserializeValue>(&self, key: &str) -> StoreResult<Option<T>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.gets.fetch_add(1, Ordering::Relaxed);
        self.get_if_not_expired(key)
    }

    async fn get_unless<T: DeserializeValue>(
        &self,
        key: &str,
        absent_key: &str,
    ) -> StoreResult<Option<T>> {
        check_fault(key)?;
        check_fault(absent_key)?;
        if key.trim().is_empty()
            || absent_key.trim().is_empty()
            || crate::keys::slot(key) != crate::keys::slot(absent_key)
        {
            return Err(StoreError::InvalidInput(
                "Read keys must share a nonempty hash tag".into(),
            ));
        }
        let _reading = self
            .transactions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.stats.exists_checks.fetch_add(1, Ordering::Relaxed);
        if self.key_exists_unexpired(absent_key) {
            return Ok(None);
        }
        self.stats.gets.fetch_add(1, Ordering::Relaxed);
        self.get_if_not_expired(key)
    }

    async fn take<T: DeserializeValue>(&self, key: &str) -> StoreResult<Option<T>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        let DashEntry::Occupied(entry) = self.data.entry(key.to_string()) else {
            return Ok(None);
        };
        if self.store_value_is_expired_at(entry.get(), self.get_cached_now()) {
            self.index_remove_value(key, entry.get());
            let removed = entry.remove();
            self.capacity.credit(entry_size(key, &removed));
            self.stats
                .expired_entries_cleaned
                .fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        if !matches!(entry.get(), StoreValue::Simple(..)) {
            return Err(self.wrong_type_error());
        }

        self.index_remove_value(key, entry.get());
        let removed = entry.remove();
        self.capacity.credit(entry_size(key, &removed));
        let StoreValue::Simple(data, _) = removed else {
            unreachable!("entry type checked under the same lock");
        };
        self.stats.deletes.fetch_add(1, Ordering::Relaxed);
        self.deserialize(&data).map(Some)
    }

    async fn set<T: SerializeValue>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<()> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let data: Data = self.serialize(value)?.into();
        let exp = self.expiration_from_ttl(ttl);
        self.insert(key, StoreValue::Simple(data, exp))?;
        self.stats.sets.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn set_if_absent<T: SerializeValue>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let data: Data = self.serialize(value)?.into();
        let exp = self.expiration_from_ttl(ttl);
        let new_value = StoreValue::Simple(data, exp);

        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(entry) => {
                self.capacity.admit(key, entry_size(key, &new_value))?;
                self.index_add_value(key, &new_value);
                let guard = entry.insert(new_value);
                drop(guard);
            }
            DashEntry::Occupied(mut entry) => {
                if !self.store_value_is_expired_at(entry.get(), self.get_cached_now()) {
                    return Ok(false);
                }
                let added = entry_size(key, &new_value);
                let removed = entry_size(key, entry.get());
                self.index_remove_value(key, entry.get());
                *entry.get_mut() = new_value;
                self.index_add_value(key, entry.get());
                self.capacity.grow(added);
                self.capacity.credit(removed);
                self.stats
                    .expired_entries_cleaned
                    .fetch_add(1, Ordering::Relaxed);
            }
        }

        self.stats.sets.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    async fn delete(&self, key: &str) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.deletes.fetch_add(1, Ordering::Relaxed);
        let DashEntry::Occupied(entry) = self.data.entry(key.to_string()) else {
            return Ok(false);
        };
        let removed = entry_size(key, entry.get());
        self.index_remove_value(key, entry.get());
        let _ = entry.remove();
        self.capacity.credit(removed);
        Ok(true)
    }

    async fn exists(&self, key: &str) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.exists_checks.fetch_add(1, Ordering::Relaxed);

        Ok(self.key_exists_unexpired(key))
    }

    async fn hset<T: SerializeValue>(
        &self,
        key: &str,
        field: &str,
        value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Field cannot be empty".to_string(),
            ));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        self.stats.hash_sets.fetch_add(1, Ordering::Relaxed);

        let serialized_value: Data = self.serialize(value)?.into();
        let field_exp = self.expiration_from_ttl(ttl);

        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(entry) => {
                let hash = new_hash();
                hash.insert(field.to_string(), (serialized_value, field_exp));
                let value = StoreValue::Hash(hash, None);
                self.capacity.admit(key, entry_size(key, &value))?;
                self.index_add_value(key, &value);
                let guard = entry.insert(value);
                drop(guard);
                Ok(true)
            }
            DashEntry::Occupied(mut entry) => {
                let value = entry.get_mut();
                match value {
                    StoreValue::Hash(hash, exp) => {
                        if self.is_expired_at(exp, self.get_cached_now()) {
                            let hash = new_hash();
                            hash.insert(field.to_string(), (serialized_value, field_exp));
                            let replacement = StoreValue::Hash(hash, None);
                            self.index_remove_value(key, value);
                            self.capacity.grow(entry_size(key, &replacement));
                            let replaced = std::mem::replace(value, replacement);
                            self.index_add_value(key, value);
                            self.capacity.credit(entry_size(key, &replaced));
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                            return Ok(true);
                        }

                        match hash.entry(field.to_string()) {
                            DashEntry::Occupied(mut existing) => {
                                self.expiry.remove_field(key, field, existing.get().1);
                                self.capacity.grow(field_size(field, &serialized_value));
                                let (replaced, _) = existing.insert((serialized_value, field_exp));
                                self.expiry.add_field(key, field, field_exp);
                                self.capacity.credit(field_size(field, &replaced));
                                Ok(false)
                            }
                            DashEntry::Vacant(vacant) => {
                                self.capacity
                                    .admit(key, field_size(field, &serialized_value))?;
                                self.expiry.add_field(key, field, field_exp);
                                vacant.insert((serialized_value, field_exp));
                                Ok(true)
                            }
                        }
                    }
                    StoreValue::Simple(_, _) | StoreValue::AtomicI64(_, _) => {
                        Err(self.wrong_type_error())
                    }
                }
            }
        }
    }

    async fn hget<T: DeserializeValue>(&self, key: &str, field: &str) -> StoreResult<Option<T>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Field cannot be empty".to_string(),
            ));
        }

        self.stats.hash_gets.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }

                    if let Some(field_entry) = hash_map.get(field) {
                        let (value, field_exp) = field_entry.value();
                        if self.is_expired_at(field_exp, now) {
                            drop(field_entry);
                            if self.remove_field_if_expired_at(key, hash_map, field, now) {
                                self.stats
                                    .expired_entries_cleaned
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                            return Ok(None);
                        }

                        self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
                        let deserialized = self.deserialize(value)?;
                        Ok(Some(deserialized))
                    } else {
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        Ok(None)
                    }
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }
                    self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                    Err(self.wrong_type_error())
                }
            }
        } else {
            self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }
    }

    async fn hdel(&self, key: &str, field: &str) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Field cannot be empty".to_string(),
            ));
        }

        self.stats.hash_deletes.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(false);
                    }
                    let removed = hash_map.remove(field).is_some_and(|(field, (data, exp))| {
                        self.expiry.remove_field(key, &field, exp);
                        self.capacity.credit(field_size(&field, &data));
                        true
                    });
                    if hash_map.is_empty() {
                        self.expiry.add_empty_hash(key);
                    }
                    Ok(removed)
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        return Ok(false);
                    }
                    Err(self.wrong_type_error())
                }
            }
        } else {
            Ok(false)
        }
    }

    async fn hgetall<T: DeserializeValue>(&self, key: &str) -> StoreResult<HashMap<String, T>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.hash_getalls.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(HashMap::new());
                    }

                    // Pre-allocate HashMap with estimated capacity for better performance
                    let mut result = if self.config.enable_preallocation {
                        HashMap::with_capacity(hash_map.len())
                    } else {
                        HashMap::new()
                    };

                    // Collect expired fields to remove them atomically
                    let mut expired_fields = Vec::new();

                    for entry in hash_map.iter() {
                        let (field, (value, field_exp)) = entry.pair();
                        if field_exp.is_some_and(|exp| exp <= now) {
                            expired_fields.push(field.clone());
                        } else {
                            let deserialized = self.deserialize(value)?;
                            result.insert(field.clone(), deserialized);
                        }
                    }

                    // Remove expired fields
                    for field in expired_fields {
                        if self.remove_field_if_expired_at(key, hash_map, &field, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    Ok(result)
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        return Ok(HashMap::new());
                    }
                    Err(self.wrong_type_error())
                }
            }
        } else {
            Ok(HashMap::new())
        }
    }

    async fn hexists(&self, key: &str, field: &str) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Field cannot be empty".to_string(),
            ));
        }

        self.stats
            .hash_exists_checks
            .fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(false);
                    }

                    if let Some(field_entry) = hash_map.get(field) {
                        let (_, field_exp) = field_entry.value();
                        if self.is_expired_at(field_exp, now) {
                            drop(field_entry);
                            if self.remove_field_if_expired_at(key, hash_map, field, now) {
                                self.stats
                                    .expired_entries_cleaned
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            Ok(false)
                        } else {
                            Ok(true)
                        }
                    } else {
                        Ok(false)
                    }
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        return Ok(false);
                    }
                    Err(self.wrong_type_error())
                }
            }
        } else {
            Ok(false)
        }
    }

    async fn hkeys(&self, key: &str) -> StoreResult<Vec<String>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.hash_keys_calls.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(Vec::new());
                    }
                    let mut keys = Vec::new();
                    let mut expired_fields = Vec::new();

                    for entry in hash_map.iter() {
                        let (field, (_, field_exp)) = entry.pair();
                        if field_exp.is_some_and(|exp| exp <= now) {
                            expired_fields.push(field.clone());
                        } else {
                            keys.push(field.clone());
                        }
                    }

                    // Remove expired fields
                    for field in expired_fields {
                        if self.remove_field_if_expired_at(key, hash_map, &field, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    Ok(keys)
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        return Ok(Vec::new());
                    }
                    Err(self.wrong_type_error())
                }
            }
        } else {
            Ok(Vec::new())
        }
    }

    async fn hvals<T: DeserializeValue>(&self, key: &str) -> StoreResult<Vec<T>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.hash_vals_calls.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(Vec::new());
                    }
                    let mut values = Vec::new();
                    let mut expired_fields = Vec::new();

                    for entry in hash_map.iter() {
                        let (field, (value, field_exp)) = entry.pair();
                        if field_exp.is_some_and(|exp| exp <= now) {
                            expired_fields.push(field.clone());
                        } else {
                            let deserialized = self.deserialize(value)?;
                            values.push(deserialized);
                        }
                    }

                    // Remove expired fields
                    for field in expired_fields {
                        if self.remove_field_if_expired_at(key, hash_map, &field, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    Ok(values)
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        return Ok(Vec::new());
                    }
                    Err(self.wrong_type_error())
                }
            }
        } else {
            Ok(Vec::new())
        }
    }

    async fn hlen(&self, key: &str) -> StoreResult<usize> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.hash_len_calls.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::Hash(hash_map, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(0);
                    }

                    // Clean expired fields and count valid ones
                    let mut valid_count = 0;
                    let mut expired_fields = Vec::new();

                    for entry in hash_map.iter() {
                        let (field, (_, field_exp)) = entry.pair();
                        if field_exp.is_some_and(|exp| exp <= now) {
                            expired_fields.push(field.clone());
                        } else {
                            valid_count += 1;
                        }
                    }

                    // Remove expired fields
                    for field in expired_fields {
                        if self.remove_field_if_expired_at(key, hash_map, &field, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    Ok(valid_count)
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        return Ok(0);
                    }
                    Err(self.wrong_type_error())
                }
            }
        } else {
            Ok(0)
        }
    }

    /// Compare and swap operation for atomic updates
    async fn compare_and_swap<T: SerializeValue>(
        &self,
        key: &str,
        expected: &T,
        new_value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let expected_str = self.serialize(expected)?;
        let new_str: Data = self.serialize(new_value)?.into();

        let exp = self.expiration_from_ttl(ttl);

        if let Some(mut entry) = self.data.get_mut(key) {
            match entry.value_mut() {
                StoreValue::Simple(current, current_exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(current_exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(false);
                    }

                    if current.as_ref() == expected_str.as_slice() {
                        let old_exp = *current_exp;
                        self.capacity.grow(ARC_HEADER_BYTES + new_str.len());
                        let replaced = std::mem::replace(current, new_str);
                        self.capacity.credit(ARC_HEADER_BYTES + replaced.len());
                        *current_exp = exp;
                        self.reindex_key(key, old_exp, exp);
                        self.stats.sets.fetch_add(1, Ordering::Relaxed);
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                }
                _ => Err(self.wrong_type_error()),
            }
        } else {
            Ok(false)
        }
    }

    async fn commit(&self, transaction: &Transaction) -> StoreResult<bool> {
        transaction.validate()?;
        for key in transaction
            .requirements
            .iter()
            .map(Requirement::key)
            .chain(transaction.writes.iter().map(Write::key))
        {
            check_fault(key)?;
        }
        let _applying = self
            .transactions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = self.get_cached_now();
        for requirement in &transaction.requirements {
            if !self.holds(requirement, now)? {
                return Ok(false);
            }
        }
        for write in &transaction.writes {
            if let Write::HashSet(key, ..) = write
                && let Some(entry) = self.data.get(key)
                && !self.store_value_is_expired_at(entry.value(), now)
                && !matches!(entry.value(), StoreValue::Hash(..))
            {
                return Err(self.wrong_type_error());
            }
        }
        // The writes are accounted as they will apply, in one pass: bytes a
        // write creates are admitted together (one tag per transaction, so a
        // refused transaction writes nothing), growth of an existing entry is
        // always allowed, and replaced or deleted bytes are credited after the
        // writes land. The transient estimate only ever runs ahead of the map.
        #[derive(Default)]
        struct Projected {
            /// Bytes the capacity counts for the whole entry.
            bytes: usize,
            /// Accounted bytes per field when the entry holds a live hash.
            hash: Option<HashMap<String, usize>>,
            /// Whether the map held this key before the transaction wrote it.
            in_map: bool,
            /// Whether an earlier write of this transaction created the entry.
            created: bool,
        }

        let mut projected: HashMap<&str, Projected> = HashMap::new();
        let mut admitted = 0usize;
        let mut admitted_key = None;
        let mut grown = 0usize;
        for write in &transaction.writes {
            let key = write.key();
            let entry = projected
                .entry(key)
                .or_insert_with(|| match self.data.get(key) {
                    Some(entry) => Projected {
                        bytes: entry_size(entry.key(), entry.value()),
                        hash: match entry.value() {
                            StoreValue::Hash(fields, _)
                                if !self.store_value_is_expired_at(entry.value(), now) =>
                            {
                                Some(
                                    fields
                                        .iter()
                                        .map(|field| {
                                            (
                                                field.key().clone(),
                                                field_size(field.key(), &field.value().0),
                                            )
                                        })
                                        .collect(),
                                )
                            }
                            _ => None,
                        },
                        in_map: true,
                        created: false,
                    },
                    None => Projected::default(),
                });
            match write {
                Write::Set(key, value, _) | Write::Persist(key, value) => {
                    let new = slot_size(key) + ARC_HEADER_BYTES + value.len();
                    if entry.in_map || entry.created {
                        grown += new;
                    } else {
                        admitted += new;
                        admitted_key.get_or_insert(key);
                        entry.created = true;
                    }
                    entry.bytes = new;
                    entry.hash = None;
                }
                Write::Replace(key, value) => {
                    let new = slot_size(key) + ARC_HEADER_BYTES + value.len();
                    grown += new;
                    entry.bytes = new;
                    entry.hash = None;
                }
                Write::HashSet(key, field, value, _) => {
                    let bytes = field_size(field, &value.as_slice().into());
                    if let Some(fields) = entry.hash.as_mut() {
                        match fields.insert(field.clone(), bytes) {
                            Some(old) => {
                                grown += bytes;
                                entry.bytes = entry.bytes - old + bytes;
                            }
                            None => {
                                admitted += bytes;
                                admitted_key.get_or_insert(key);
                                entry.bytes += bytes;
                            }
                        }
                    } else {
                        let new = slot_size(key) + HASH_SHARDS * HASH_SHARD_BYTES + bytes;
                        if entry.in_map || entry.created {
                            grown += new;
                        } else {
                            admitted += new;
                            admitted_key.get_or_insert(key);
                            entry.created = true;
                        }
                        entry.bytes = new;
                        entry.hash = Some(HashMap::from([(field.clone(), bytes)]));
                    }
                }
                Write::Expire(..) => {}
                Write::Delete(_) => {
                    *entry = Projected::default();
                }
            }
        }
        // Reserve the bytes the projection says the transaction may create;
        // the projection is only an upper bound. After the writes land, the
        // exact bytes they added and removed settle the estimate, so a
        // concurrent expiry cannot be credited twice.
        let reserved = admitted + grown;
        if admitted > 0 {
            let key = admitted_key.expect("admitted bytes belong to a write");
            self.capacity.admit(key, admitted)?;
        }
        self.capacity.grow(grown);
        let mut added = 0usize;
        let mut removed = 0usize;
        for write in &transaction.writes {
            let (write_added, write_removed) = self.apply(write, now);
            added += write_added;
            removed += write_removed;
        }
        self.capacity.grow(added);
        self.capacity.credit(reserved + removed);
        Ok(true)
    }
}

#[async_trait]
impl AtomicStore for MemoryStore {
    async fn get_i64(&self, key: &str) -> StoreResult<Option<i64>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }

        self.stats.gets.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.data.get(key) {
            match entry.value() {
                StoreValue::AtomicI64(atomic, exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(exp, now) {
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }

                    self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
                    Ok(Some(atomic.load(Ordering::Relaxed)))
                }
                other => {
                    let now = self.get_cached_now();
                    if self.store_value_is_expired_at(other, now) {
                        drop(entry);
                        self.remove_expired_key(key, now);
                        self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }
                    self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
                    Err(self.wrong_type_error())
                }
            }
        } else {
            self.stats.cache_misses.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }
    }

    async fn set_i64(&self, key: &str, value: i64, ttl: Option<u64>) -> StoreResult<()> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let atomic = Arc::new(AtomicI64::new(value));
        let exp = self.expiration_from_ttl(ttl);
        self.insert(key, StoreValue::AtomicI64(atomic, exp))?;
        self.stats.sets.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn incr_i64(&self, key: &str, by: i64, ttl: Option<u64>) -> StoreResult<Option<i64>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let exp = self.expiration_from_ttl(ttl);

        let mut entry = self.counter(key)?;

        match entry.value_mut() {
            StoreValue::AtomicI64(atomic, current_exp) => {
                if self.is_expired(current_exp) {
                    // If expired, reset to 'by' value
                    let old_exp = *current_exp;
                    let new_atomic = Arc::new(AtomicI64::new(by));
                    *entry = StoreValue::AtomicI64(new_atomic.clone(), exp);
                    self.reindex_key(key, old_exp, exp);
                    self.stats
                        .expired_entries_cleaned
                        .fetch_add(1, Ordering::Relaxed);
                    self.stats.sets.fetch_add(1, Ordering::Relaxed);
                    return Ok(Some(by));
                }

                let new_value = atomic.fetch_add(by, Ordering::Relaxed) + by;
                // Update expiration if TTL is provided
                if ttl.is_some() {
                    let old_exp = *current_exp;
                    *current_exp = exp;
                    self.reindex_key(key, old_exp, exp);
                }
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                Ok(Some(new_value))
            }
            _ => Err(self.wrong_type_error()),
        }
    }

    async fn decr_i64(&self, key: &str, by: i64, ttl: Option<u64>) -> StoreResult<Option<i64>> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let exp = self.expiration_from_ttl(ttl);

        let mut entry = self.counter(key)?;

        match entry.value_mut() {
            StoreValue::AtomicI64(atomic, current_exp) => {
                if self.is_expired(current_exp) {
                    // If expired, reset to -by value
                    let old_exp = *current_exp;
                    let new_atomic = Arc::new(AtomicI64::new(-by));
                    *entry = StoreValue::AtomicI64(new_atomic.clone(), exp);
                    self.reindex_key(key, old_exp, exp);
                    self.stats
                        .expired_entries_cleaned
                        .fetch_add(1, Ordering::Relaxed);
                    self.stats.sets.fetch_add(1, Ordering::Relaxed);
                    return Ok(Some(-by));
                }

                let new_value = atomic.fetch_sub(by, Ordering::Relaxed) - by;
                // Update expiration if TTL is provided
                if ttl.is_some() {
                    let old_exp = *current_exp;
                    *current_exp = exp;
                    self.reindex_key(key, old_exp, exp);
                }
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                Ok(Some(new_value))
            }
            _ => Err(self.wrong_type_error()),
        }
    }

    async fn compare_and_swap_i64(
        &self,
        key: &str,
        old: i64,
        new: i64,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let exp = self.expiration_from_ttl(ttl);

        if let Some(mut entry) = self.data.get_mut(key) {
            match entry.value_mut() {
                StoreValue::AtomicI64(atomic, current_exp) => {
                    let now = self.get_cached_now();
                    if self.is_expired_at(current_exp, now) {
                        // Match Redis semantics: expired key behaves as missing key.
                        drop(entry);
                        if self.remove_key_if_expired_at(key, now) {
                            self.stats
                                .expired_entries_cleaned
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(false);
                    }

                    let current_value = atomic.load(Ordering::Relaxed);
                    if current_value == old {
                        atomic.store(new, Ordering::Relaxed);
                        // Update expiration if TTL is provided
                        if ttl.is_some() {
                            let old_exp = *current_exp;
                            *current_exp = exp;
                            self.reindex_key(key, old_exp, exp);
                        }
                        self.stats.sets.fetch_add(1, Ordering::Relaxed);
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                }
                _ => Err(self.wrong_type_error()),
            }
        } else {
            Ok(false)
        }
    }
}

impl MemoryStore {
    pub async fn measure_and_set<T, F>(
        &self,
        key: &str,
        default: T,
        measure_fn: F,
        ttl: Option<u64>,
    ) -> StoreResult<(bool, T)>
    where
        T: SerializeValue + DeserializeValue + Clone,
        F: Fn(T) -> (bool, T) + Send + Sync,
    {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let exp = self.expiration_from_ttl(ttl);
        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(vacant) => {
                let (res, new_value) = measure_fn(default);
                let new_data: Data = self.serialize(&new_value)?.into();
                let value = StoreValue::Simple(new_data, exp);
                self.capacity.admit(key, entry_size(key, &value))?;
                self.index_add_value(key, &value);
                vacant.insert(value);
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                Ok((res, new_value))
            }
            DashEntry::Occupied(mut occupied) => match occupied.get_mut() {
                StoreValue::Simple(current, current_exp) => {
                    if self.is_expired(current_exp) {
                        let (res, new_value) = measure_fn(default.clone());
                        let new_data: Data = self.serialize(&new_value)?.into();
                        let old_exp = *current_exp;
                        self.capacity.grow(ARC_HEADER_BYTES + new_data.len());
                        let replaced = std::mem::replace(current, new_data);
                        self.capacity.credit(ARC_HEADER_BYTES + replaced.len());
                        *current_exp = exp;
                        self.reindex_key(key, old_exp, exp);
                        self.stats
                            .expired_entries_cleaned
                            .fetch_add(1, Ordering::Relaxed);
                        self.stats.sets.fetch_add(1, Ordering::Relaxed);
                        return Ok((res, new_value));
                    }

                    let current_value: T = self.deserialize(current)?;
                    let (res, new_value) = measure_fn(current_value);
                    let new_data: Data = self.serialize(&new_value)?.into();
                    self.capacity.grow(ARC_HEADER_BYTES + new_data.len());
                    let replaced = std::mem::replace(current, new_data);
                    self.capacity.credit(ARC_HEADER_BYTES + replaced.len());
                    if ttl.is_some() {
                        let old_exp = *current_exp;
                        *current_exp = exp;
                        self.reindex_key(key, old_exp, exp);
                    }
                    self.stats.sets.fetch_add(1, Ordering::Relaxed);
                    Ok((res, new_value))
                }
                _ => Err(self.wrong_type_error()),
            },
        }
    }
}

impl MemoryStore {
    pub async fn measure_and_set_i64<F>(
        &self,
        key: &str,
        measure_fn: F,
        ttl: Option<u64>,
    ) -> StoreResult<(bool, i64)>
    where
        F: Fn(i64) -> (bool, i64) + Send + Sync,
    {
        check_fault(key)?;
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let exp = self.expiration_from_ttl(ttl);
        match self.data.entry(key.to_string()) {
            DashEntry::Vacant(vacant) => {
                let (res, new_value) = measure_fn(0);
                let value = StoreValue::AtomicI64(Arc::new(AtomicI64::new(new_value)), exp);
                self.capacity.admit(key, entry_size(key, &value))?;
                self.index_add_value(key, &value);
                vacant.insert(value);
                self.stats.sets.fetch_add(1, Ordering::Relaxed);
                Ok((res, new_value))
            }
            DashEntry::Occupied(mut occupied) => match occupied.get_mut() {
                StoreValue::AtomicI64(atomic, current_exp) => {
                    if self.is_expired(current_exp) {
                        // If expired, reset to measure_fn(0)
                        let (res, new_value) = measure_fn(0);
                        let old_exp = *current_exp;
                        atomic.store(new_value, Ordering::Relaxed);
                        *current_exp = exp;
                        self.reindex_key(key, old_exp, exp);
                        self.stats
                            .expired_entries_cleaned
                            .fetch_add(1, Ordering::Relaxed);
                        self.stats.sets.fetch_add(1, Ordering::Relaxed);
                        return Ok((res, new_value));
                    }

                    let mut current_value = atomic.load(Ordering::Relaxed);
                    let (res, new_value) = loop {
                        let (res, new_value) = measure_fn(current_value);
                        match atomic.compare_exchange_weak(
                            current_value,
                            new_value,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => break (res, new_value),
                            Err(actual) => current_value = actual,
                        }
                    };
                    // Update expiration if TTL is provided
                    if ttl.is_some() {
                        let old_exp = *current_exp;
                        *current_exp = exp;
                        self.reindex_key(key, old_exp, exp);
                    }
                    self.stats.sets.fetch_add(1, Ordering::Relaxed);
                    Ok((res, new_value))
                }
                _ => Err(self.wrong_type_error()),
            },
        }
    }
}

impl MemoryStore {
    /// Batch get operations for better performance - MemoryStore specific.
    ///
    /// Fails on the first invalid key or unreadable value instead of silently
    /// reporting it as missing.
    pub async fn batch_get<T: DeserializeValue>(
        &self,
        keys: &[&str],
    ) -> StoreResult<Vec<Option<T>>> {
        let mut results = Vec::with_capacity(keys.len());

        for &key in keys {
            check_fault(key)?;
            if key.trim().is_empty() {
                return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
            }

            self.stats.gets.fetch_add(1, Ordering::Relaxed);
            results.push(self.get_if_not_expired(key)?);
        }

        Ok(results)
    }

    /// Batch set operations for better performance - MemoryStore specific.
    ///
    /// Fails on the first invalid key, zero TTL, or unserializable value
    /// instead of silently skipping it.
    pub async fn batch_set<T: SerializeValue>(
        &self,
        operations: &[(&str, &T, Option<u64>)],
    ) -> StoreResult<()> {
        for &(key, value, ttl) in operations {
            check_fault(key)?;
            if key.trim().is_empty() {
                return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
            }
            if ttl == Some(0) {
                return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
            }

            let data: Data = self.serialize(value)?.into();
            let exp = self.expiration_from_ttl(ttl);
            self.insert(key, StoreValue::Simple(data, exp))?;
            self.stats.sets.fetch_add(1, Ordering::Relaxed);
        }

        Ok(())
    }

    /// Batch delete operations for better performance - MemoryStore specific
    pub async fn batch_delete(&self, keys: &[&str]) -> StoreResult<Vec<bool>> {
        let mut results = Vec::with_capacity(keys.len());

        for &key in keys {
            check_fault(key)?;
            if key.trim().is_empty() {
                return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
            }

            self.stats.deletes.fetch_add(1, Ordering::Relaxed);
            let DashEntry::Occupied(entry) = self.data.entry(key.to_string()) else {
                results.push(false);
                continue;
            };
            let removed = entry_size(key, entry.get());
            self.index_remove_value(key, entry.get());
            let _ = entry.remove();
            self.capacity.credit(removed);
            results.push(true);
        }

        Ok(results)
    }

    /// Batch exists operations for better performance - MemoryStore specific
    pub async fn batch_exists(&self, keys: &[&str]) -> StoreResult<Vec<bool>> {
        let mut results = Vec::with_capacity(keys.len());

        for &key in keys {
            check_fault(key)?;
            if key.trim().is_empty() {
                return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
            }

            self.stats.exists_checks.fetch_add(1, Ordering::Relaxed);

            results.push(self.key_exists_unexpired(key));
        }

        Ok(results)
    }

    /// Removes entries and hash fields in due second-wide expiration buckets.
    /// Returns how many it removed.
    ///
    /// Reads already treat expired entries as missing; the sweep frees the
    /// memory of those nothing reads again, such as the buckets of clients
    /// that never return. The writes keep an expiration index, so the sweep
    /// only takes deadlines that are due: it never visits a live entry. Each
    /// index lock holds for one bounded batch, and every removal runs under its
    /// own short key lock, so neither the index nor the map blocks requests
    /// for work proportional to occupancy. Buckets round up to the next second;
    /// reads still enforce the exact deadline, and removals recheck it under
    /// the key lock in case a concurrent writer renewed the entry.
    pub fn sweep(&self) -> usize {
        self.sweep_at(now_millis())
    }

    fn sweep_at(&self, now: i64) -> usize {
        let mut removed = 0;
        for shard in self.expiry.shards() {
            loop {
                let due = shard
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take_due(now);
                if due.is_empty() {
                    break;
                }
                for key in due.empty_hashes {
                    if self.remove_if_empty_hash(&key) {
                        removed += 1;
                    }
                }
                for key in due.keys {
                    if self.remove_key_if_expired_at(&key, now) {
                        removed += 1;
                    }
                }
                for (key, field) in due.fields {
                    let Some(entry) = self.data.get(&key) else {
                        continue;
                    };
                    if let StoreValue::Hash(fields, _) = entry.value()
                        && self.remove_field_if_expired_at(&key, fields, &field, now)
                    {
                        removed += 1;
                    }
                }
            }
        }
        self.stats
            .expired_entries_cleaned
            .fetch_add(removed as u64, Ordering::Relaxed);
        removed
    }

    /// Estimated bytes in use, as the memory bound counts them.
    pub fn used_memory_bytes(&self) -> usize {
        self.capacity.used()
    }

    /// Bytes the store may hold before it refuses new entries; zero is
    /// unbounded.
    pub fn memory_limit_bytes(&self) -> usize {
        self.capacity.limit()
    }

    /// Time acquisition of the same shard read lock as `get`, excluding
    /// deserialization. Only opt-in workload probes use this entry point.
    #[cfg(feature = "test-support")]
    pub fn probe_shard_wait(&self, key: &str) -> std::time::Duration {
        let started = std::time::Instant::now();
        let entry = self.data.get(key);
        let elapsed = started.elapsed();
        drop(entry);
        elapsed
    }

    /// The same per-entry estimate used by the capacity sweep. Workloads use
    /// it to remove a bounded amount of fixture data before measuring.
    #[cfg(feature = "test-support")]
    pub fn probe_entry_size(&self, key: &str) -> Option<usize> {
        self.data
            .get(key)
            .map(|entry| entry_size(entry.key(), entry.value()))
    }

    /// Get detailed performance metrics - MemoryStore specific
    pub fn get_performance_metrics(&self) -> MemoryStorePerformanceMetrics {
        let stats = self.stats.to_operation_stats();
        let total_operations = stats.gets + stats.sets + stats.deletes + stats.exists_checks;
        let total_hash_operations = stats.hash_gets
            + stats.hash_sets
            + stats.hash_deletes
            + stats.hash_exists_checks
            + stats.hash_getalls
            + stats.hash_keys_calls
            + stats.hash_vals_calls
            + stats.hash_len_calls;
        let total_keys = self.get_total_keys();
        let memory_usage_bytes = self.get_memory_usage_bytes();

        MemoryStorePerformanceMetrics {
            cache_hit_ratio: self.get_cache_hit_ratio(),
            total_operations,
            total_hash_operations,
            expired_cleanup_efficiency: if total_operations > 0 {
                stats.expired_entries_cleaned as f64 / total_operations as f64
            } else {
                0.0
            },
            memory_usage_bytes,
            total_keys,
            average_key_size: memory_usage_bytes.checked_div(total_keys).unwrap_or(0),
        }
    }

    /// Get current memory efficiency statistics - MemoryStore specific
    pub fn get_memory_efficiency(&self) -> MemoryEfficiencyStats {
        let total_keys = self.data.len();
        let mut simple_keys = 0;
        let mut hash_keys = 0;
        let mut atomic_keys = 0;
        let mut total_hash_fields = 0;
        let mut expired_keys = 0;

        let now = self.get_cached_now();

        for entry in self.data.iter() {
            match entry.value() {
                StoreValue::Simple(_, exp) => {
                    simple_keys += 1;
                    if self.is_expired_at(exp, now) {
                        expired_keys += 1;
                    }
                }
                StoreValue::Hash(hash_map, exp) => {
                    hash_keys += 1;
                    total_hash_fields += hash_map.len();
                    if self.is_expired_at(exp, now) {
                        expired_keys += 1;
                    } else {
                        // Count expired fields within the hash
                        for field_entry in hash_map.iter() {
                            let (_, (_, field_exp)) = field_entry.pair();
                            if field_exp.is_some_and(|exp| exp <= now) {
                                expired_keys += 1;
                            }
                        }
                    }
                }
                StoreValue::AtomicI64(_, exp) => {
                    atomic_keys += 1;
                    if self.is_expired_at(exp, now) {
                        expired_keys += 1;
                    }
                }
            }
        }

        MemoryEfficiencyStats {
            total_keys,
            simple_keys,
            hash_keys,
            atomic_keys,
            total_hash_fields,
            expired_keys,
            fragmentation_ratio: if total_keys > 0 {
                expired_keys as f64 / total_keys as f64
            } else {
                0.0
            },
        }
    }

    /// Whether the store holds more than 90% of its memory limit.
    pub fn is_memory_pressure(&self) -> bool {
        let limit = self.capacity.limit();
        limit > 0 && self.capacity.used() > limit / 10 * 9
    }

    /// Get recommendations for performance optimization - MemoryStore specific
    pub fn get_optimization_recommendations(&self) -> Vec<String> {
        let mut recommendations = Vec::new();
        let efficiency = self.get_memory_efficiency();
        let perf_metrics = self.get_performance_metrics();

        // Check fragmentation
        if efficiency.fragmentation_ratio > 0.1 {
            recommendations.push(format!(
                "High fragmentation detected ({:.1}%). Consider running cleanup more frequently.",
                efficiency.fragmentation_ratio * 100.0
            ));
        }

        // Check cache hit ratio
        if perf_metrics.cache_hit_ratio < 0.8 {
            recommendations.push(format!(
                "Low cache hit ratio ({:.1}%). Consider increasing cache size or reviewing access patterns.",
                perf_metrics.cache_hit_ratio * 100.0
            ));
        }

        // Check memory pressure
        if self.is_memory_pressure() {
            recommendations.push(
                "Memory usage is close to the configured limit, beyond which new entries are refused. Consider shorter TTLs or a higher limit.".to_string()
            );
        }

        // Check operation distribution
        if perf_metrics.total_hash_operations > perf_metrics.total_operations * 2 {
            recommendations.push(
                "Heavy hash usage detected. Consider enabling hash-specific optimizations."
                    .to_string(),
            );
        }

        if recommendations.is_empty() {
            recommendations.push("Performance looks optimal!".to_string());
        }

        recommendations
    }

    /// Sweeps the store every `interval` on a blocking thread, so expired
    /// entries free their memory and the memory bound sees freed room.
    pub fn run_sweeper(&self, interval: std::time::Duration) {
        let store = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let swept = store.clone();
                match tokio::task::spawn_blocking(move || swept.sweep()).await {
                    Ok(0) => {}
                    Ok(removed) => tracing::debug!(removed, "MemoryStore removed expired entries"),
                    Err(error) => tracing::warn!(%error, "MemoryStore sweep failed"),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[tokio::test]
    async fn guarded_reads_observe_revocation_and_expiry_and_reject_cross_slot() {
        let store = MemoryStore::new();
        let key = crate::keys::session::subject("session");
        let guard = crate::keys::session::revoked_jti("token", Some("session"));
        assert!(
            store
                .get_unless::<String>(&key, &guard)
                .await
                .unwrap()
                .is_none()
        );
        store
            .commit(&Transaction::new().set(&key, &"alice", 60).unwrap())
            .await
            .unwrap();
        assert_eq!(
            store
                .get_unless::<String>(&key, &guard)
                .await
                .unwrap()
                .as_deref(),
            Some("alice")
        );
        // Existence, not the guard value's type or content, blocks the read.
        store
            .commit(
                &Transaction::new()
                    .hset(&guard, "revoked", &false, 60)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            store
                .get_unless::<String>(&key, &guard)
                .await
                .unwrap()
                .is_none()
        );
        store
            .commit(&Transaction::new().delete(&guard))
            .await
            .unwrap();
        assert!(
            store
                .get_unless::<String>(&key, &guard)
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            store
                .get_unless::<String>(&key, &crate::keys::session::subject("other"))
                .await,
            Err(StoreError::InvalidInput(_))
        ));
        assert!(store.get_unless::<String>("", "").await.is_err());
        // An expired guard ceases to block a live value.
        store.data.insert(
            guard.clone(),
            StoreValue::Simple(Arc::from([0xc3]), Some(now_millis() - 1000)),
        );
        assert!(
            store
                .get_unless::<String>(&key, &guard)
                .await
                .unwrap()
                .is_some()
        );
        store
            .commit(&Transaction::new().delete(&key))
            .await
            .unwrap();
        assert!(
            store
                .get_unless::<String>(&key, &guard)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn test_huge_ttl_saturates_instead_of_panicking() {
        let store = MemoryStore::new();
        store.set("k", &"v", Some(u64::MAX)).await.unwrap();
        let value: Option<String> = store.get("k").await.unwrap();
        assert_eq!(value, Some("v".to_string()));
    }

    #[tokio::test]
    async fn test_compare_and_swap_rejects_zero_ttl() {
        let store = MemoryStore::new();
        store.set("k", &"a", None).await.unwrap();
        let err = store
            .compare_and_swap("k", &"a", &"b", Some(0))
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidInput(_)));
    }

    #[tokio::test]
    async fn test_set_if_absent_preserves_existing_value() {
        let store = MemoryStore::new();

        assert!(store.set_if_absent("k", &"first", None).await.unwrap());
        assert!(!store.set_if_absent("k", &"second", None).await.unwrap());
        assert_eq!(
            store.get::<String>("k").await.unwrap().as_deref(),
            Some("first")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_concurrent_first_hash_writes_preserve_every_field() {
        let store = MemoryStore::new();
        let mut tasks = Vec::new();

        for field in 0..128 {
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                store
                    .hset("sessions", &field.to_string(), &field, None)
                    .await
                    .unwrap();
            }));
        }

        for task in tasks {
            task.await.unwrap();
        }

        assert_eq!(store.hlen("sessions").await.unwrap(), 128);
    }

    #[tokio::test]
    async fn test_batch_get_propagates_type_errors() {
        let store = MemoryStore::new();
        store.set("ok", &1_i64, None).await.unwrap();
        store.hset("hash", "f", &1_i64, None).await.unwrap();
        let result: StoreResult<Vec<Option<i64>>> = store.batch_get(&["ok", "hash"]).await;
        assert!(matches!(result, Err(StoreError::TypeMismatch(_))));
    }

    #[tokio::test]
    async fn test_transactions_apply_every_write_or_none() {
        let store = MemoryStore::new();
        let [live, rotation, record] = ["{s}:live", "{s}:rotation", "{s}:record"];
        store.set(live, &"subject", Some(30)).await.unwrap();
        store.set(rotation, &"first", Some(30)).await.unwrap();
        store.set(record, &1, Some(30)).await.unwrap();

        let rotate = |expected: &str| {
            Transaction::new()
                .require(live)
                .require_equal(rotation, &expected)
                .unwrap()
                .set(rotation, &"second", 60)
                .unwrap()
                .swap(record, &1, &2)
                .unwrap()
                .expire(live, 60)
        };
        assert!(!store.commit(&rotate("stale")).await.unwrap());
        assert_eq!(store.get::<i32>(record).await.unwrap(), Some(1));
        assert!(store.commit(&rotate("first")).await.unwrap());
        assert_eq!(
            store.get::<String>(rotation).await.unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(store.get::<i32>(record).await.unwrap(), Some(2));
        let kept = store.expiry(record).unwrap() - now_millis();
        assert!(kept <= 30_000, "{kept}");
        assert!(store.expiry(live).unwrap() - now_millis() > 30_000);

        let close = Transaction::new()
            .delete(live)
            .delete(rotation)
            .delete(record);
        assert!(store.commit(&close).await.unwrap());
        assert!(store.commit(&close).await.unwrap());
        assert!(!store.commit(&rotate("second")).await.unwrap());
        for key in [live, rotation, record] {
            assert!(!store.exists(key).await.unwrap(), "{key}");
        }

        store.hset(live, "field", &1, None).await.unwrap();
        let wrong_type = Transaction::new().require_equal(live, &1).unwrap();
        assert!(matches!(
            store.commit(&wrong_type).await,
            Err(StoreError::TypeMismatch(_))
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_concurrent_transactions_are_serialized() {
        let store = MemoryStore::new();
        let [counter, copy] = ["{t}:counter", "{t}:copy"];
        store.set(counter, &0_u32, Some(60)).await.unwrap();
        let mut tasks = Vec::new();
        for _ in 0..32 {
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    let current = store.get::<u32>(counter).await.unwrap().unwrap();
                    let next = current + 1;
                    let increment = Transaction::new()
                        .swap(counter, &current, &next)
                        .unwrap()
                        .set(copy, &next, 60)
                        .unwrap();
                    if store.commit(&increment).await.unwrap() {
                        break;
                    }
                }
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(store.get::<u32>(counter).await.unwrap(), Some(32));
        assert_eq!(store.get::<u32>(copy).await.unwrap(), Some(32));
    }

    fn bounded(bytes: usize) -> MemoryStore {
        MemoryStore::with_config(MemoryStoreConfig {
            max_memory_usage: bytes,
            ..MemoryStoreConfig::default()
        })
    }

    /// Creates ingress buckets the way the limiter does until the store
    /// refuses one, and returns how many fit.
    async fn flood(store: &MemoryStore, client_prefix: &str) -> usize {
        for index in 0.. {
            let key = crate::keys::limits::ingress("gateway", &format!("{client_prefix}{index}"));
            match store
                .measure_and_set_i64(&key, |tat| (true, tat + 1), Some(1))
                .await
            {
                Ok(_) => continue,
                Err(StoreError::Full) => return index,
                Err(error) => panic!("{error}"),
            }
        }
        unreachable!()
    }

    #[tokio::test]
    async fn a_full_store_stays_under_its_limit_and_keeps_sessions_and_revocations() {
        const LIMIT: usize = 64 * 1024;
        let store = bounded(LIMIT);
        let sid = "01JZ00000000000000000000AA";
        let session = crate::keys::session::subject(sid);
        store.set(&session, &"alice", Some(3600)).await.unwrap();
        store
            .hset(
                &crate::keys::session::index("01JZ00000000000000000000U1"),
                sid,
                &"org",
                Some(3600),
            )
            .await
            .unwrap();

        let admitted = flood(&store, "203.0.113.").await;
        assert!(admitted > 100, "only {admitted} buckets fit");
        assert!(store.used_memory_bytes() <= LIMIT);
        assert!(store.is_memory_pressure());
        // The full measurement agrees: nothing was written beyond the limit.
        assert!(store.get_storage_stats().estimated_memory_bytes <= LIMIT);
        store.sweep();
        assert!(store.used_memory_bytes() <= LIMIT);

        // Nothing was evicted to make room, and existing entries still update.
        assert_eq!(
            store.get::<String>(&session).await.unwrap().as_deref(),
            Some("alice")
        );
        store
            .set(&session, &"alice-renewed", Some(3600))
            .await
            .unwrap();
        let bucket = crate::keys::limits::ingress("gateway", "203.0.113.0");
        store
            .measure_and_set_i64(&bucket, |tat| (true, tat + 1), Some(1))
            .await
            .unwrap();

        // New entries of every kind are refused, except a revocation.
        assert!(matches!(
            store
                .set(
                    &crate::keys::session::subject("01JZ00000000000000000000BB"),
                    &"bob",
                    Some(60)
                )
                .await,
            Err(StoreError::Full)
        ));
        assert!(matches!(
            store
                .incr_i64(&crate::keys::otp::request_ip("198.51.100.1"), 1, Some(60))
                .await,
            Err(StoreError::Full)
        ));
        assert!(matches!(
            store
                .hset(
                    &crate::keys::account::login_known("01JZ00000000000000000000U1"),
                    "198.51.100.1",
                    &1_i64,
                    Some(60)
                )
                .await,
            Err(StoreError::Full)
        ));
        let created = Transaction::new()
            .set(
                &crate::keys::session::record("01JZ00000000000000000000CC"),
                &"record",
                60,
            )
            .unwrap();
        assert!(matches!(
            store.commit(&created).await,
            Err(StoreError::Full)
        ));
        assert!(
            !store
                .exists(&crate::keys::session::record("01JZ00000000000000000000CC"))
                .await
                .unwrap()
        );
        let revoked = crate::keys::session::revoked_jti("jti-1", None);
        store.set(&revoked, &true, Some(60)).await.unwrap();
        assert_eq!(store.get::<bool>(&revoked).await.unwrap(), Some(true));
        let session_revoked = crate::keys::session::revoked_jti("jti-2", Some("session"));
        store
            .commit(&Transaction::new().set(&session_revoked, &true, 60).unwrap())
            .await
            .unwrap();
        assert!(store.exists(&session_revoked).await.unwrap());
        // Callers answer a full store like an unavailable Redis.
        assert!(StoreError::Full.is_unavailable());

        // Once the buckets expire, the sweep frees their room for new clients.
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        assert!(store.sweep() >= admitted);
        assert!(flood(&store, "198.51.100.").await > 100);
        assert!(store.exists(&session).await.unwrap());
        assert!(store.exists(&revoked).await.unwrap());
    }

    /// The estimate the bound uses must equal a fresh measurement of the map
    /// after every write path: the sweep no longer reconciles it.
    fn assert_estimate_matches(store: &MemoryStore) {
        assert_eq!(store.used_memory_bytes(), store.measured_usage());
        assert_eq!(
            store.get_storage_stats().estimated_memory_bytes,
            store.measured_usage()
        );
    }

    #[tokio::test]
    async fn the_estimate_follows_writes_updates_and_removals() {
        let store = MemoryStore::new();
        store.set("simple", &"x".repeat(100), None).await.unwrap();
        assert_estimate_matches(&store);
        store.set("simple", &"y".repeat(10), None).await.unwrap();
        assert_estimate_matches(&store);
        store.set("simple", &"z".repeat(1000), None).await.unwrap();
        assert_estimate_matches(&store);
        // A hash write against a simple value is a type error, not a write.
        assert!(store.hset("simple", "field", &1_i64, None).await.is_err());
        assert_estimate_matches(&store);

        store
            .hset("hash", "one", &"1".repeat(50), None)
            .await
            .unwrap();
        assert_estimate_matches(&store);
        store.hset("hash", "two", &2_i64, None).await.unwrap();
        assert_estimate_matches(&store);
        store
            .hset("hash", "one", &"1".repeat(5), None)
            .await
            .unwrap();
        assert_estimate_matches(&store);
        assert!(store.hdel("hash", "two").await.unwrap());
        assert_estimate_matches(&store);

        store.incr_i64("counter", 1, None).await.unwrap();
        store.incr_i64("counter", 1, None).await.unwrap();
        assert_estimate_matches(&store);
        store.set_i64("counted", 7, None).await.unwrap();
        assert_estimate_matches(&store);
        assert!(
            store
                .compare_and_swap_i64("counted", 7, 8, None)
                .await
                .unwrap()
        );
        assert_estimate_matches(&store);

        store
            .batch_set(&[("batch-a", &1_u32, None), ("batch-b", &2_u32, None)])
            .await
            .unwrap();
        assert_estimate_matches(&store);
        assert_eq!(
            store.batch_delete(&["batch-a", "batch-b"]).await.unwrap(),
            vec![true, true]
        );
        assert_estimate_matches(&store);

        store.set("taken", &"value", None).await.unwrap();
        assert_estimate_matches(&store);
        assert_eq!(
            store.take::<String>("taken").await.unwrap().as_deref(),
            Some("value")
        );
        assert_estimate_matches(&store);

        let old = "old".to_string();
        let new = "a much longer replacement".to_string();
        store.set("swapped", &old, Some(60)).await.unwrap();
        assert!(
            store
                .compare_and_swap("swapped", &old, &new, None)
                .await
                .unwrap()
        );
        assert_estimate_matches(&store);
        assert_eq!(
            store
                .measure_and_set("measured", 1_u32, |value| (true, value + 10), None)
                .await
                .unwrap(),
            (true, 11)
        );
        assert_estimate_matches(&store);
        store
            .measure_and_set("measured", 0_u32, |value| (true, value + 1), None)
            .await
            .unwrap();
        assert_estimate_matches(&store);

        assert!(store.delete("simple").await.unwrap());
        assert_estimate_matches(&store);
        assert!(!store.delete("missing").await.unwrap());
    }

    #[tokio::test]
    async fn the_estimate_follows_transaction_writes() {
        let store = MemoryStore::new();
        let [first, second, hash] = ["{s}:first", "{s}:second", "{s}:hash"];
        let create = Transaction::new()
            .set(first, &"one", 60)
            .unwrap()
            .set(second, &"two", 60)
            .unwrap()
            .hset(hash, "field", &1_i64, 60)
            .unwrap();
        assert!(store.commit(&create).await.unwrap());
        assert_estimate_matches(&store);

        // Growth and replacement of existing entries, then deletion, in one
        // transaction: the estimate follows the projected final state.
        let change = Transaction::new()
            .set(first, &"a longer second value", 60)
            .unwrap()
            .swap(second, &"two", &"replaced")
            .unwrap()
            .hset(hash, "field", &"a longer field value", 60)
            .unwrap()
            .hset(hash, "other", &2_i64, 60)
            .unwrap();
        assert!(store.commit(&change).await.unwrap());
        assert_estimate_matches(&store);

        let delete = Transaction::new().delete(first).delete(second).delete(hash);
        assert!(store.commit(&delete).await.unwrap());
        assert_estimate_matches(&store);
        assert!(!store.exists(first).await.unwrap());
        assert!(!store.exists(hash).await.unwrap());
    }

    /// A transaction projects its writes before applying them, while the sweep
    /// and the lazy reads remove expired keys without the transaction mutex.
    /// The settlement must follow what `apply` actually did, not the stale
    /// projection, or a removal that lands in between would be credited twice
    /// and the estimate would drift for the life of the process.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_transactions_and_expiry_removals_keep_the_estimate_exact() {
        let store = MemoryStore::new();
        let keys: Vec<String> = (0..5_000).map(|index| format!("key-{index:05}")).collect();
        for key in &keys {
            store.set(key, &"value", Some(1)).await.unwrap();
        }
        for _round in 0..5 {
            tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
            let mut tasks = Vec::new();
            for _ in 0..2 {
                let store = store.clone();
                let keys = keys.clone();
                tasks.push(tokio::spawn(async move {
                    for key in &keys {
                        store
                            .commit(&Transaction::new().set(key, &"renewed", 1).unwrap())
                            .await
                            .unwrap();
                    }
                }));
            }
            for _ in 0..2 {
                let store = store.clone();
                let keys = keys.clone();
                tasks.push(tokio::spawn(async move {
                    for key in &keys {
                        let _: Option<String> = store.get(key).await.unwrap();
                        store.sweep();
                    }
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            assert_estimate_matches(&store);
        }
    }

    #[tokio::test]
    async fn a_full_store_credits_updates_and_removals_immediately() {
        const LIMIT: usize = 16 * 1024;
        let store = bounded(LIMIT);
        let session = crate::keys::session::subject("01JZ00000000000000000000AA");
        store.set(&session, &"alice", None).await.unwrap();

        let payload = "f".repeat(256);
        let mut index = 0;
        loop {
            match store.set(&format!("filler:{index}"), &payload, None).await {
                Ok(()) => index += 1,
                Err(StoreError::Full) => break,
                Err(error) => panic!("{error}"),
            }
        }
        assert!(index > 10, "only {index} filler entries fit");
        assert!(store.used_memory_bytes() <= LIMIT);
        assert_estimate_matches(&store);

        // Removing an entry frees its bytes at once, without waiting for a sweep.
        let measured_before = store.measured_usage();
        let used_before = store.used_memory_bytes();
        assert!(store.delete("filler:0").await.unwrap());
        let removed = measured_before - store.measured_usage();
        assert!(removed > 0);
        assert_eq!(store.used_memory_bytes(), used_before - removed);
        assert_estimate_matches(&store);
        store.set("filler:new", &payload, None).await.unwrap();
        assert_estimate_matches(&store);

        // Updates of existing entries still apply at full store, and the
        // estimate follows their size.
        let used = store.used_memory_bytes();
        store
            .set(&session, &"alice-with-a-longer-name", Some(3600))
            .await
            .unwrap();
        assert!(store.used_memory_bytes() > used);
        assert_eq!(
            store.get::<String>(&session).await.unwrap().as_deref(),
            Some("alice-with-a-longer-name")
        );
        assert_estimate_matches(&store);
    }

    #[tokio::test]
    async fn the_sweep_credits_exactly_what_it_removes() {
        let store = MemoryStore::new();
        store.set("live", &"kept", None).await.unwrap();
        store.set("expired", &"gone", Some(1)).await.unwrap();
        store
            .hset("hash", "live", &"kept", Some(3600))
            .await
            .unwrap();
        store
            .hset("hash", "expired", &"gone", Some(1))
            .await
            .unwrap();
        store.hset("only", "field", &"gone", Some(1)).await.unwrap();
        assert_estimate_matches(&store);

        let now = store.expiry("expired").unwrap() + 1_000;
        // The expired simple entry, the expired field, and the field that
        // emptied its hash plus the emptied hash itself.
        assert_eq!(store.sweep_at(now), 4);
        assert_estimate_matches(&store);
        assert!(store.get::<String>("live").await.unwrap().is_some());
        assert!(store.get::<String>("expired").await.unwrap().is_none());
        assert!(
            store
                .hget::<String>("hash", "live")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .hget::<String>("hash", "expired")
                .await
                .unwrap()
                .is_none()
        );
        assert!(!store.exists("only").await.unwrap());
        // A hash already left empty by `hdel` is dropped by the sweep too.
        store
            .hset("emptied", "field", &1_i64, Some(3600))
            .await
            .unwrap();
        assert!(store.hdel("emptied", "field").await.unwrap());
        assert_eq!(store.sweep_at(now), 1);
        assert!(!store.exists("emptied").await.unwrap());
        assert_estimate_matches(&store);
        // Nothing is left to remove: a further sweep removes nothing.
        assert_eq!(store.sweep_at(now), 0);
        assert_estimate_matches(&store);
    }

    #[tokio::test]
    async fn a_deadline_update_moves_the_entry_in_the_sweep_index() {
        let store = MemoryStore::new();
        // Long deadlines first, then shorter ones: only an index kept in step
        // with the writes lets the sweep find them once they come due.
        store.set("simple", &"value", Some(3600)).await.unwrap();
        store
            .hset("hash", "field", &1_i64, Some(3600))
            .await
            .unwrap();
        store.set("simple", &"value", Some(1)).await.unwrap();
        store.hset("hash", "field", &2_i64, Some(1)).await.unwrap();
        assert_estimate_matches(&store);

        let now = store.expiry("simple").unwrap() + 1_000;
        // The simple key, the expired field, and the hash the field emptied.
        assert_eq!(store.sweep_at(now), 3);
        assert!(!store.exists("simple").await.unwrap());
        assert!(!store.exists("hash").await.unwrap());
        assert_estimate_matches(&store);
        assert_eq!(store.sweep_at(now), 0);
    }

    #[tokio::test]
    async fn a_key_deadline_on_a_hash_removes_its_field_deadlines_too() {
        let store = MemoryStore::new();
        store.hset("hash", "short", &1_i64, Some(1)).await.unwrap();
        store
            .hset("hash", "long", &2_i64, Some(3600))
            .await
            .unwrap();
        assert!(
            store
                .commit(&Transaction::new().expire("hash", 1))
                .await
                .unwrap()
        );
        assert_estimate_matches(&store);

        let now = store.expiry("hash").unwrap() + 1_000;
        // The whole hash expires, not only its short field.
        assert_eq!(store.sweep_at(now), 1);
        assert!(!store.exists("hash").await.unwrap());
        assert_estimate_matches(&store);
        assert_eq!(store.sweep_at(now), 0);
    }

    #[tokio::test]
    async fn persisting_a_value_removes_its_deadline_from_the_sweep_index() {
        let store = MemoryStore::new();
        store.set("kept", &"value", Some(1)).await.unwrap();
        assert!(
            store
                .commit(&Transaction::new().persist("kept", &"value").unwrap())
                .await
                .unwrap()
        );
        assert_estimate_matches(&store);

        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        assert_eq!(store.sweep(), 0);
        assert_eq!(
            store.get::<String>("kept").await.unwrap().as_deref(),
            Some("value")
        );
        assert_estimate_matches(&store);
    }

    #[tokio::test]
    async fn the_sweep_leaves_live_entries_alone() {
        let store = MemoryStore::new();
        for index in 0..1_000 {
            store
                .set(&format!("live-{index}"), &index, Some(3600))
                .await
                .unwrap();
        }
        for index in 0..3 {
            store
                .set(&format!("gone-{index}"), &index, Some(1))
                .await
                .unwrap();
        }
        let now = store.expiry("gone-0").unwrap() + 1_000;
        assert_eq!(store.sweep_at(now), 3);
        assert_estimate_matches(&store);
        assert_eq!(store.get_total_keys(), 1_000);
        assert_eq!(store.sweep_at(now), 0);
        assert_estimate_matches(&store);
    }

    #[tokio::test]
    async fn the_sweep_rechecks_real_deadlines_after_a_bucket_is_taken() {
        let store = MemoryStore::new();
        store.set("renewed", &"value", Some(1)).await.unwrap();
        store.hset("hash", "field", &1_i64, Some(1)).await.unwrap();
        let now = store.expiry("renewed").unwrap() + 1_000;
        // A writer can renew an entry after the sweep took its old bucket.
        for shard in store.expiry.shards() {
            let _ = shard.lock().unwrap().take_due(now);
        }
        store.set("renewed", &"new", Some(3600)).await.unwrap();
        store
            .hset("hash", "field", &2_i64, Some(3600))
            .await
            .unwrap();
        assert!(!store.remove_key_if_expired_at("renewed", now));
        let entry = store.data.get("hash").unwrap();
        let StoreValue::Hash(fields, _) = entry.value() else {
            panic!("expected a hash")
        };
        assert!(!store.remove_field_if_expired_at("hash", fields, "field", now));
        drop(entry);
        assert_eq!(store.sweep_at(now), 0);
        assert_estimate_matches(&store);
        let later = store.expiry("renewed").unwrap() + 1_000;
        assert_eq!(store.sweep_at(later), 3);
        assert_eq!(store.used_memory_bytes(), 0);
    }

    #[tokio::test]
    async fn absorb_rebuilds_the_index_for_empty_hashes() {
        let source = MemoryStore::new();
        source.hset("empty", "field", &1_i64, None).await.unwrap();
        assert!(source.hdel("empty", "field").await.unwrap());
        assert_eq!(source.get_total_keys(), 1);
        assert!(source.used_memory_bytes() > 0);

        let target = MemoryStore::new();
        target.absorb(&source);
        // absorb finishes with a sweep, which must find the snapshot's empty hash.
        assert_eq!(target.sweep(), 0);
        assert_eq!(target.get_total_keys(), 0);
        assert_eq!(target.used_memory_bytes(), 0);
        assert_estimate_matches(&target);
    }

    #[tokio::test]
    async fn an_unbounded_store_never_refuses() {
        let store = MemoryStore::new();
        for index in 0..10_000 {
            store
                .set(&format!("key-{index}"), &index, Some(60))
                .await
                .unwrap();
        }
        assert_eq!(store.memory_limit_bytes(), 0);
        assert!(!store.is_memory_pressure());
    }

    #[tokio::test]
    async fn test_absorb_replaces_contents() {
        let source = MemoryStore::new();
        source.set("a", &"1", None).await.unwrap();

        let target = MemoryStore::new();
        target.set("b", &"2", None).await.unwrap();

        target.absorb(&source);

        let a: Option<String> = target.get("a").await.unwrap();
        let b: Option<String> = target.get("b").await.unwrap();
        assert_eq!(a, Some("1".to_string()));
        assert_eq!(b, None);
    }
}
