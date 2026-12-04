//! Redis topology, connection and TLS settings for the selected state-store backend.

use anyhow::{Context, Result, bail};
use redis::{ConnectionAddr, ConnectionInfo, IntoConnectionInfo, TlsCertificates};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use std::path::Path;

/// How Stargate reaches Redis (`REDIS_MODE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Standalone,
    Cluster,
    Sentinel,
}

impl std::str::FromStr for Mode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "standalone" => Ok(Self::Standalone),
            "cluster" => Ok(Self::Cluster),
            "sentinel" => Ok(Self::Sentinel),
            _ => Err("expected standalone, cluster or sentinel"),
        }
    }
}

pub(super) enum Topology {
    Standalone(redis::Client),
    Cluster(store::RedisClusterNodes),
    Sentinel(store::RedisSentinelNodes),
}

fn connection_info(
    url: &str,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<ConnectionInfo> {
    connection_info_named(
        url,
        username,
        password,
        "REDIS_URL",
        "REDIS_USERNAME/REDIS_PASSWORD",
    )
}

fn connection_info_named(
    url: &str,
    username: Option<&str>,
    password: Option<&str>,
    url_name: &str,
    credentials_name: &str,
) -> Result<ConnectionInfo> {
    let info = url
        .into_connection_info()
        .map_err(|_| anyhow::anyhow!("{url_name} is invalid"))?;
    if matches!(info.addr(), ConnectionAddr::TcpTls { insecure: true, .. }) {
        bail!("{url_name} must not disable TLS certificate verification");
    }
    let mut redis = info.redis_settings().clone();
    if (username.is_some() || password.is_some())
        && (redis.username().is_some() || redis.password().is_some())
    {
        bail!(
            "Redis credentials must be specified either in {url_name} or in {credentials_name}, not both"
        );
    }
    if let Some(username) = username {
        redis = redis.set_username(username);
    }
    if let Some(password) = password {
        redis = redis.set_password(password);
    }
    Ok(info.set_redis_settings(redis))
}

fn read_ca(path: &Path) -> Result<Vec<u8>> {
    read_ca_named(path, "REDIS_CA_FILE")
}

fn read_ca_named(path: &Path, name: &str) -> Result<Vec<u8>> {
    let pem = std::fs::read(path).with_context(|| format!("cannot read {name}"))?;
    let certs = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("{name} is not a valid PEM certificate bundle"))?;
    if certs.is_empty() {
        bail!("{name} must contain at least one PEM certificate");
    }
    let mut roots = rustls::RootCertStore::empty();
    for cert in certs {
        roots
            .add(cert)
            .with_context(|| format!("{name} contains an invalid certificate"))?;
    }
    Ok(pem)
}

fn require_tls_for_ca(info: &ConnectionInfo, ca: Option<&Path>) -> Result<()> {
    if ca.is_some() && !matches!(info.addr(), ConnectionAddr::TcpTls { .. }) {
        bail!("REDIS_CA_FILE requires a rediss:// REDIS_URL");
    }
    Ok(())
}

fn client(
    url: &str,
    username: Option<&str>,
    password: Option<&str>,
    ca: Option<&Path>,
) -> Result<redis::Client> {
    let info = connection_info(url, username, password)?;
    require_tls_for_ca(&info, ca)?;
    match ca {
        Some(path) => {
            let pem = read_ca(path)?;
            redis::Client::build_with_tls(
                info,
                TlsCertificates {
                    client_tls: None,
                    root_cert: Some(pem),
                },
            )
            .context("cannot configure Redis TLS with REDIS_CA_FILE")
        }
        None => redis::Client::open(info).context("cannot configure Redis client"),
    }
}

/// Seed nodes, comma-separated: any reachable one discovers the topology.
fn cluster_nodes(
    urls: &str,
    username: Option<&str>,
    password: Option<&str>,
    ca: Option<&Path>,
) -> Result<store::RedisClusterNodes> {
    let nodes = urls
        .split(',')
        .map(|url| {
            let info = connection_info(url.trim(), username, password)?;
            require_tls_for_ca(&info, ca)?;
            Ok(info)
        })
        .collect::<Result<Vec<_>>>()?;
    for node in &nodes {
        if node.redis_settings().db() != 0 {
            bail!("REDIS_URL in cluster mode requires database 0");
        }
        let first = nodes[0].redis_settings();
        if node.redis_settings().username() != first.username()
            || node.redis_settings().password() != first.password()
        {
            bail!("REDIS_URL cluster seeds must use the same credentials");
        }
    }
    Ok(store::RedisClusterNodes {
        nodes,
        root_cert: ca.map(read_ca).transpose()?,
    })
}

