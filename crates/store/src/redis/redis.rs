use super::cluster::RedisClusterNodes;
use super::pool::{RedisConnection, RedisPool, RedisPoolConfig, revocation_retries_enabled};
use super::replication::{RedisReplicationConfig, Replication};
use super::scripts::{
    CAS_I64_SCRIPT, CAS_SCRIPT, DECR_SCRIPT, GET_UNLESS_SCRIPT, HSET_WITH_TTL_SCRIPT, INCR_SCRIPT,
    TRANSACTION_LUA, TRANSACTION_SCRIPT,
};
use crate::error::{StoreError, StoreResult};
use crate::store::{AtomicStore, DeserializeValue, SerializeValue, Store};
use crate::transaction::{Requirement, Transaction, Write};
use async_trait::async_trait;
use redis::AsyncCommands;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

pub use redis::Script as RedisScript;

// =============================================================================
// Compression
// =============================================================================

#[cfg(feature = "compression")]
const COMPRESSED_LZ4_PREFIX: u8 = 0x01;
#[cfg(feature = "compression")]
const UNCOMPRESSED_PREFIX: u8 = 0x00;

/// Compression algorithm used for serialized values before storing in Redis.
///
/// When enabled, values are compressed after serialization and decompressed
/// before deserialization. This reduces network traffic and Redis memory usage
/// at the cost of some CPU overhead.
///
/// **Important:** all readers and writers for a given key must agree on the
/// compression setting. Changing the compression algorithm without migrating
/// existing data will cause deserialization failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compression {
    /// No compression (default). Values are stored as raw serialized bytes.
    #[default]
    None,

    /// LZ4 compression via `lz4_flex`. Very fast with reasonable compression
    /// ratios – well suited for low-latency workloads.
    ///
    /// Requires the `compression` feature flag.
    #[cfg(feature = "compression")]
    Lz4,
}

/// Configuration that controls when compression is applied.
#[derive(Debug, Clone)]
pub struct CompressionConfig {
    /// The compression algorithm to use.
    pub algorithm: Compression,

    /// Minimum payload size (in bytes, *after* serialization) below which
    /// compression is skipped. Small values rarely benefit from compression
    /// and the overhead can actually make them larger.
    ///
    /// Defaults to `256` bytes.
    pub min_size: usize,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            algorithm: Compression::None,
            min_size: 256,
        }
    }
}

impl CompressionConfig {
    /// Create a new compression config with the given algorithm and default
    /// minimum size (256 bytes).
    pub fn new(algorithm: Compression) -> Self {
        Self {
            algorithm,
            ..Default::default()
        }
    }

    /// Set the minimum payload size for compression.
    pub fn with_min_size(mut self, min_size: usize) -> Self {
        self.min_size = min_size;
        self
    }

    /// Compress a byte buffer according to this configuration.
    fn compress(&self, data: Vec<u8>) -> StoreResult<Vec<u8>> {
        match self.algorithm {
            Compression::None => Ok(data),
            #[cfg(feature = "compression")]
            Compression::Lz4 => {
                if data.len() < self.min_size {
                    let mut out = Vec::with_capacity(1 + data.len());
                    out.push(UNCOMPRESSED_PREFIX);
                    out.extend_from_slice(&data);
                    return Ok(out);
                }
                let compressed = lz4_flex::compress_prepend_size(&data);
                let mut out = Vec::with_capacity(1 + compressed.len());
                out.push(COMPRESSED_LZ4_PREFIX);
                out.extend_from_slice(&compressed);
                Ok(out)
            }
        }
    }

    /// Decompress a byte buffer according to this configuration.
    fn decompress(&self, data: &[u8]) -> StoreResult<Vec<u8>> {
        match self.algorithm {
            Compression::None => Ok(data.to_vec()),
            #[cfg(feature = "compression")]
            Compression::Lz4 => {
                if data.is_empty() {
                    return Ok(Vec::new());
                }
                match data[0] {
                    UNCOMPRESSED_PREFIX => Ok(data[1..].to_vec()),
                    COMPRESSED_LZ4_PREFIX => lz4_flex::decompress_size_prepended(&data[1..])
                        .map_err(|e| {
                            StoreError::DeserializationFailed(format!(
                                "LZ4 decompression failed: {}",
                                e
                            ))
                        }),
                    // No silent legacy fallback: MessagePack payloads can
                    // legitimately start with any byte (e.g. 0x00/0x01 for the
                    // integers 0/1), so guessing would corrupt reads. Data
                    // written without compression enabled must be migrated or
                    // read with a matching configuration.
                    prefix => Err(StoreError::DeserializationFailed(format!(
                        "Unknown compression prefix 0x{:02x}; value was likely written with a different compression configuration",
                        prefix
                    ))),
                }
            }
        }
    }
}

