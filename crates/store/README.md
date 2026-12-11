# store

Async key-value store abstraction with pluggable backends. Provides a unified `Store` + `AtomicStore` trait interface implemented by two backends: an in-process `MemoryStore` (DashMap, edge/single-node) and a `RedisStore` (cluster mode).

## Features

| Feature       | Enables                          |
|---------------|----------------------------------|
| `memory`      | `MemoryStore` (DashMap backend)  |
| `redis`       | `RedisStore` (Redis backend)     |
| `compression` | LZ4 compression for `RedisStore` |

Select one backend per binary via Cargo features:

```toml
# Edge / single-node
store = { path = "crates/store", features = ["memory"] }

# Cluster
store = { path = "crates/store", features = ["redis"] }

# Redis with LZ4 compression
store = { path = "crates/store", features = ["redis", "compression"] }
```

## Architecture

```
crates/store/
├── src/
│   ├── lib.rs              # Public re-exports (feature-gated)
│   ├── keys.rs             # Canonical state-key schema shared by every crate
│   ├── store.rs            # Store + AtomicStore traits
│   ├── transaction.rs      # Transaction: conditional writes on one hash tag
│   ├── error.rs            # StoreError enum + StoreResult<T>
│   ├── memory/
│   │   ├── memory.rs       # MemoryStore impl (DashMap)
│   │   ├── capacity.rs     # Memory bound: noeviction admission of new entries
│   │   ├── config.rs       # MemoryStoreConfig + presets
│   │   ├── expiry.rs       # Ordered deadline index the sweep visits in batches
│   │   ├── persistence.rs  # Save/load to binary (MsgPack) and JSON
│   │   └── stats.rs        # AtomicOperationStats, StorageStats, metrics
│   └── redis/
│       ├── redis.rs        # RedisStore impl (connection pool)
│       └── scripts.rs      # Lua scripts: CAS, INCR, DECR, CAS_I64, transactions
```

### Trait hierarchy

```
Store            — KV + hash operations (get/set/delete/exists, hset/hget/hdel/hgetall/…)
AtomicStore      — Integer operations (get_i64/set_i64/incr_i64/decr_i64/compare_and_swap_i64)
```

Both traits are `async` (via `async-trait`) and `Send + Sync`. Types used as values must implement `serde::Serialize` (via the blanket `SerializeValue`) and `serde::Deserialize` (via `DeserializeValue`).

Values are serialized to/from **MessagePack** (`rmp-serde`) in both backends.

### Value types (internal)

`MemoryStore` stores three distinct internal variants per key:

| Variant       | Maps to trait ops            | Notes                          |
|---------------|------------------------------|--------------------------------|
| `Simple`      | `get` / `set`                | Arc byte slice + optional TTL  |
| `Hash`        | `hset` / `hget` / …         | Nested `DashMap` per field     |
| `AtomicI64`   | `AtomicStore` ops            | `portable_atomic::AtomicI64`   |

Mixing types on the same key returns `StoreError::TypeMismatch`.

---

## State key schema

`store::keys` is the only place that names application state. Every logical key
is `stargate:v1:{<entity>}:<name>[:<qualifier>...]`: a versioned root, one hash
tag per entity (keys used together share a Redis Cluster slot), and a name.
Free-form components (emails, login identifiers, OTP subjects) are hashed into
the tag. `RedisStore::with_key_prefix` adds the operator prefix before the root.

Batch operations group their keys by tag and issue one pipeline per slot, so a
batch spanning entities still works on a cluster instead of failing with
`CROSSSLOT`. Audit streams are explicit names outside the schema. The full table
lives in `docs/redis-keys.md` at the repository root.

## Store trait

