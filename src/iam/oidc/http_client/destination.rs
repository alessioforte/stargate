//! Network boundary for URLs registered by OAuth clients.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

pub(super) const ALLOW_IPS_ENV: &str = "OAUTH_CLIENT_ALLOWED_IPS";

#[derive(Debug, thiserror::Error)]
#[error("OAuth client endpoint address is blocked by the outbound policy")]
pub(super) struct BlockedDestination;

#[derive(Debug, Default)]
pub(super) struct DestinationPolicy {
    allowed_ips: Vec<IpAddr>,
}

impl DestinationPolicy {
    pub(super) fn parse(raw: &str) -> Result<Self, String> {
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let allowed_ips = raw
            .split(',')
            .map(|entry| {
                entry
                    .trim()
                    .parse::<IpAddr>()
                    .map(|ip| ip.to_canonical())
                    .map_err(|_| format!("{ALLOW_IPS_ENV}: expected comma-separated IP addresses"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { allowed_ips })
    }

    pub(super) fn check(&self, ip: IpAddr) -> Result<(), BlockedDestination> {
        let ip = ip.to_canonical();
        if self.allowed_ips.contains(&ip) || is_public(ip) {
            Ok(())
        } else {
            Err(BlockedDestination)
        }
    }

    fn addresses(
        &self,
        addresses: Vec<SocketAddr>,
    ) -> Result<Addrs, Box<dyn std::error::Error + Send + Sync>> {
        if addresses.is_empty() {
            return Err("OAuth client endpoint resolved to no addresses".into());
        }
        // Reject mixed answers too. Only these checked addresses reach the connector;
        // it never resolves the hostname a second time (DNS rebinding).
        for address in &addresses {
            self.check(address.ip())?;
        }
        Ok(Box::new(addresses.into_iter()))
    }
}

// Conservative public-unicast boundary, based on the IANA special-purpose
// registries (RFC 6890 §2.2). Translation and transition prefixes require
// explicit authorization too: their embedded destination may be internal.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19))
                // Azure's platform virtual IP is public-shaped, but host-local.
                || ip.octets() == [168, 63, 129, 16])
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (a & 0xe000) == 0x2000
                && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

pub(super) struct EndpointResolver {
    pub(super) policy: Arc<DestinationPolicy>,
    pub(super) resolver: Arc<dyn Resolve>,
}

impl Resolve for EndpointResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolution = self.resolver.resolve(name);
        let policy = self.policy.clone();
        Box::pin(async move {
            let addresses = resolution.await?.collect();
            policy.addresses(addresses)
        })
    }
}

pub(super) struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str().to_owned(), 0)).await?;
            Ok(Box::new(addresses) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_unicast_is_allowed_by_default() {
        let policy = DestinationPolicy::default();
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.100.100.200",
            "127.0.0.1",
            "169.254.169.254",
            "169.254.170.2",
            "168.63.129.16",
            "172.16.0.1",
            "192.168.1.1",
            "192.0.0.192",
            "192.0.2.1",
            "192.88.99.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::127.0.0.1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
            "64:ff9b::a00:1",
            "2001::1",
            "2001:db8::1",
            "2002:a00:1::",
            "3fff::1",
        ] {
            assert!(policy.check(ip.parse().unwrap()).is_err(), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
        ] {
            assert!(policy.check(ip.parse().unwrap()).is_ok(), "{ip}");
        }
    }

    #[test]
    fn exceptions_authorize_only_exact_addresses_including_mapped_ipv4() {
        let policy = DestinationPolicy::parse(" 127.0.0.1, ::1, 10.2.3.4 ").unwrap();
        for ip in ["127.0.0.1", "::ffff:127.0.0.1", "::1", "10.2.3.4"] {
            assert!(policy.check(ip.parse().unwrap()).is_ok(), "{ip}");
        }
        for ip in ["127.0.0.2", "10.2.3.5", "fd00::1"] {
            assert!(policy.check(ip.parse().unwrap()).is_err(), "{ip}");
        }
        for raw in [
            "localhost",
            "10.0.0.0/8",
            "*",
            "127.0.0.1,",
            ",",
            "http://127.0.0.1",
            "::1%lo0",
        ] {
            assert!(
                DestinationPolicy::parse(raw)
                    .unwrap_err()
                    .contains(ALLOW_IPS_ENV),
                "{raw}"
            );
        }
        assert!(DestinationPolicy::parse("").unwrap().allowed_ips.is_empty());
    }

    #[test]
    fn empty_or_mixed_dns_answers_fail_closed() {
        let policy = DestinationPolicy::default();
        assert!(policy.addresses(vec![]).is_err());
        assert!(
            policy
                .addresses(vec![
                    "1.1.1.1:0".parse().unwrap(),
                    "10.0.0.1:0".parse().unwrap()
                ])
                .is_err()
        );
        let addresses = vec![
            "1.1.1.1:0".parse().unwrap(),
            "[2606:4700:4700::1111]:0".parse().unwrap(),
        ];
        assert_eq!(
            policy
                .addresses(addresses.clone())
                .unwrap()
                .collect::<Vec<_>>(),
            addresses
        );
    }
}