// =============================================================================
// Streams
// =============================================================================

/// A single entry to append to a Redis stream via [`RedisStore::xadd_batch`].
///
/// `fields` are written verbatim as the entry's field/value pairs; the stream
/// entry ID is server-assigned (`*`). Values are stored as-is, with no
/// MessagePack encoding or compression, so external consumers can read the
/// stream without knowledge of Stargate's internal value format.
#[derive(Debug, Clone)]
pub struct StreamEntry {
    pub fields: Vec<(String, String)>,
}

impl StreamEntry {
    pub fn new(fields: Vec<(String, String)>) -> Self {
        Self { fields }
    }
}

// =============================================================================
// RedisStore
// =============================================================================

/// Redis-backed implementation of the [`Store`] and [`AtomicStore`] traits.
///
/// `RedisStore` maintains a pool of Redis connections for high-throughput,
/// parallel I/O. By default, the pool contains 4 connections; this can be
/// customised via [`RedisPoolConfig`] when using [`RedisStore::with_config`].
///
/// ## Connection Pool
///
/// Each pool slot opens and validates its own multiplexed connection on demand. Multiple slots mean multiple TCP
/// sockets, which allows the OS and Redis server to process requests in parallel
/// rather than serialising them through a single socket.
///
/// ## Examples
///
/// ```rust,no_run
/// use store::{RedisStore, RedisPoolConfig};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// // Default pool (4 connections)
/// let store = RedisStore::new("redis://localhost:6379").await?;
///
/// // Custom pool size
/// let config = RedisPoolConfig::new(8);
/// let store = RedisStore::with_config("redis://localhost:6379", config).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct RedisStore {
    pool: RedisPool,
    compression: CompressionConfig,
    replication: Option<Replication>,
    key_prefix: String,
}

impl RedisStore {
    /// Create a new `RedisStore` with the default pool configuration (4 connections)
    /// and no compression.
    pub async fn new(url: &str) -> StoreResult<Self> {
        Self::with_config(url, RedisPoolConfig::default()).await
    }