```rust
#[async_trait]
pub trait Store: Send + Sync {
    async fn ping(&self) -> StoreResult<()>;

    // Key-value
    async fn get<T: DeserializeValue>(&self, key: &str) -> StoreResult<Option<T>>;
    async fn set<T: SerializeValue>(&self, key: &str, value: &T, ttl: Option<u64>) -> StoreResult<()>;
    async fn set_if_absent<T: SerializeValue>(&self, key: &str, value: &T, ttl: Option<u64>) -> StoreResult<bool>;
    async fn delete(&self, key: &str) -> StoreResult<bool>;
    async fn exists(&self, key: &str) -> StoreResult<bool>;

    // Hash
    async fn hset<T: SerializeValue>(&self, key: &str, field: &str, value: &T, ttl: Option<u64>) -> StoreResult<bool>;
    async fn hget<T: DeserializeValue>(&self, key: &str, field: &str) -> StoreResult<Option<T>>;
    async fn hdel(&self, key: &str, field: &str) -> StoreResult<bool>;
    async fn hgetall<T: DeserializeValue>(&self, key: &str) -> StoreResult<HashMap<String, T>>;
    async fn hexists(&self, key: &str, field: &str) -> StoreResult<bool>;
    async fn hkeys(&self, key: &str) -> StoreResult<Vec<String>>;
    async fn hvals<T: DeserializeValue>(&self, key: &str) -> StoreResult<Vec<T>>;
    async fn hlen(&self, key: &str) -> StoreResult<usize>;

    // Optimistic concurrency — compares the *serialized* representation of
    // `expected`, so types must serialize deterministically (avoid HashMap fields)
    async fn compare_and_swap<T: SerializeValue>(&self, key: &str, expected: &T, new: &T, ttl: Option<u64>) -> StoreResult<bool>;

    // Several keys of one hash tag, written together while requirements hold
    async fn commit(&self, transaction: &Transaction) -> StoreResult<bool>;
}
```

`ttl` is always in **seconds**. `None` = no expiry. `Some(0)` = error.

### Transactions

A `Transaction` collects requirements (`require`: the key exists;
`require_equal`: it holds a value, compared serialized) and writes (`set` with a
TTL, `swap` keeping the TTL, `expire`, `delete`). `commit` applies every write
only when every requirement holds and returns whether it did:

```rust
let renewal = Transaction::new()
    .require(&subject)
    .require_equal(&refresh, &presented)?
    .set(&refresh, &next, ttl)?
    .swap(&record, &current, &renewed)?
    .expire(&subject, ttl);
let renewed = store.commit(&renewal).await?;
```

All keys must share one hash tag: Redis runs the transaction as one Lua script
in that slot, and a transaction across tags fails with `InvalidInput` before it
is sent. The memory store applies transactions one at a time, so a key that
transactions write must be written only by transactions.
`RedisStore::commit_confirmed` also waits for the configured replicas.

## AtomicStore trait

```rust
#[async_trait]
pub trait AtomicStore: Sized {
    async fn get_i64(&self, key: &str) -> StoreResult<Option<i64>>;
    async fn set_i64(&self, key: &str, value: i64, ttl: Option<u64>) -> StoreResult<()>;
    async fn incr_i64(&self, key: &str, by: i64, ttl: Option<u64>) -> StoreResult<Option<i64>>;
    async fn decr_i64(&self, key: &str, by: i64, ttl: Option<u64>) -> StoreResult<Option<i64>>;
    async fn compare_and_swap_i64(&self, key: &str, old: i64, new: i64, ttl: Option<u64>) -> StoreResult<bool>;
}
```

---

## MemoryStore

In-process store backed by `DashMap` (sharded `RwLock`s, no global lock). Designed for the **edge** deployment profile where a single binary handles all state.

### Construction

```rust
use store::MemoryStore;

// Defaults: initial_capacity=1000, time_caching=true, unbounded memory
let store = MemoryStore::new();

// Preset configurations
let store = MemoryStore::with_config(MemoryStoreConfig::high_performance());
let store = MemoryStore::with_config(MemoryStoreConfig::memory_efficient());
let store = MemoryStore::with_config(MemoryStoreConfig::development());
```

### MemoryStoreConfig

| Field                | Default  | Purpose                                          |
|----------------------|----------|--------------------------------------------------|
| `initial_capacity`   | `1000`   | Pre-allocated DashMap buckets                    |
| `enable_time_caching`| `true`   | Cache the current Unix time in milliseconds for 50ms to reduce syscalls |
| `enable_preallocation`| `true`  | Pre-allocate `HashMap` on `hgetall`              |
| `max_memory_usage`   | `0`      | Memory bound in estimated bytes (0 = unbounded)  |

### TTL and expiry

TTL is stored as an absolute deadline in Unix milliseconds (`i64`, from `SystemTime`) alongside each value (and per hash field). Reads treat an expired entry as missing and remove it. The sweep removes the expired entries nothing reads again.

