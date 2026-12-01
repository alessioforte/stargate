use super::settings::Topology;
use std::{num::NonZeroU32, sync::OnceLock, time::Duration};
use store::{Compression, CompressionConfig, RedisPoolConfig, RedisStore};
use tokio::sync::OnceCell;

static SECURITY_TIMEOUT: OnceLock<Duration> = OnceLock::new();
static STORE: OnceCell<RedisStore> = OnceCell::const_new();

pub async fn init() -> anyhow::Result<&'static RedisStore> {
    STORE
        .get_or_try_init(|| async {
            let key_prefix = key_prefix()?;
            let timeout = security_timeout()?;
            let replication = replication_config()?;
            #[cfg(feature = "redis-compression")]
            let com = Compression::Lz4;
            #[cfg(not(feature = "redis-compression"))]
            let com = Compression::None;
            let com_config = CompressionConfig::new(com);
            let mut store = connect(pool_config()?)?
                .with_compression(com_config)
                .with_key_prefix(key_prefix);
            if let Some(replication) = replication {
                store = store.with_replication(replication)?;
            }
            telemetry::register();
            let _ = SECURITY_TIMEOUT.set(timeout);
            tracing::info!(
                "Redis store initialized with pool of {} connection(s)",
                store.pool_size()
            );
            Ok(store)
        })
        .await
}

/// A store on the configured topology (`REDIS_MODE`, `REDIS_URL`, credentials
/// and TLS) with `config`, before the prefix and compression are applied.
pub(crate) fn connect(config: RedisPoolConfig) -> anyhow::Result<RedisStore> {
    Ok(match super::settings::topology_from_env()? {
        Topology::Standalone(client) => RedisStore::with_client(client, config)?,
        Topology::Cluster(nodes) => RedisStore::with_cluster(nodes, config)?,
        Topology::Sentinel(nodes) => RedisStore::with_sentinel(nodes, config)?,
    })
}

fn pool_config() -> Result<RedisPoolConfig, crate::conf::env::EnvError> {
    Ok(RedisPoolConfig::new(pool_size()?).with_connection_timeout(Some(connect_timeout()?)))
}

/// Opening a connection: TCP, TLS and authentication, per attempt. It is
/// separate from the response timeout and from request budgets, which also
/// bound a connection opened for a request.
fn connect_timeout() -> Result<Duration, crate::conf::env::EnvError> {
    crate::conf::env::parse_or("REDIS_CONNECT_TIMEOUT_MS", NonZeroU32::new(250).unwrap())
        .map(|ms| Duration::from_millis(ms.get().into()))
}

pub fn use_store() -> &'static RedisStore {
    STORE
        .get()
        .expect("Redis store not initialized. Call init() first")
}

pub async fn ping() -> anyhow::Result<()> {
    let store = STORE
        .get()
        .ok_or_else(|| anyhow::anyhow!("Redis store not initialized"))?;
    // The diagnostics have their own budget and still report Redis failures
    // after a fail-open ingress check consumed the request's budget.
    store::with_request_budget(Some(Duration::from_secs(1)), store::Store::ping(store)).await?;
    Ok(())
}

pub async fn save() {
    // Redis is persistent; nothing to do on shutdown
    tracing::info!("Redis store: no shutdown save needed");
}

fn security_timeout() -> Result<Duration, crate::conf::env::EnvError> {
    crate::conf::env::parse_or("REDIS_SECURITY_TIMEOUT_MS", NonZeroU32::new(1000).unwrap())
        .map(|ms| Duration::from_millis(ms.get().into()))
}

fn replication_config() -> Result<Option<store::RedisReplicationConfig>, crate::conf::env::EnvError>
{
    use crate::conf::env::parse_or;

    let replicas = parse_or("REDIS_WAIT_REPLICAS", 0u32)?;
    let timeout_ms = parse_or("REDIS_WAIT_TIMEOUT_MS", NonZeroU32::new(250).unwrap())?;
    let fail_on_timeout = parse_or("REDIS_WAIT_FAIL_ON_TIMEOUT", true)?;
    Ok(
        NonZeroU32::new(replicas).map(|replicas| store::RedisReplicationConfig {
            replicas,
            timeout_ms,
            fail_on_timeout,
            on_timeout: telemetry::replication_timeout,
        }),
    )
}