    /// Create a new `RedisStore` with a custom pool configuration and no compression.
    pub async fn with_config(url: &str, config: RedisPoolConfig) -> StoreResult<Self> {
        if url.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Redis URL cannot be empty".to_string(),
            ));
        }

        let client = redis::Client::open(url).map_err(|e| {
            StoreError::ConnectionFailed(format!("Failed to create Redis client: {}", e))
        })?;

        Self::with_client(client, config)
    }

    /// Create a store from a client with prepared connection and TLS settings.
    pub fn with_client(client: redis::Client, config: RedisPoolConfig) -> StoreResult<Self> {
        Ok(Self::with_pool(RedisPool::server(client, config)?))
    }

    /// Create a store on a Redis Cluster. Each pool entry holds one socket
    /// per node and follows the cluster's topology from the seed nodes.
    pub fn with_cluster(nodes: RedisClusterNodes, config: RedisPoolConfig) -> StoreResult<Self> {
        Ok(Self::with_pool(RedisPool::cluster(nodes, config)?))
    }

    /// Create a pool that discovers its primary through Redis Sentinel.
    pub fn with_sentinel(
        nodes: super::sentinel::RedisSentinelNodes,
        config: RedisPoolConfig,
    ) -> StoreResult<Self> {
        Ok(Self::with_pool(RedisPool::sentinel(nodes, config)?))
    }

    fn with_pool(pool: RedisPool) -> Self {
        tracing::info!(
            "Redis store created with pool of {} connection(s)",
            pool.size()
        );
        Self {
            pool,
            compression: CompressionConfig::default(),
            replication: None,
            key_prefix: String::new(),
        }
    }

    pub fn with_replication(mut self, config: RedisReplicationConfig) -> StoreResult<Self> {
        let connection = self
            .pool
            .replication_connection(std::time::Duration::from_millis(
                config.timeout_ms.get().into(),
            ))?;
        self.replication = Some(Replication::new(connection, config));
        Ok(self)
    }

    /// Set a revocation value, optionally confirming it on replicas. A
    /// dropped standalone or Sentinel socket retries once: use only for revocation values
    /// that remain safe to overwrite, never for mutable application state.
    pub async fn set_confirmed<T: SerializeValue>(
        &self,
        key: &str,
        value: &T,
        ttl: u64,
    ) -> StoreResult<()> {
        self.validate_key(key)?;
        if ttl == 0 {
            return Err(StoreError::InvalidInput("TTL cannot be zero".into()));
        }
        let mut writes = redis::pipe();
        writes
            .cmd("SET")
            .arg(self.prefixed_key(key).as_ref())
            .arg(self.serialize(value)?)
            .arg("EX")
            .arg(ttl);
        self.write_confirmed::<()>(writes, true).await
    }

    pub async fn delete_confirmed(&self, key: &str) -> StoreResult<bool> {
        self.validate_key(key)?;
        let mut writes = redis::pipe();
        // If a previous deletion reached only the primary, a retry still
        // needs to advance this socket's replication offset.
        writes.cmd("EVAL").arg(
            "local deleted = redis.call('DEL', KEYS[1]);              if deleted == 0 then redis.call('SET', KEYS[1], ''); redis.call('DEL', KEYS[1]); end;              return deleted"
        ).arg(1).arg(self.prefixed_key(key).as_ref());
        self.write_confirmed::<i32>(writes, true)
            .await
            .map(|deleted| deleted > 0)
    }

    /// Commit a transaction and wait for the configured replicas, like
    /// [`Self::set_confirmed`].
    pub async fn commit_confirmed(&self, transaction: &Transaction) -> StoreResult<bool> {
        let retry = transaction.requirements.is_empty()
            && transaction
                .writes
                .iter()
                .all(|write| matches!(write, Write::Delete(_)));
        self.commit_confirmed_inner(transaction, retry).await
    }

    /// Reconstruct one atomic transaction for each attempt, followed by WAIT
    /// when enabled. The caller guarantees that each reconstruction is safe;
    /// an invalidation must generate a new value, never restore an old one.
    /// Conditional transactions are rejected before dispatch. Only a dropped
    /// standalone or Sentinel socket permits one retry; errors and timeouts do not.
    pub async fn commit_confirmed_rebuilt(
        &self,
        mut build: impl FnMut() -> StoreResult<Transaction>,
    ) -> StoreResult<bool> {
        let mut pipeline = || {
            let transaction = build()?;
            if !transaction.requirements.is_empty() {
                return Err(StoreError::InvalidInput(
                    "rebuilt confirmation cannot have requirements".into(),
                ));
            }
            self.transaction_pipeline(&transaction)
        };
        let applied = if let Some(replication) = &self.replication {
            replication.confirm_rebuilt::<i32>(&mut pipeline).await?
        } else {
            let (applied,): (i32,) = self.pool.get().query_rebuilt(&mut pipeline).await?;
            applied
        };
        Ok(applied == 1)
    }

    fn transaction_pipeline(&self, transaction: &Transaction) -> StoreResult<redis::Pipeline> {
        let (keys, args) = self.transaction_call(transaction)?;
        let mut writes = redis::pipe();
        writes
            .cmd("EVAL")
            .arg(TRANSACTION_LUA)
            .arg(keys.len())
            .arg(&keys)
            .arg(&args);
        Ok(writes)
    }

    async fn commit_confirmed_inner(
        &self,
        transaction: &Transaction,
        retry: bool,
    ) -> StoreResult<bool> {
        let writes = self.transaction_pipeline(transaction)?;
        self.write_confirmed::<i32>(writes, retry)
            .await
            .map(|applied| applied == 1)
    }

    /// A retry must send the whole write + WAIT pipeline on one socket. A
    /// bare WAIT on a replacement socket cannot confirm the earlier write.
    async fn write_confirmed<T: redis::FromRedisValue>(
        &self,
        writes: redis::Pipeline,
        retry: bool,
    ) -> StoreResult<T> {
        if let Some(replication) = &self.replication {
            return replication.confirm(writes, retry).await;
        }
        let mut connection = self.pool.get();
        if retry {
            connection = connection.retry_idempotent();
        }
        let (result,): (T,) = writes.query_async(&mut connection).await?;
        Ok(result)
    }

    /// The physical keys and the arguments of [`TRANSACTION_LUA`].
    fn transaction_call(
        &self,
        transaction: &Transaction,
    ) -> StoreResult<(Vec<String>, Vec<Vec<u8>>)> {
        transaction.validate()?;
        let encode = |value: &[u8]| self.compression.compress(value.to_vec());
        let mut keys = Vec::new();
        let mut args = vec![transaction.requirements.len().to_string().into_bytes()];
        for requirement in &transaction.requirements {
            keys.push(self.prefixed_key(requirement.key()).into_owned());
            let (kind, value) = match requirement {
                Requirement::Absent(_) => ("absent", Vec::new()),
                Requirement::Exists(_) => ("exists", Vec::new()),
                Requirement::Equals(_, value) => ("equals", encode(value)?),
            };
            args.extend([kind.as_bytes().to_vec(), value]);
        }
        for write in &transaction.writes {
            keys.push(self.prefixed_key(write.key()).into_owned());
            let (kind, value, ttl) = match write {
                Write::Set(_, value, ttl) => ("set", encode(value)?, *ttl),
                Write::Persist(_, value) => ("persist", encode(value)?, 0),
                Write::HashSet(_, _, value, ttl) => ("hset", encode(value)?, *ttl),
                Write::Replace(_, value) => ("replace", encode(value)?, 0),
                Write::Expire(_, ttl) => ("expire", Vec::new(), *ttl),
                Write::Delete(_) => ("delete", Vec::new(), 0),
            };
            args.extend([
                kind.as_bytes().to_vec(),
                value,
                ttl.to_string().into_bytes(),
                match write {
                    Write::HashSet(_, field, ..) => field.as_bytes().to_vec(),
                    _ => Vec::new(),
                },
            ]);
        }
        Ok((keys, args))
    }

    /// Set the operator prefix for state keys (empty by default). It is
    /// prepended before the `stargate:v1:` root from [`crate::keys`]; stream
    /// methods always use the explicit stream name without it.
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.key_prefix = prefix.into();
        self
    }

    /// Convert a logical key from [`crate::keys`] for raw commands and Lua
    /// scripts. Call exactly once at the dispatch boundary; never prefix hash
    /// fields.
    pub fn prefixed_key<'a>(&self, key: &'a str) -> Cow<'a, str> {
        if self.key_prefix.is_empty() {
            Cow::Borrowed(key)
        } else {
            Cow::Owned(format!("{}{}", self.key_prefix, key))
        }
    }

    /// Enable compression on this store.
    ///
    /// Returns `self` for builder-style chaining:
    ///
    /// ```rust,no_run
    /// # use store::{RedisStore, CompressionConfig, Compression};
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let store = RedisStore::new("redis://localhost:6379")
    ///     .await?
    ///     .with_compression(CompressionConfig::new(Compression::None));
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_compression(mut self, config: CompressionConfig) -> Self {
        self.compression = config;
        self
    }

    /// Return a reference to the current compression configuration.
    pub fn compression(&self) -> &CompressionConfig {
        &self.compression
    }

    /// Get a connection from the pool for use with Lua scripts or raw commands.
    ///
    /// The returned connection is a cheap Arc-clone of one of the pooled
    /// connections, selected via round-robin. It can be used directly with the
    /// `redis` crate's async command API, and records each command it issues in
    /// the current [`crate::observe`] counting scope. Raw state commands must use
    /// [`Self::prefixed_key`]; stream commands use their explicit names.
    pub fn get_connection(&self) -> RedisConnection {
        self.pool.get()
    }

    /// Return the number of connections in the pool.
    pub fn pool_size(&self) -> usize {
        self.pool.size()
    }

    /// Validate key is not empty
    fn validate_key(&self, key: &str) -> StoreResult<()> {
        if key.trim().is_empty() {
            return Err(StoreError::InvalidInput("Key cannot be empty".to_string()));
        }
        Ok(())
    }

    /// Validate field is not empty
    fn validate_field(&self, field: &str) -> StoreResult<()> {
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Field cannot be empty".to_string(),
            ));
        }
        Ok(())
    }

    fn serialize<T: SerializeValue>(&self, value: &T) -> StoreResult<Vec<u8>> {
        let raw = rmp_serde::to_vec(value).map_err(|e| {
            StoreError::SerializationFailed(format!("Failed to serialize value: {}", e))
        })?;
        self.compression.compress(raw)
    }

    fn deserialize<T: DeserializeValue>(&self, data: &[u8]) -> StoreResult<T> {
        let decompressed = self.compression.decompress(data)?;
        rmp_serde::from_slice(&decompressed).map_err(|e| {
            StoreError::DeserializationFailed(format!("Failed to deserialize value: {}", e))
        })
    }

    pub(super) fn stream_connection(&self) -> RedisConnection {
        self.pool.get()
    }

    /// Append a batch of entries to a Redis stream in a single pipelined round
    /// trip (one `XADD` per entry).
    ///
    /// When `approx_maxlen` is `Some(n)` the stream is approximately capped to
    /// its most recent ~`n` entries via `MAXLEN ~`, which lets Redis trim whole
    /// macro-nodes for near-zero cost; `None` leaves the stream untrimmed.
    ///
    /// Returned stream IDs are discarded (each command is pipelined with
    /// `.ignore()`), so the whole batch resolves to `()` on success. The call is
    /// atomic only at the network level: either the pipeline round trip succeeds
    /// and every entry is appended, or it errors and the caller should retry.
    pub async fn xadd_batch(
        &self,
        stream: &str,
        approx_maxlen: Option<usize>,
        entries: &[StreamEntry],
    ) -> StoreResult<()> {
        self.validate_key(stream)?;
        if entries.is_empty() {
            return Ok(());
        }

        let mut pipe = redis::pipe();
        for entry in entries {
            if entry.fields.is_empty() {
                return Err(StoreError::InvalidInput(
                    "Stream entry must have at least one field".to_string(),
                ));
            }
            let mut cmd = redis::cmd("XADD");
            cmd.arg(stream);
            if let Some(maxlen) = approx_maxlen {
                cmd.arg("MAXLEN").arg("~").arg(maxlen);
            }
            cmd.arg("*");
            for (field, value) in &entry.fields {
                cmd.arg(field).arg(value);
            }
            pipe.add_command(cmd).ignore();
        }

        let mut con = self.pool.get();
        pipe.query_async::<()>(&mut con)
            .await
            .map_err(StoreError::from)?;
        Ok(())
    }
}