Every write also records the new deadlines (the key's and each hash field's)
in a sharded, time-ordered index, under the entry lock that made the change.
Deadlines share second-wide buckets, due at the first whole second at or after
the exact deadline. This avoids allocating a set for every distinct
millisecond. Reads still enforce the exact deadline; every sweep removal
rechecks it under the entry lock in case a writer renewed the entry.

The sweep takes only due buckets, in bounded batches per index lock; it never
walks the live map, so its work follows expirations, not occupancy. Rounding
adds at most 999 ms before an entry becomes eligible for sweeping. With the
server's one-second cadence, reclamation normally follows within two seconds
of expiry, plus scheduling, lock contention and time to drain due batches;
there is no wall-clock bound under arbitrary contention. Restore rebuilds the
index, including hashes left empty in the snapshot.

### Sweep and memory bound

```rust
// Removes expired entries and hash fields from due second-wide buckets.
let removed = store.sweep();

// Sweeps on a blocking thread every interval.
store.run_sweeper(std::time::Duration::from_secs(1));
```

With `max_memory_usage` set, the store behaves like Redis with
`maxmemory-policy noeviction`: it never evicts, and once the estimated usage
would exceed the bound it refuses to create keys and hash fields with
`StoreError::Full`. Updates of existing entries still apply, and revocation keys
(`{j:<jti>}:revoked`) are always accepted. Usage is the sum the writes maintain:
a new key, hash or hash field adds its size, a replaced value adjusts it and a
deletion credits it at once. A transaction reserves only the bytes its
projection may create, then settles the estimate with the bytes `apply`
actually added and removed, so a removal that races the projection cannot be
credited twice. The sweep only subtracts what it removes, so it checks
expirations without re-measuring the live entries.