pub(crate) async fn with_security_budget<T>(
    elapsed: Duration,
    future: impl Future<Output = T>,
) -> T {
    let budget = SECURITY_TIMEOUT
        .get()
        .copied()
        .unwrap_or(Duration::from_secs(1));
    store::with_request_budget(Some(budget.saturating_sub(elapsed)), future).await
}

mod telemetry {
    use opentelemetry::{KeyValue, metrics::Counter};
    use std::sync::LazyLock;

    static REPLICATION_TIMEOUT: LazyLock<Counter<u64>> = LazyLock::new(|| {
        crate::obs::telemetry::meter()
            .u64_counter("stargate.store.redis.replication_timeouts")
            .with_description("Confirmed Redis writes whose WAIT did not reach the replica target")
            .build()
    });

    pub(super) fn register() {
        crate::obs::telemetry::meter()
            .u64_observable_counter("stargate.store.redis.incompatible_connections")
            .with_description("Redis connections rejected for lacking HEXPIRE capability")
            .with_callback(|observer| observer.observe(store::incompatible_connections(), &[]))
            .build();
    }

    pub(super) fn replication_timeout(fail: bool) {
        let outcome = if fail { "error" } else { "warn" };
        REPLICATION_TIMEOUT.add(1, &[KeyValue::new("stargate.outcome", outcome)]);
    }
}

/// The operator prefix sits before the `stargate:v1:` schema root. Braces are
/// rejected: Redis hashes the first `{...}` pair of the physical key, so a
/// prefix such as `{stargate}:` would put every key in one Cluster slot.
fn key_prefix() -> Result<String, crate::conf::env::EnvError> {
    let prefix = crate::conf::env::parse_or::<String>("REDIS_KEY_PREFIX", String::new())?;
    if prefix.contains(['{', '}']) {
        return Err(crate::conf::env::EnvError::Parse {
            name: "REDIS_KEY_PREFIX".to_string(),
            value: prefix,
            message: "must not contain '{' or '}': a hash tag in the operator prefix would put every state key in one Redis Cluster slot".to_string(),
        });
    }
    Ok(prefix)
}

fn pool_size() -> Result<usize, crate::conf::env::EnvError> {
    crate::conf::env::parse_or::<std::num::NonZeroUsize>(
        "REDIS_POOL_SIZE",
        std::num::NonZeroUsize::new(4).unwrap(),
    )
    .map(std::num::NonZeroUsize::get)
}