// =============================================================================
// Store trait implementation
// =============================================================================

#[async_trait]
impl Store for RedisStore {
    async fn ping(&self) -> StoreResult<()> {
        let mut con = self.pool.get();
        redis::cmd("PING")
            .query_async::<String>(&mut con)
            .await
            .map(|_| ())
            .map_err(StoreError::from)
    }

    async fn get<T: DeserializeValue>(&self, key: &str) -> StoreResult<Option<T>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.revocation_read();

        let value: Option<Vec<u8>> = con.get(key).await.map_err(StoreError::from)?;

        match value {
            Some(v) => {
                let deserialized = self.deserialize(&v)?;
                Ok(Some(deserialized))
            }
            None => Ok(None),
        }
    }

    async fn get_unless<T: DeserializeValue>(
        &self,
        key: &str,
        absent_key: &str,
    ) -> StoreResult<Option<T>> {
        self.validate_key(key)?;
        self.validate_key(absent_key)?;
        if crate::keys::slot(key) != crate::keys::slot(absent_key) {
            return Err(StoreError::InvalidInput(
                "Read keys must share a hash tag".into(),
            ));
        }
        let mut con = self.pool.get();
        let value: Option<Vec<u8>> = GET_UNLESS_SCRIPT
            .key(self.prefixed_key(key).as_ref())
            .key(self.prefixed_key(absent_key).as_ref())
            .invoke_async(&mut con)
            .await
            .map_err(StoreError::from)?;
        value.map(|value| self.deserialize(&value)).transpose()
    }

    async fn take<T: DeserializeValue>(&self, key: &str) -> StoreResult<Option<T>> {
        self.validate_key(key)?;
        let key = self.prefixed_key(key);
        let mut con = self.pool.get();
        let value: Option<Vec<u8>> = redis::cmd("GETDEL")
            .arg(key.as_ref())
            .query_async(&mut con)
            .await
            .map_err(|e| StoreError::RedisFailed(format!("Failed to take key '{}': {}", key, e)))?;
        value.map(|data| self.deserialize(&data)).transpose()
    }

    async fn set<T: SerializeValue>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<()> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        let serialized_value = self.serialize(value)?;

        if let Some(ttl) = ttl {
            let _: () = con
                .set_ex(key, serialized_value, ttl)
                .await
                .map_err(StoreError::from)?;
        } else {
            let _: () = con
                .set(key, serialized_value)
                .await
                .map_err(StoreError::from)?;
        }

        Ok(())
    }

    async fn set_if_absent<T: SerializeValue>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();
        let serialized_value = self.serialize(value)?;
        let mut command = redis::cmd("SET");
        command.arg(key).arg(serialized_value).arg("NX");
        if let Some(ttl) = ttl {
            command.arg("EX").arg(ttl);
        }

        command
            .query_async::<Option<String>>(&mut con)
            .await
            .map(|result| result.is_some())
            .map_err(StoreError::from)
    }

    async fn delete(&self, key: &str) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.get();

        let result: i32 = con.del(key).await.map_err(StoreError::from)?;

        Ok(result > 0)
    }

    async fn exists(&self, key: &str) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.revocation_read();

        let result: bool = con.exists(key).await.map_err(StoreError::from)?;

        Ok(result)
    }

    async fn hset<T: SerializeValue>(
        &self,
        key: &str,
        field: &str,
        value: &T,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();
        self.validate_field(field)?;

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        let serialized_value = self.serialize(value)?;

        // Fast path: plain HSET when no TTL is needed. Works on any Redis
        // version and clears any existing field TTL, matching MemoryStore.
        let added: i32 = if let Some(ttl) = ttl {
            // HSET + HEXPIRE atomically via Lua (HEXPIRE requires Redis >= 7.4).
            HSET_WITH_TTL_SCRIPT
                .key(key)
                .arg(field)
                .arg(serialized_value)
                .arg(ttl)
                .invoke_async(&mut con)
                .await
                .map_err(StoreError::from)?
        } else {
            con.hset(key, field, serialized_value)
                .await
                .map_err(StoreError::from)?
        };

        // HSET returns 1 when the field was newly created, 0 on overwrite —
        // same contract as MemoryStore::hset.
        Ok(added == 1)
    }

    async fn hget<T: DeserializeValue>(&self, key: &str, field: &str) -> StoreResult<Option<T>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();
        self.validate_field(field)?;

        let mut con = self.pool.get();

        let value: Option<Vec<u8>> = con.hget(key, field).await.map_err(StoreError::from)?;

        match value {
            Some(v) => {
                let deserialized = self.deserialize(&v)?;
                Ok(Some(deserialized))
            }
            None => Ok(None),
        }
    }

    async fn hdel(&self, key: &str, field: &str) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();
        self.validate_field(field)?;

        let mut con = self.pool.get();

        if revocation_retries_enabled() {
            con = con.retry_idempotent();
        }
        let result: i32 = con.hdel(key, field).await?;

        Ok(result > 0)
    }

    async fn hgetall<T: DeserializeValue>(&self, key: &str) -> StoreResult<HashMap<String, T>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.revocation_read();

        let hash_data: HashMap<String, Vec<u8>> =
            con.hgetall(key).await.map_err(StoreError::from)?;

        let mut result = HashMap::with_capacity(hash_data.len());

        for (field, value) in &hash_data {
            let deserialized = self.deserialize(value).map_err(|e| {
                StoreError::DeserializationFailed(format!(
                    "Failed to deserialize field '{}' from key '{}': {}",
                    field, key, e
                ))
            })?;
            result.insert(field.clone(), deserialized);
        }

        Ok(result)
    }

    async fn hexists(&self, key: &str, field: &str) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();
        self.validate_field(field)?;

        let mut con = self.pool.get();

        let result: bool = con.hexists(key, field).await.map_err(StoreError::from)?;

        Ok(result)
    }

    async fn hkeys(&self, key: &str) -> StoreResult<Vec<String>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.revocation_read();

        let result: Vec<String> = con.hkeys(key).await.map_err(StoreError::from)?;

        Ok(result)
    }

    async fn hvals<T: DeserializeValue>(&self, key: &str) -> StoreResult<Vec<T>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.get();

        let values: Vec<Vec<u8>> = con.hvals(key).await.map_err(StoreError::from)?;

        let mut result = Vec::with_capacity(values.len());

        for (index, value) in values.iter().enumerate() {
            let deserialized = self.deserialize(value.as_slice()).map_err(|e| {
                StoreError::DeserializationFailed(format!(
                    "Failed to deserialize value at index {} from key '{}': {}",
                    index, key, e
                ))
            })?;
            result.push(deserialized);
        }

        Ok(result)
    }

    async fn hlen(&self, key: &str) -> StoreResult<usize> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.get();

        let len: usize = con.hlen(key).await.map_err(StoreError::from)?;

        Ok(len)
    }

    async fn compare_and_swap<T: SerializeValue>(
        &self,
        key: &str,
        expected: &T,
        new: &T,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        let expected_serialized = self.serialize(expected)?;
        let new_serialized = self.serialize(new)?;

        let ttl_str = ttl.map_or("nil".to_string(), |t| t.to_string());

        let result: i32 = CAS_SCRIPT
            .key(key)
            .arg(expected_serialized)
            .arg(new_serialized)
            .arg(ttl_str)
            .invoke_async(&mut con)
            .await
            .map_err(StoreError::from)?;

        Ok(result == 1)
    }

    async fn commit(&self, transaction: &Transaction) -> StoreResult<bool> {
        let (keys, args) = self.transaction_call(transaction)?;
        let mut invocation = TRANSACTION_SCRIPT.prepare_invoke();
        for key in &keys {
            invocation.key(key);
        }
        for arg in &args {
            invocation.arg(arg.as_slice());
        }
        let mut con = self.pool.get();
        let applied: i32 = invocation
            .invoke_async(&mut con)
            .await
            .map_err(StoreError::from)?;
        Ok(applied == 1)
    }
}

