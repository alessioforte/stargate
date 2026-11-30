//! Outbound HTTP to OAuth client endpoints: back-channel logout URIs and
//! `jwks_uri` documents. Short timeout, no redirects, and the system trust
//! roots plus an optional PEM bundle for clients behind a private CA.

mod destination;

use destination::{
    ALLOW_IPS_ENV, BlockedDestination, DestinationPolicy, EndpointResolver, SystemResolver,
};
use once_cell::sync::OnceCell;
use std::ffi::OsStr;
use std::sync::Arc;
use std::time::Duration;

/// PEM bundle trusted in addition to the system roots.
const CA_FILE_ENV: &str = "OAUTH_CLIENT_CA_FILE";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

static CLIENT: OnceCell<EndpointClient> = OnceCell::new();

/// Validates the CA bundle and destination allow-list once at startup.
pub fn init() -> Result<(), String> {
    let client = build_client()?;
    let _ = CLIENT.set(client);
    Ok(())
}

/// The shared client. The server builds it at startup through [`init`]; tests
/// and standalone commands build it on first use.
pub fn client() -> &'static EndpointClient {
    CLIENT.get_or_init(|| {
        build_client().expect("OAuth client endpoint settings are validated at startup")
    })
}

/// Keeps the raw client private so IP literals cannot bypass the DNS policy.
#[derive(Debug)]
pub struct EndpointClient {
    client: reqwest::Client,
    policy: Arc<DestinationPolicy>,
}

impl EndpointClient {
    pub fn request(
        &self,
        method: reqwest::Method,
        uri: &str,
    ) -> Result<reqwest::RequestBuilder, String> {
        if !super::client_url::is_client_endpoint_url(uri) {
            return Err("invalid OAuth client endpoint URL".to_string());
        }
        let url =
            url::Url::parse(uri).map_err(|_| "invalid OAuth client endpoint URL".to_string())?;
        // Hyper connects to IP literals without invoking the resolver.
        match url.host() {
            Some(url::Host::Ipv4(ip)) => self
                .policy
                .check(ip.into())
                .map_err(|error| error.to_string())?,
            Some(url::Host::Ipv6(ip)) => self
                .policy
                .check(ip.into())
                .map_err(|error| error.to_string())?,
            Some(url::Host::Domain(_)) => {}
            None => return Err("OAuth client endpoint has no host".to_string()),
        }
        Ok(self.client.request(method, url))
    }
}

fn build_client() -> Result<EndpointClient, String> {
    let ca_file = std::env::var_os(CA_FILE_ENV).filter(|path| !path.is_empty());
    let allowed_ips = match std::env::var(ALLOW_IPS_ENV) {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(error) => return Err(format!("{ALLOW_IPS_ENV}: {error}")),
    };
    build_client_with(ca_file.as_deref(), &allowed_ips)
}

fn build_client_with(ca_file: Option<&OsStr>, allowed_ips: &str) -> Result<EndpointClient, String> {
    build_client_with_resolver(ca_file, allowed_ips, Arc::new(SystemResolver))
}

fn build_client_with_resolver(
    ca_file: Option<&OsStr>,
    allowed_ips: &str,
    resolver: Arc<dyn reqwest::dns::Resolve>,
) -> Result<EndpointClient, String> {
    let policy = Arc::new(DestinationPolicy::parse(allowed_ips)?);
    let mut builder = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        // A proxy can resolve the destination itself and bypass this boundary.
        .no_proxy()
        .dns_resolver(Arc::new(EndpointResolver {
            policy: policy.clone(),
            resolver,
        }))
        // Client endpoints answer directly; a redirect is not followed.
        .redirect(reqwest::redirect::Policy::none());
    if let Some(path) = ca_file {
        let pem = std::fs::read(path)
            .map_err(|error| format!("{CA_FILE_ENV} {}: {error}", path.to_string_lossy()))?;
        let certificates = reqwest::Certificate::from_pem_bundle(&pem)
            .map_err(|error| format!("{CA_FILE_ENV}: {error}"))?;
        if certificates.is_empty() {
            return Err(format!("{CA_FILE_ENV} contains no PEM certificates"));
        }
        for certificate in certificates {
            builder = builder.add_root_certificate(certificate);
        }
    }
    let client = builder.build().map_err(|error| {
        let cause = error_chain(&error);
        match ca_file {
            Some(path) => format!("{CA_FILE_ENV} {}: {cause}", path.to_string_lossy()),
            None => format!("failed to build the OAuth client endpoint HTTP client: {cause}"),
        }
    })?;
    Ok(EndpointClient { client, policy })
}

/// Whether the outbound policy blocked the destination, including through DNS
/// and HTTP connector error wrappers.
pub fn is_blocked(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(error) = source {
        if error.downcast_ref::<BlockedDestination>().is_some() {
            return true;
        }
        source = error.source();
    }
    false
}

/// reqwest's message omits the cause (TLS, DNS, connect); include it.
pub fn error_chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

#[cfg(test)]
pub(super) mod tests;
