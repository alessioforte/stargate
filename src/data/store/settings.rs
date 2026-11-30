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
}

impl std::str::FromStr for Mode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "standalone" => Ok(Self::Standalone),
            "cluster" => Ok(Self::Cluster),
            "sentinel" => Err("Redis Sentinel is not supported yet; use standalone or cluster"),
            _ => Err("expected standalone or cluster"),
        }
    }
}

pub(super) enum Topology {
    Standalone(redis::Client),
    Cluster(store::RedisClusterNodes),
}

fn connection_info(
    url: &str,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<ConnectionInfo> {
    let info = url
        .into_connection_info()
        .map_err(|_| anyhow::anyhow!("REDIS_URL is invalid"))?;
    if matches!(info.addr(), ConnectionAddr::TcpTls { insecure: true, .. }) {
        bail!("REDIS_URL must not disable TLS certificate verification");
    }
    let mut redis = info.redis_settings().clone();
    if (username.is_some() || password.is_some())
        && (redis.username().is_some() || redis.password().is_some())
    {
        bail!(
            "Redis credentials must be specified either in REDIS_URL or in REDIS_USERNAME/REDIS_PASSWORD, not both"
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
    let pem = std::fs::read(path).context("cannot read REDIS_CA_FILE")?;
    let certs = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .context("REDIS_CA_FILE is not a valid PEM certificate bundle")?;
    if certs.is_empty() {
        bail!("REDIS_CA_FILE must contain at least one PEM certificate");
    }
    let mut roots = rustls::RootCertStore::empty();
    for cert in certs {
        roots
            .add(cert)
            .context("REDIS_CA_FILE contains an invalid certificate")?;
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
    fn missing_or_non_pem_ca_fails_without_connecting() {
        let path =
            std::env::temp_dir().join(format!("stargate-redis-ca-{}", ulid::Ulid::generate()));
        assert!(client("rediss://localhost", None, None, Some(&path)).is_err());
        std::fs::write(&path, b"not a PEM certificate").unwrap();
        assert!(client("rediss://localhost", None, None, Some(&path)).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