fn sentinel_nodes(
    urls: &str,
    service: String,
    username: Option<&str>,
    password: Option<&str>,
    ca: Option<&Path>,
    primary: redis::Client,
) -> Result<store::RedisSentinelNodes> {
    if service.trim().is_empty() {
        bail!("REDIS_SENTINEL_MASTER must not be empty");
    }
    if !matches!(
        primary.get_connection_info().addr(),
        ConnectionAddr::Tcp(..) | ConnectionAddr::TcpTls { .. }
    ) {
        bail!("REDIS_URL in sentinel mode requires a TCP endpoint template");
    }
    let infos = urls
        .split(',')
        .map(|url| {
            let info = connection_info_named(
                url.trim(),
                username,
                password,
                "REDIS_SENTINEL_URLS",
                "REDIS_SENTINEL_USERNAME/REDIS_SENTINEL_PASSWORD",
            )?;
            if !matches!(
                info.addr(),
                ConnectionAddr::Tcp(..) | ConnectionAddr::TcpTls { .. }
            ) {
                bail!("REDIS_SENTINEL_URLS requires TCP endpoints");
            }
            if info.redis_settings().db() != 0 {
                bail!("REDIS_SENTINEL_URLS requires database 0");
            }
            if ca.is_some() && !matches!(info.addr(), ConnectionAddr::TcpTls { .. }) {
                bail!("REDIS_SENTINEL_CA_FILE requires rediss:// REDIS_SENTINEL_URLS");
            }
            Ok(info)
        })
        .collect::<Result<Vec<_>>>()?;
    let cert = ca
        .map(|path| read_ca_named(path, "REDIS_SENTINEL_CA_FILE"))
        .transpose()?;
    let sentinels = infos
        .into_iter()
        .map(|info| {
            match &cert {
                Some(cert) => redis::Client::build_with_tls(
                    info,
                    TlsCertificates {
                        client_tls: None,
                        root_cert: Some(cert.clone()),
                    },
                ),
                None => redis::Client::open(info),
            }
            .context("cannot configure Redis Sentinel client")
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(store::RedisSentinelNodes {
        sentinels,
        service,
        primary,
    })
}

pub(super) fn topology_from_env() -> Result<Topology> {
    fn lookup(name: &str) -> Result<Option<String>> {
        match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("cannot read {name}")),
        }
    }
    let mode = crate::conf::env::parse_or("REDIS_MODE", Mode::Standalone)?;
    let url = lookup("REDIS_URL")?.unwrap_or_else(|| "redis://localhost:6379".into());
    let username = lookup("REDIS_USERNAME")?;
    let password = lookup("REDIS_PASSWORD")?;
    let ca = lookup("REDIS_CA_FILE")?;
    let (username, password, ca) = (
        username.as_deref(),
        password.as_deref(),
        ca.as_deref().map(Path::new),
    );
    Ok(match mode {
        Mode::Standalone => Topology::Standalone(client(&url, username, password, ca)?),
        Mode::Cluster => Topology::Cluster(cluster_nodes(&url, username, password, ca)?),
        Mode::Sentinel => {
            let urls = lookup("REDIS_SENTINEL_URLS")?
                .context("REDIS_SENTINEL_URLS is required in sentinel mode")?;
            let service = lookup("REDIS_SENTINEL_MASTER")?
                .context("REDIS_SENTINEL_MASTER is required in sentinel mode")?;
            let sentinel_user = lookup("REDIS_SENTINEL_USERNAME")?;
            let sentinel_password = lookup("REDIS_SENTINEL_PASSWORD")?;
            let sentinel_ca = lookup("REDIS_SENTINEL_CA_FILE")?;
            Topology::Sentinel(sentinel_nodes(
                &urls,
                service,
                sentinel_user.as_deref(),
                sentinel_password.as_deref(),
                sentinel_ca.as_deref().map(Path::new),
                client(&url, username, password, ca)?,
            )?)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_ca_requires_a_tls_url_before_reading_the_file() {
        let error = client(
            "redis://localhost",
            None,
            None,
            Some(Path::new("/missing/redis-ca.pem")),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "REDIS_CA_FILE requires a rediss:// REDIS_URL"
        );
    }

    #[test]
    fn credentials_are_preserved_and_conflicting_sources_are_rejected() {
        let password = "@ : / ? # %";
        let info = connection_info(
            "rediss://redis.example:6379/2",
            Some("acl-user"),
            Some(password),
        )
        .unwrap();
        assert_eq!(info.redis_settings().username(), Some("acl-user"));
        assert_eq!(info.redis_settings().password(), Some(password));
        assert_eq!(info.redis_settings().db(), 2);
        for url in [
            "redis://user:secret@localhost",
            "redis://:secret@localhost",
            "redis://user@localhost",
        ] {
            assert!(connection_info(url, Some("other"), None).is_err());
            assert!(connection_info(url, None, Some("other")).is_err());
            assert!(connection_info(url, None, None).is_ok());
        }
        assert!(connection_info("rediss://localhost/#insecure", None, None).is_err());
    }

    #[test]
    fn cluster_seeds_keep_credentials_and_reject_invalid_configuration() {
        let seeds = cluster_nodes(
            "rediss://node-a:6379, rediss://node-b:6379",
            Some("user"),
            Some("@ :/?#%"),
            None,
        )
        .unwrap();
        assert_eq!(seeds.nodes.len(), 2);
        for node in &seeds.nodes {
            assert_eq!(node.redis_settings().username(), Some("user"));
            assert_eq!(node.redis_settings().password(), Some("@ :/?#%"));
        }
        store::RedisStore::with_cluster(seeds, store::RedisPoolConfig::default()).unwrap();
        for urls in [
            "",
            "redis://node-a,",
            "redis://node-a/1",
            "redis://node-a,redis://user:pass@node-b",
            "redis://user:pass@node-a,redis://node-b",
        ] {
            assert!(cluster_nodes(urls, None, None, None).is_err(), "{urls}");
        }
        let mixed = cluster_nodes("redis://node-a,rediss://node-b", None, None, None).unwrap();
        assert!(store::RedisStore::with_cluster(mixed, store::RedisPoolConfig::default()).is_err());
        let error = cluster_nodes(
            "rediss://node-a,redis://node-b",
            None,
            None,
            Some(Path::new("/missing/ca.pem")),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("REDIS_CA_FILE"));
    }

    #[test]
    fn sentinel_settings_keep_authentication_and_tls_separate() {
        let primary = client(
            "rediss://unused:6379/2",
            Some("data"),
            Some("data-password"),
            None,
        )
        .unwrap();
        let nodes = sentinel_nodes(
            "rediss://sentinel-a:26379,rediss://sentinel-b:26379",
            "sessions".into(),
            Some("discovery"),
            Some("@ : /?#%"),
            None,
            primary.clone(),
        )
        .unwrap();
        for sentinel in &nodes.sentinels {
            assert_eq!(
                sentinel.get_connection_info().redis_settings().username(),
                Some("discovery")
            );
            assert_eq!(
                sentinel.get_connection_info().redis_settings().password(),
                Some("@ : /?#%")
            );
        }
        assert_eq!(
            nodes
                .primary
                .get_connection_info()
                .redis_settings()
                .username(),
            Some("data")
        );
        assert_eq!(nodes.primary.get_connection_info().redis_settings().db(), 2);
        for urls in [
            "",
            "redis://a,",
            "redis://a/1",
            "rediss://a/#insecure",
            "redis://u:p@a",
        ] {
            assert!(
                sentinel_nodes(
                    urls,
                    "sessions".into(),
                    Some("user"),
                    None,
                    None,
                    primary.clone()
                )
                .is_err(),
                "{urls}"
            );
        }
        assert!(
            sentinel_nodes("redis://a", " ".into(), None, None, None, primary.clone()).is_err()
        );
        let error = sentinel_nodes(
            "redis://a",
            "sessions".into(),
            None,
            None,
            Some(Path::new("/missing/ca.pem")),
            primary,
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("REDIS_SENTINEL_CA_FILE"));
    }

    #[test]
    fn missing_or_non_pem_ca_fails_without_connecting() {
        let path =
            std::env::temp_dir().join(format!("stargate-redis-ca-{}", ulid::Ulid::generate()));
        assert!(client("rediss://localhost", None, None, Some(&path)).is_err());
        std::fs::write(&path, b"not a PEM certificate").unwrap();
        assert!(client("rediss://localhost", None, None, Some(&path)).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