// =============================================================================
// Batch operations
// =============================================================================

/// One serialized `batch_set` entry: physical key, value, TTL.
type BatchSetOperation = (String, Vec<u8>, Option<u64>);

impl RedisStore {
    /// Batch get in one MGET round trip per hash tag.
    ///
    /// Fails on the first invalid key or unreadable value.
    pub async fn batch_get<T: DeserializeValue>(
        &self,
        keys: &[&str],
    ) -> StoreResult<Vec<Option<T>>> {
        for key in keys {
            self.validate_key(key)?;
        }
        if keys.is_empty() {
            return Ok(Vec::new());
        }

        let physical = self.physical_keys(keys);
        let groups = group_by_slot(&physical);
        let mut con = self.pool.get();
        let mut values: Vec<Option<Vec<u8>>> = vec![None; keys.len()];
        for indices in groups.values() {
            let group_keys: Vec<&str> = indices.iter().map(|&i| physical[i].as_ref()).collect();
            let group_values: Vec<Option<Vec<u8>>> =
                con.mget(group_keys).await.map_err(StoreError::from)?;
            for (&index, value) in indices.iter().zip(group_values) {
                values[index] = value;
            }
        }

        let mut results = Vec::with_capacity(values.len());
        for (key, value) in keys.iter().zip(values) {
            match value {
                Some(v) => {
                    let deserialized = self.deserialize(&v).map_err(|e| {
                        StoreError::DeserializationFailed(format!(
                            "Failed to deserialize key '{}': {}",
                            key, e
                        ))
                    })?;
                    results.push(Some(deserialized));
                }
                None => results.push(None),
            }
        }

        Ok(results)
    }