#[cfg(test)]
mod pool_tests {
    #[test]
    fn invalid_pool_sizes_fail_with_the_variable_name() {
        const CHILD: &str = "STARGATE_TEST_REDIS_POOL_SIZE";
        if let Ok(expected) = std::env::var(CHILD) {
            match super::pool_size() {
                Ok(actual) => assert_eq!(actual.to_string(), expected),
                Err(error) => {
                    assert_eq!(expected, "error");
                    assert!(error.to_string().contains("REDIS_POOL_SIZE"));
                }
            }
            return;
        }
        for (value, expected) in [
            (None, "4"),
            (Some("3"), "3"),
            (Some("0"), "error"),
            (Some("-1"), "error"),
            (Some(""), "error"),
            (Some("invalid"), "error"),
        ] {
            let output = crate::conf::child_test::run(
                "data::store::redis::pool_tests::invalid_pool_sizes_fail_with_the_variable_name",
                |command| {
                    command.env(CHILD, expected);
                    if let Some(value) = value {
                        command.env("REDIS_POOL_SIZE", value);
                    } else {
                        command.env_remove("REDIS_POOL_SIZE");
                    }
                },
            );
            assert!(
                output.status.success(),
                "{value:?}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[cfg(test)]
mod prefix_tests {
    #[test]
    fn key_prefix_rejects_hash_tags() {
        const CHILD: &str = "STARGATE_TEST_REDIS_KEY_PREFIX";
        if let Ok(expected) = std::env::var(CHILD) {
            match super::key_prefix() {
                Ok(actual) => assert_eq!(actual, expected),
                Err(error) => {
                    assert_eq!(expected, "error");
                    assert!(error.to_string().contains("REDIS_KEY_PREFIX"));
                }
            }
            return;
        }
        for (value, expected) in [
            (None, ""),
            (Some("tenant:"), "tenant:"),
            (Some("{stargate}:"), "error"),
            (Some("tenant:{tag}:"), "error"),
            (Some("tenant}:"), "error"),
        ] {
            let output = crate::conf::child_test::run(
                "data::store::redis::prefix_tests::key_prefix_rejects_hash_tags",
                |command| {
                    command.env(CHILD, expected);
                    if let Some(value) = value {
                        command.env("REDIS_KEY_PREFIX", value);
                    } else {
                        command.env_remove("REDIS_KEY_PREFIX");
                    }
                },
            );
            assert!(
                output.status.success(),
                "{value:?}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[cfg(test)]
mod security_settings_tests {
    use super::{replication_config, security_timeout};

    #[test]
    fn startup_validates_security_budget_and_replication_settings() {
        const TEST_VAR: &str = "STARGATE_TEST_REDIS_SETTING";
        const EXPECTED: &str = "STARGATE_TEST_REDIS_SETTING_EXPECTED";
        const SECURITY: &str = "REDIS_SECURITY_TIMEOUT_MS";
        const REPLICAS: &str = "REDIS_WAIT_REPLICAS";
        const TIMEOUT: &str = "REDIS_WAIT_TIMEOUT_MS";
        const FAIL: &str = "REDIS_WAIT_FAIL_ON_TIMEOUT";

        if let Ok(name) = std::env::var(TEST_VAR) {
            let expected = std::env::var(EXPECTED).unwrap();
            let actual = if name == SECURITY {
                security_timeout().map(|timeout| timeout.as_millis().to_string())
            } else {
                replication_config().map(|config| match config {
                    None => "disabled".to_string(),
                    Some(config) => format!(
                        "{}/{}/{}",
                        config.replicas, config.timeout_ms, config.fail_on_timeout,
                    ),
                })
            };
            match actual {
                Ok(actual) => assert_eq!(actual, expected),
                Err(error) => {
                    assert_eq!(expected, "error");
                    assert!(error.to_string().contains(&name));
                }
            }
            return;
        }

        for (name, value, expected) in [
            (SECURITY, None, "1000"),
            (SECURITY, Some("500"), "500"),
            (SECURITY, Some("0"), "error"),
            (SECURITY, Some("-1"), "error"),
            (SECURITY, Some(""), "error"),
            (SECURITY, Some("invalid"), "error"),
            (REPLICAS, None, "disabled"),
            (REPLICAS, Some("0"), "disabled"),
            (REPLICAS, Some("2"), "2/250/true"),
            (REPLICAS, Some("-1"), "error"),
            (REPLICAS, Some("invalid"), "error"),
            (TIMEOUT, None, "2/250/true"),
            (TIMEOUT, Some("750"), "2/750/true"),
            (TIMEOUT, Some("0"), "error"),
            (TIMEOUT, Some("-1"), "error"),
            (TIMEOUT, Some(""), "error"),
            (TIMEOUT, Some("invalid"), "error"),
            (FAIL, Some("true"), "2/250/true"),
            (FAIL, Some("false"), "2/250/false"),
            (FAIL, Some("invalid"), "error"),
        ] {
            let output = crate::conf::child_test::run(
                "data::store::redis::security_settings_tests::startup_validates_security_budget_and_replication_settings",
                |command| {
                    command.env(TEST_VAR, name).env(EXPECTED, expected);
                    for setting in [SECURITY, REPLICAS, TIMEOUT, FAIL] {
                        command.env_remove(setting);
                    }
                    if matches!(name, TIMEOUT | FAIL) {
                        command.env(REPLICAS, "2");
                    }
                    if let Some(value) = value {
                        command.env(name, value);
                    }
                },
            );
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
                "{name}={value:?}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }
}

#[cfg(test)]
mod connect_timeout_tests {
    use std::time::{Duration, Instant};

    /// A server that accepts TCP and never answers, so opening a connection
    /// lasts exactly the connect timeout, in every topology.
    #[test]
    fn the_connect_timeout_reaches_every_topology() {
        const EXPECTED: &str = "STARGATE_TEST_REDIS_CONNECT_TIMEOUT";
        if let Ok(expected) = std::env::var(EXPECTED) {
            let mode = std::env::var("REDIS_MODE").unwrap();
            if expected == "error" {
                let error = super::pool_config().map(drop).map_err(anyhow::Error::from);
                let error = error.and_then(|()| super::connect(super::pool_config()?).map(drop));
                let error = error.unwrap_err().to_string();
                let variable = if std::env::var_os("REDIS_CONNECT_TIMEOUT_MS").is_some() {
                    "REDIS_CONNECT_TIMEOUT_MS"
                } else {
                    "REDIS_MODE"
                };
                assert!(error.contains(variable), "{mode}: {error}");
                return;
            }
            crate::srv::tls::install_crypto_provider();
            let expected = Duration::from_millis(expected.parse().unwrap());
            let elapsed = tokio::runtime::Runtime::new().unwrap().block_on(async {
                let store = super::connect(super::pool_config().unwrap()).unwrap();
                let started = Instant::now();
                store::Store::ping(&store).await.unwrap_err();
                started.elapsed()
            });
            assert!(
                elapsed >= expected && elapsed < expected + Duration::from_millis(500),
                "{mode}: opening took {elapsed:?}, expected {expected:?}"
            );
            return;
        }

        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("redis://127.0.0.1:{}", silent.local_addr().unwrap().port());
        let cases = [
            ("standalone", None, "250"),
            ("standalone", Some("600"), "600"),
            ("cluster", None, "250"),
            ("cluster", Some("600"), "600"),
            ("standalone", Some("0"), "error"),
            ("cluster", Some("0"), "error"),
            ("cluster", Some("-1"), "error"),
            ("cluster", Some(""), "error"),
            ("cluster", Some("1s"), "error"),
            ("sentinel", None, "250"),
            ("sentinel", Some("600"), "600"),
            ("replicated", None, "error"),
        ];
        for (mode, value, expected) in cases {
            for scheme in ["redis", "rediss"] {
                let url = url.replacen("redis://", &format!("{scheme}://user:secret@"), 1);
                let output = crate::conf::child_test::run(
                    "data::store::redis::connect_timeout_tests::the_connect_timeout_reaches_every_topology",
                    |command| {
                        command
                            .env(EXPECTED, expected)
                            .env("REDIS_MODE", mode)
                            .env("REDIS_URL", &url)
                            .env("REDIS_SENTINEL_URLS", &url)
                            .env("REDIS_SENTINEL_MASTER", "sessions");
                        for name in [
                            "REDIS_USERNAME",
                            "REDIS_PASSWORD",
                            "REDIS_CA_FILE",
                            "REDIS_SENTINEL_USERNAME",
                            "REDIS_SENTINEL_PASSWORD",
                            "REDIS_SENTINEL_CA_FILE",
                        ] {
                            command.env_remove(name);
                        }
                        match value {
                            Some(value) => command.env("REDIS_CONNECT_TIMEOUT_MS", value),
                            None => command.env_remove("REDIS_CONNECT_TIMEOUT_MS"),
                        };
                    },
                );
                assert!(
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
                    "{mode} {value:?}: {} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
        drop(silent);
    }
}
