//! JWK Sets that `private_key_jwt` clients publish at their `jwks_uri`.
//!
//! Documents are cached in the process for [`CACHE_TTL`]. A key the cached set
//! does not have (the client rotated) triggers a refetch, at most once per
//! [`REFETCH_INTERVAL`] per URL so bad assertions cannot drive fetches.

use super::http_client;
use jwt::JwkSet;
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CACHE_TTL: Duration = Duration::from_secs(300);
const REFETCH_INTERVAL: Duration = Duration::from_secs(10);
const MAX_DOCUMENT_BYTES: usize = 64 * 1024;

struct Cached {
    jwks: JwkSet,
    fetched_at: Instant,
}

static CACHE: Lazy<Mutex<HashMap<String, Cached>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// Which copy of the client's keys to use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// The cached set while it is younger than the TTL.
    Cached,
    /// A fresh download, unless the cached set is younger than the refetch
    /// interval (the keys just rotated, or the assertion is bad).
    Refetch,
}

/// The JWK Set at `uri`.
pub async fn jwk_set(uri: &str, freshness: Freshness) -> Result<JwkSet, String> {
    let max_age = match freshness {
        Freshness::Cached => CACHE_TTL,
        Freshness::Refetch => REFETCH_INTERVAL,
    };
    if let Some(cached) = cached(uri, max_age) {
        return Ok(cached);
    }
    let jwks = fetch(uri).await?;
    CACHE.lock().expect("client JWKS cache").insert(
        uri.to_string(),
        Cached {
            jwks: jwks.clone(),
            fetched_at: Instant::now(),
        },
    );
    Ok(jwks)
}

fn cached(uri: &str, max_age: Duration) -> Option<JwkSet> {
    let cache = CACHE.lock().expect("client JWKS cache");
    cache
        .get(uri)
        .filter(|cached| cached.fetched_at.elapsed() < max_age)
        .map(|cached| cached.jwks.clone())
}

async fn fetch(uri: &str) -> Result<JwkSet, String> {
    fetch_with(http_client::client(), uri).await
}

async fn fetch_with(client: &http_client::EndpointClient, uri: &str) -> Result<JwkSet, String> {
    let mut response = client
        .request(reqwest::Method::GET, uri)?
        .header(
            http::header::ACCEPT,
            "application/jwk-set+json, application/json",
        )
        .send()
        .await
        .map_err(|error| http_client::error_chain(&error))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DOCUMENT_BYTES as u64)
    {
        return Err("JWK Set document too large".to_string());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| http_client::error_chain(&error))?
    {
        if chunk.len() > MAX_DOCUMENT_BYTES - body.len() {
            return Err("JWK Set document too large".to_string());
        }
        body.extend_from_slice(&chunk);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|error| format!("not JSON: {error}"))?;
    jwt::validate_public_jwk_set(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::tests::{client, serve};

    const DOCUMENT: &str = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"key-1","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;

    fn response(body: &[u8]) -> Vec<u8> {
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        response.extend_from_slice(body);
        response
    }

    #[tokio::test]
    async fn private_jwks_destinations_need_an_explicit_exception_for_both_ip_families() {
        for (address, allowed_ip) in [("127.0.0.1:0", "127.0.0.1"), ("[::1]:0", "::1")] {
            let server = serve(address, response(DOCUMENT.as_bytes())).await;
            assert!(
                fetch_with(&client(""), &server.url)
                    .await
                    .unwrap_err()
                    .contains("blocked")
            );
            let jwks = fetch_with(&client(allowed_ip), &server.url).await.unwrap();
            assert_eq!(jwks.keys.len(), 1);
        }
        assert!(
            fetch_with(&client(""), "https://10.0.0.1/jwks")
                .await
                .unwrap_err()
                .contains("blocked")
        );
    }

    #[tokio::test]
    async fn documents_at_the_limit_are_accepted() {
        let mut body = DOCUMENT.as_bytes().to_vec();
        body.resize(MAX_DOCUMENT_BYTES, b' ');
        let server = serve("127.0.0.1:0", response(&body)).await;
        assert!(fetch_with(&client("127.0.0.1"), &server.url).await.is_ok());
    }

    #[tokio::test]
    async fn oversized_documents_stop_before_eof_with_or_without_content_length() {
        let body = vec![b' '; MAX_DOCUMENT_BYTES + 1];
        // A fixed length, a chunked stream without its terminal chunk, and an
        // HTTP/1.0 close-delimited body whose socket remains open.
        let fixed = response(&body);
        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for chunk in body.chunks(8192) {
            chunked.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            chunked.extend_from_slice(chunk);
            chunked.extend_from_slice(b"\r\n");
        }
        let mut close_delimited = b"HTTP/1.0 200 OK\r\n\r\n".to_vec();
        close_delimited.extend_from_slice(&body);
        for response in [fixed, chunked, close_delimited] {
            let server = serve("127.0.0.1:0", response).await;
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                fetch_with(&client("127.0.0.1"), &server.url),
            )
            .await
            .expect("must stop without waiting for EOF or the request timeout");
            assert_eq!(result.unwrap_err(), "JWK Set document too large");
        }
    }
}