    /// Batch set in one pipelined round trip per hash tag.
    ///
    /// Fails on the first invalid key, zero TTL, or unserializable value.
    pub async fn batch_set<T: SerializeValue>(
        &self,
        operations: &[(&str, &T, Option<u64>)],
    ) -> StoreResult<()> {
        if operations.is_empty() {
            return Ok(());
        }

        let mut groups: BTreeMap<String, Vec<BatchSetOperation>> = BTreeMap::new();
        for &(key, value, ttl) in operations {
            self.validate_key(key)?;
            if ttl == Some(0) {
                return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
            }
            let serialized = self.serialize(value)?;
            let physical = self.prefixed_key(key).into_owned();
            groups
                .entry(crate::keys::slot(&physical).to_string())
                .or_default()
                .push((physical, serialized, ttl));
        }

        let mut con = self.pool.get();
        for operations in groups.values() {
            let mut pipe = redis::pipe();
            for (key, serialized, ttl) in operations {
                match ttl {
                    Some(ttl) => pipe.set_ex(key, serialized, *ttl).ignore(),
                    None => pipe.set(key, serialized).ignore(),
                };
            }
            pipe.query_async::<()>(&mut con)
                .await
                .map_err(StoreError::from)?;
        }

        Ok(())
    }

    /// Batch delete in one pipelined round trip per hash tag.
    /// Returns whether each key existed.
    pub async fn batch_delete(&self, keys: &[&str]) -> StoreResult<Vec<bool>> {
        for key in keys {
            self.validate_key(key)?;
        }
        if keys.is_empty() {
            return Ok(Vec::new());
        }

        let physical = self.physical_keys(keys);
        let groups = group_by_slot(&physical);
        let mut con = self.pool.get();
        let mut deleted = vec![false; keys.len()];
        for indices in groups.values() {
            let mut pipe = redis::pipe();
            for &index in indices {
                pipe.del(physical[index].as_ref());
            }
            let group_deleted: Vec<i32> =
                pipe.query_async(&mut con).await.map_err(StoreError::from)?;
            for (&index, count) in indices.iter().zip(group_deleted) {
                deleted[index] = count > 0;
            }
        }

        Ok(deleted)
    }