The bound excludes the expiration index, allocator and hash-table overhead.
Each indexed key owns another copy of its name; hash-field deadlines also own
copies of the key and field names. Grouping by second reduces the number of
sets but does not make `max_memory_usage` a process-memory cap. Leave room
above it; see [edge store memory](../../docs/sizing.md#edge-store-memory).

A counting allocator measured 200,000 ingress-style counters with 47-byte
keys and a 151 B/key admission estimate. Live heap without expiry is
177.25 B/key. The same fixture was counted with one shared deadline and with
1, 10, 100 and 1,000 ms between consecutive deadlines, three repeats per case.
These are live requested allocation bytes, excluding allocator size-class
rounding and fragmentation. Rates below count the whole store, across the
index's 64 shards.

| Deadline spacing | Deadlines/s across the store | Heap B/key | Added index B/key |
|:--|--:|--:|--:|
| One shared deadline | — | 257.25 | 79.99 |
| 1 ms | 1,000 | 272.45 | 95.20 |
| 10 ms | 100 | 338.23 | 160.98 |
| 100 ms | 10 | 425.11 | 247.86 |
| 1,000 ms | 1 | 439.64 | 262.39 |

The **95.20 B/key** value applies to dense deadlines: about **1,000 per
second**, or 200,000 over 200 seconds, about 15 per second-wide set per shard.
At 100 per second the index adds 160.98 B/key; at 10 per second it adds
247.86 B/key, and at one per second it adds 262.39 B/key. Sparse deadlines
often leave a key in its own set, so grouping by second saves little there.

Ingress buckets renew their TTL on every request and can have dense deadlines
when many client networks are active. Long-lived session records, refresh
families and recognized-network entries can instead have sparse deadlines;
use the sparse rows when sizing that state, rather than a universal 95 B/key
allowance. Cost also depends on key length. Hash-field indexes own both key
and field names, so this counter fixture does not bound their per-field cost.

The mixed 256 MiB full-store workload measures median RSS/estimate of
1.603 for the base and 1.981 for the candidate (410.39 to 507.09 MiB RSS),
including the benchmark client and server. This is the observed mixed-fixture
ratio, not a universal multiplier for sparse session state. See the
[measurement and its scope](../../docs/gateway-performance.md#memory-outside-the-admission-estimate).

### Extra operations (not part of the `Store` trait)

Call these directly on `MemoryStore`. `RedisStore` provides the same four
batch operations (single MGET / pipelined round trips) with identical
semantics; `measure_and_set*` and the cleanup/observability helpers are
memory-only.

```rust
// Batch operations (amortise DashMap overhead / Redis round trips).
// Each fails fast on the first invalid key or unreadable value.
store.batch_get::<T>(&["key1", "key2"]).await?;   // Vec<Option<T>>
store.batch_set(&[("key1", &val, Some(300))]).await?; // ()
store.batch_delete(&["key1", "key2"]).await?;     // Vec<bool>
store.batch_exists(&["key1", "key2"]).await?;     // Vec<bool>

// Restore a snapshot into an already-initialized store (replaces contents, resets stats)
store.absorb(&restored_store);

// Atomic read-modify-write on a serializable value
// measure_fn receives current value (or default), returns (result_bool, new_value)
store.measure_and_set("key", default_val, |current| {
    let updated = /* transform */ current;
    (true, updated)
}, Some(ttl)).await?;

// Same for AtomicI64 — lock-free CAS loop internally
store.measure_and_set_i64("counter", |current| {
    (current < limit, current + 1)
}, Some(ttl)).await?;

// Manual sweep
let removed = store.sweep();

// Observability
let stats   = store.get_storage_stats();
let metrics = store.get_performance_metrics();
let eff     = store.get_memory_efficiency();
let ratio   = store.get_cache_hit_ratio();
let tips    = store.get_optimization_recommendations();
let bytes   = store.get_memory_usage_bytes();
let keys    = store.get_total_keys();
let is_pressure = store.is_memory_pressure(); // above 90% of the bound
let used    = store.used_memory_bytes();     // the bound's estimate
let limit   = store.memory_limit_bytes();
store.reset_stats();
```

### Persistence

`MemoryStore` can snapshot to disk and restore on startup. All writes use an atomic temp-file + rename pattern with fsync; snapshot files are created owner-only (0600) and created directories owner-only (0700) on Unix. Timestamped backups are pruned automatically — only the 5 most recent per file are kept. Values that cannot be represented in the snapshot format are skipped and logged at WARN level instead of being silently corrupted.

```rust
// Binary (MessagePack) — compact, preserves all metadata
store.save_to_binary("data/store.bin").await?;
let store = MemoryStore::load_from_binary("data/store.bin").await?;

// With automatic backup of the previous file
let backup = store.save_to_binary_with_backup("data/store.bin").await?;

// JSON — full fidelity (preserves TTLs and stats)
store.save_to_json("data/store.json").await?;
let store = MemoryStore::load_from_json("data/store.json").await?;

// Simple JSON — human-readable, no TTL metadata, AtomicI64 restored as Simple
store.export_to_simple_json("data/export.json").await?;

// Utility
let info = MemoryStore::file_info("data/store.bin").await?; // Option<(size, modified)>
let bk   = MemoryStore::backup_file("data/store.bin").await?; // Option<backup_path>
```

---

## RedisStore

Redis-backed implementation using a round-robin pool of multiplexed connections, opened on demand. Each entry owns one socket in standalone or Sentinel mode, or one per node in Redis Cluster mode. The cluster client routes commands to the master of their slot and follows topology changes.

Every socket requires Redis 7.4+ or Valkey 9.0+ and permission to run `COMMAND INFO HEXPIRE`, even when the current operation uses no field expiry.

### Construction

```rust
use store::{RedisStore, RedisPoolConfig};

// Default pool: 4 connections, no compression,
// 5s response timeout, 5s connection timeout
let store = RedisStore::new("redis://localhost:6379").await?;

// Custom pool size and timeouts
let config = RedisPoolConfig::new(8)
    .with_response_timeout(Some(std::time::Duration::from_secs(2)))
    .with_connection_timeout(Some(std::time::Duration::from_secs(2)));
let store = RedisStore::with_config("redis://localhost:6379", config).await?;
```

For a cluster, pass seed connection settings and optional private TLS roots to
`RedisStore::with_cluster(RedisClusterNodes { nodes, root_cert }, config)`.
All nodes must use database 0 and the same credentials and TLS mode. The server
selects these settings with `REDIS_MODE`, `REDIS_URL` and
`REDIS_CONNECT_TIMEOUT_MS`; see [Redis topologies](../../docs/redis-topologies.md).

For Sentinel, use `RedisStore::with_sentinel(RedisSentinelNodes { sentinels,
service, primary }, config)`. The Sentinel clients carry their own credentials
and TLS settings; the primary client supplies the Redis database, credentials
and TLS policy, with its address replaced by discovery. Every reconnection
resolves through Sentinel and checks `ROLE`. A primary change closes all old
sockets, including the confirmation socket. See the same topology guide for
server configuration.

Timeouts bound waits when the server is unresponsive. A command whose reply was
lost may already have run. Standalone and Sentinel Redis allow one reconnect attempt for
idempotent revocations: `delete_confirmed` and `commit_confirmed` transactions
containing only unconditional deletions. The reads and index-field
cleanup in a `with_revocation_retries` scope also get one attempt after a dropped
socket. Other commands are not resent after a lost reply. See
[Revocation retries and replica confirmation](../../docs/redis-keys.md#revocation-retries-and-replica-confirmation).
Cluster redirects and commands refused by the server can be retried within the response timeout.

### Compression (optional, `compression` feature)

```rust
use store::{Compression, CompressionConfig};

let store = RedisStore::new("redis://localhost:6379")
    .await?
    .with_compression(CompressionConfig::new(Compression::Lz4).with_min_size(512));
```

Values below `min_size` bytes are stored uncompressed even with LZ4 enabled. A one-byte prefix (`0x00` / `0x01`) distinguishes compressed from uncompressed payloads — both readers and writers must use the same compression config for a given key namespace. Values with an unknown prefix fail loudly with `DeserializationFailed` (no silent legacy fallback): data written without compression must be migrated before enabling it.

### Lua scripts

Atomic operations that Redis does not provide natively are implemented as Lua scripts (loaded lazily via `LazyLock`):

| Script         | Purpose                                              |
|----------------|------------------------------------------------------|
| `CAS_SCRIPT`   | GET → compare → SET (with optional EX)               |
| `CAS_I64_SCRIPT`| GET → compare integer → SET (with optional EX)      |
| `INCR_SCRIPT`  | INCRBY + optional EXPIRE (used when TTL is supplied) |
| `DECR_SCRIPT`  | DECRBY + optional EXPIRE (used when TTL is supplied) |
| `HSET_WITH_TTL_SCRIPT` | HSET + HEXPIRE (used when `hset` TTL is supplied; Redis >= 7.4) |
| `TRANSACTION_SCRIPT` | Check every requirement, then apply every write of a `Transaction` |

`incr_i64` / `decr_i64` use native `INCRBY` / `DECRBY` when no TTL is needed (avoids Lua overhead). `hset` without TTL uses plain `HSET`. In both backends `hset` returns `true` only when the field was newly created.

### Raw connection access

```rust
let mut conn = store.get_connection(); // RedisConnection (Arc clone), counted in the current observe scope
let pool_n   = store.pool_size();
```

Wrap the part of a request you want to account for in
`store::observe::count_commands`: the returned tuple carries the output and the
number of requests sent to Redis inside it. Outside a counting scope the reports
are ignored.

---

## Error types

```rust
pub enum StoreError {
    ConnectionFailed(String),
    SerializationFailed(String),
    DeserializationFailed(String),
    RedisFailed(String),        // Redis-specific failures
    InvalidInput(String),       // Empty key, zero TTL, …
    BackendUnavailable(String),
    Timeout(String),            // Response/connection timeout
    IoError(String),
    TypeMismatch(String),       // Wrong value type for the key
}
```

`From` impls: `redis::RedisError`, `serde_json::Error`, `std::io::Error`.

---

## Quick start

```rust
use store::{Store, AtomicStore, MemoryStore};
use serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize, PartialEq)]
struct Session { user_id: String, ip: String }

#[tokio::main]
async fn main() -> store::StoreResult<()> {
    let store = MemoryStore::new();
    store.run_sweeper(std::time::Duration::from_secs(1));

    // Simple value with 1h TTL
    store.set("session:abc", &Session { user_id: "u1".into(), ip: "1.2.3.4".into() }, Some(3600)).await?;
    let s: Option<Session> = store.get("session:abc").await?;

    // Hash
    store.hset("user:u1", "email", &"alice@example.com", None).await?;
    let email: Option<String> = store.hget("user:u1", "email").await?;

    // Atomic counter
    store.set_i64("hits", 0, None).await?;
    store.incr_i64("hits", 1, None).await?;

    // Optimistic update
    let created = store.set_if_absent("lock", &"owner-1", Some(30)).await?;
    let swapped = store.compare_and_swap("cfg", &"old", &"new", None).await?;

    // Snapshot
    store.save_to_binary("state.bin").await?;

    Ok(())
}
```