    /// Batch exists in one pipelined round trip per hash tag.
    pub async fn batch_exists(&self, keys: &[&str]) -> StoreResult<Vec<bool>> {
        for key in keys {
            self.validate_key(key)?;
        }
        if keys.is_empty() {
            return Ok(Vec::new());
        }

        let physical = self.physical_keys(keys);
        let groups = group_by_slot(&physical);
        let mut con = self.pool.get();
        let mut exists = vec![false; keys.len()];
        for indices in groups.values() {
            let mut pipe = redis::pipe();
            for &index in indices {
                pipe.exists(physical[index].as_ref());
            }
            let group_exists: Vec<bool> =
                pipe.query_async(&mut con).await.map_err(StoreError::from)?;
            for (&index, value) in indices.iter().zip(group_exists) {
                exists[index] = value;
            }
        }

        Ok(exists)
    }

    fn physical_keys<'k>(&self, keys: &[&'k str]) -> Vec<Cow<'k, str>> {
        keys.iter().map(|key| self.prefixed_key(key)).collect()
    }
}

/// Indices of `keys` grouped by slot, preserving the caller's order inside
/// each group. One group means one command, as for keys of a single entity.
fn group_by_slot<'a>(keys: &'a [Cow<'a, str>]) -> BTreeMap<&'a str, Vec<usize>> {
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, key) in keys.iter().enumerate() {
        groups
            .entry(crate::keys::slot(key.as_ref()))
            .or_default()
            .push(index);
    }
    groups
}

// =============================================================================
// AtomicStore trait implementation
// =============================================================================

#[async_trait]
impl AtomicStore for RedisStore {
    async fn get_i64(&self, key: &str) -> StoreResult<Option<i64>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        let mut con = self.pool.get();

        let value: Option<i64> = con.get(key).await.map_err(StoreError::from)?;

        Ok(value)
    }

    async fn set_i64(&self, key: &str, value: i64, ttl: Option<u64>) -> StoreResult<()> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        if let Some(ttl) = ttl {
            let _: () = con
                .set_ex(key, value, ttl)
                .await
                .map_err(StoreError::from)?;
        } else {
            let _: () = con.set(key, value).await.map_err(StoreError::from)?;
        }

        Ok(())
    }

    async fn incr_i64(&self, key: &str, by: i64, ttl: Option<u64>) -> StoreResult<Option<i64>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        // Fast path: use native INCRBY when no TTL is needed (avoids Lua overhead)
        if ttl.is_none() {
            let new_value: i64 = con.incr(key, by).await.map_err(StoreError::from)?;
            return Ok(Some(new_value));
        }

        // Slow path: use Lua script for atomic INCRBY + EXPIRE
        let ttl_str = ttl.map_or("nil".to_string(), |t| t.to_string());

        let new_value: i64 = INCR_SCRIPT
            .key(key)
            .arg(by)
            .arg(ttl_str)
            .invoke_async(&mut con)
            .await
            .map_err(StoreError::from)?;

        Ok(Some(new_value))
    }

    async fn decr_i64(&self, key: &str, by: i64, ttl: Option<u64>) -> StoreResult<Option<i64>> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        // Fast path: use native DECRBY when no TTL is needed (avoids Lua overhead)
        if ttl.is_none() {
            let new_value: i64 = con.decr(key, by).await.map_err(StoreError::from)?;
            return Ok(Some(new_value));
        }

        // Slow path: use Lua script for atomic DECRBY + EXPIRE
        let ttl_str = ttl.map_or("nil".to_string(), |t| t.to_string());

        let new_value: i64 = DECR_SCRIPT
            .key(key)
            .arg(by)
            .arg(ttl_str)
            .invoke_async(&mut con)
            .await
            .map_err(StoreError::from)?;

        Ok(Some(new_value))
    }

    async fn compare_and_swap_i64(
        &self,
        key: &str,
        old: i64,
        new: i64,
        ttl: Option<u64>,
    ) -> StoreResult<bool> {
        self.validate_key(key)?;
        let physical_key = self.prefixed_key(key);
        let key = physical_key.as_ref();

        if ttl == Some(0) {
            return Err(StoreError::InvalidInput("TTL cannot be zero".to_string()));
        }

        let mut con = self.pool.get();

        let ttl_str = ttl.map_or("nil".to_string(), |t| t.to_string());

        let result: i32 = CAS_I64_SCRIPT
            .key(key)
            .arg(old)
            .arg(new)
            .arg(ttl_str)
            .invoke_async(&mut con)
            .await
            .map_err(StoreError::from)?;

        Ok(result == 1)
    }
}
