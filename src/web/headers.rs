use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::header::{
    CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY,
    STRICT_TRANSPORT_SECURITY, VARY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use http::{HeaderMap, HeaderName, HeaderValue, header::CONNECTION};
use std::time::Duration;

/// Fields every proxy consumes and never forwards (RFC 9110 §7.6.1).
const HOP_BY_HOP_FIELDS: [&str; 10] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "proxy-connection",
    "trailers",
];

/// Removes the fields a proxy consumes before dispatching an upstream request.
/// Only this fixed list is removed: fields a client nominated with `Connection`
/// were already consumed at ingress, so a value set by operator middleware
/// survives.
pub(crate) fn strip_hop_by_hop_headers(headers: &mut HeaderMap) {
    for name in HOP_BY_HOP_FIELDS {
        headers.remove(name);
    }
}

/// The response side of RFC 9110 §7.6.1: an upstream's `Connection` field and
/// every field it nominates are consumed before the fixed hop-by-hop list, so
/// internal hop fields never reach the client.
pub(crate) fn strip_response_hop_by_hop_headers(headers: &mut HeaderMap) {
    for name in connection_nominated(headers) {
        headers.remove(name);
    }
    strip_hop_by_hop_headers(headers);
}

/// The ingress side of RFC 9110 §7.6.1: consumes the client's `Connection`
/// field, every field it nominates, and the fixed hop-by-hop list. A client can
/// no longer make a later `request_headers` value disappear by nominating it.
///
/// A WebSocket upgrade keeps `Connection: upgrade` and `Upgrade: websocket`,
/// which the downstream handshake still needs; other nominated fields and the
/// remaining hop-by-hop fields are removed.
pub(crate) fn strip_ingress_hop_by_hop_headers(headers: &mut HeaderMap) {
    let upgrade = is_websocket_upgrade(headers);
    for name in connection_nominated(headers) {
        if upgrade && name == http::header::UPGRADE {
            continue;
        }
        headers.remove(name);
    }
    if upgrade {
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
    }
    for name in HOP_BY_HOP_FIELDS {
        if upgrade && (name == "connection" || name == "upgrade") {
            continue;
        }
        headers.remove(name);
    }
}

fn connection_nominated(headers: &HeaderMap) -> Vec<HeaderName> {
    let mut nominated = Vec::new();
    for value in headers.get_all(CONNECTION) {
        for field in value.as_bytes().split(|byte| *byte == b',') {
            if let Ok(name) = HeaderName::from_bytes(field.trim_ascii()) {
                nominated.push(name);
            }
        }
    }
    nominated
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    contains_token(headers, CONNECTION, b"upgrade")
        && contains_token(headers, http::header::UPGRADE, b"websocket")
}

fn contains_token(headers: &HeaderMap, name: http::header::HeaderName, token: &[u8]) -> bool {
    headers.get_all(name).iter().any(|value| {
        value
            .as_bytes()
            .split(|byte| *byte == b',')
            .any(|value| value.trim_ascii().eq_ignore_ascii_case(token))
    })
}

/// Format HTTP Retry-After delay-seconds, defaulting to 60 seconds when the
/// limiter supplies no retry duration. Round up so clients never retry early.
pub(crate) fn retry_after_header_value(retry_after: Option<Duration>) -> String {
    let duration = retry_after.unwrap_or(Duration::from_secs(60));
    // RFC 9110 §10.2.3: delay-seconds is a nonnegative decimal integer.
    // Widen before rounding to preserve even Duration::MAX without overflow.
    let seconds = u128::from(duration.as_secs()) + u128::from(duration.subsec_nanos() > 0);
    seconds.to_string()
}

pub async fn security_headers_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use crate::web::request::RequestExt;
    let https = req.is_https();
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        X_CONTENT_TYPE_OPTIONS,
        http::HeaderValue::from_static("nosniff"),
    );
    headers.insert(X_FRAME_OPTIONS, http::HeaderValue::from_static("DENY"));
    if https {
        headers.insert(
            STRICT_TRANSPORT_SECURITY,
            http::HeaderValue::from_static("max-age=63072000; includeSubDomains"),
        );
    }
    response
}

/// The security policy of a hosted app (the auth app and the Console): its
/// pages load scripts and fonts only from their own build, fetch only the API
/// origins they talk to, and are never framed.
#[derive(Clone, Debug)]
pub(crate) struct HostedAppPolicy {
    content_security_policy: HeaderValue,
}

impl HostedAppPolicy {
    /// `extra_origins` are deployment origins besides the app's own, as
    /// browser-serialized `scheme://host[:port]` strings.
    ///
    /// Forms are unrestricted. The auth app's native forms are answered by the
    /// provider, which then redirects to a relying party's origin that is not
    /// known in advance; Chromium applies `form-action` to that redirect too.
    pub(crate) fn new(extra_origins: &[String]) -> Self {
        Self::build(extra_origins, false)
    }

    /// The Console has no native forms, so it also restricts form submissions
    /// to its own origins.
    pub(crate) fn with_form_action(extra_origins: &[String]) -> Self {
        Self::build(extra_origins, true)
    }

    fn build(extra_origins: &[String], form_action: bool) -> Self {
        let sources = source_list(extra_origins);
        let form_action = if form_action {
            format!(" form-action {sources};")
        } else {
            String::new()
        };
        let policy = format!(
            "default-src 'self'; \
             base-uri 'self'; \
             frame-ancestors 'none'; \
             object-src 'none'; \
             script-src 'self'; \
             style-src 'self' 'unsafe-inline'; \
             img-src 'self' https: http: data:; \
             font-src 'self'; \
             connect-src {sources};{form_action}"
        );
        Self {
            content_security_policy: HeaderValue::from_str(&policy)
                .expect("hosted-app CSP sources are validated URLs"),
        }
    }
}

fn source_list(extra_origins: &[String]) -> String {
    let mut sources = vec!["'self'".to_string()];
    for origin in extra_origins {
        if !sources.contains(origin) {
            sources.push(origin.clone());
        }
    }
    sources.join(" ")
}

/// Headers for the hosted apps: the CSP above, `strict-origin` (it never
/// sends paths or queries, so token links stay out of referrers, and it keeps
/// `Origin` on the native forms), no powerful browser features, and an
/// isolated browsing context. HTML is revalidated on every request; the
/// build's hashed files under `assets/` never change and are cached as
/// immutable.
pub async fn hosted_app_middleware(
    State(policy): State<HostedAppPolicy>,
    req: Request,
    next: Next,
) -> Response {
    let hashed_asset = req.uri().path().contains("/assets/");
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_SECURITY_POLICY,
        policy.content_security_policy.clone(),
    );
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin"));
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(
            "accelerometer=(), camera=(), geolocation=(), gyroscope=(), magnetometer=(), \
             microphone=(), payment=(), usb=()",
        ),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    // A precompressed variant depends on `Accept-Encoding`, and its immutable
    // cache policy would otherwise let a shared cache serve it to every client.
    if headers.contains_key(CONTENT_ENCODING) {
        ensure_vary_accept_encoding(headers);
    }
    let html = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if html {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    } else if hashed_asset {
        headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    response
}

fn ensure_vary_accept_encoding(headers: &mut http::HeaderMap) {
    let already_listed = headers.get_all(VARY).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("accept-encoding"))
        })
    });
    if !already_listed {
        headers.append(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::header::{PROXY_AUTHORIZATION, TE, UPGRADE};

    #[test]
    fn ingress_consumes_connection_nominated_and_hop_by_hop_fields() {
        let mut headers = HeaderMap::new();
        headers.insert(
            CONNECTION,
            HeaderValue::from_static("keep-alive, x-tenant-id"),
        );
        headers.insert("keep-alive", HeaderValue::from_static("timeout=5"));
        headers.insert("x-tenant-id", HeaderValue::from_static("client"));
        headers.insert(TE, HeaderValue::from_static("trailers"));
        headers.insert(PROXY_AUTHORIZATION, HeaderValue::from_static("Basic x"));
        headers.insert("x-keep", HeaderValue::from_static("ok"));

        strip_ingress_hop_by_hop_headers(&mut headers);

        for name in [
            CONNECTION,
            "keep-alive".parse().unwrap(),
            TE,
            PROXY_AUTHORIZATION,
        ] {
            assert!(headers.get(name).is_none());
        }
        assert!(headers.get("x-tenant-id").is_none());
        assert_eq!(headers["x-keep"], "ok");
    }

    #[test]
    fn ingress_keeps_a_websocket_upgrade_and_nothing_else() {
        let mut headers = HeaderMap::new();
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade, x-secret"));
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert("x-secret", HeaderValue::from_static("client"));
        headers.insert("keep-alive", HeaderValue::from_static("timeout=5"));

        strip_ingress_hop_by_hop_headers(&mut headers);

        assert_eq!(headers[CONNECTION], "upgrade");
        assert_eq!(headers[UPGRADE], "websocket");
        assert!(headers.get("x-secret").is_none());
        assert!(headers.get("keep-alive").is_none());
    }

    #[test]
    fn dispatch_removes_only_the_fixed_list() {
        let mut headers = HeaderMap::new();
        headers.insert(CONNECTION, HeaderValue::from_static("x-operator"));
        headers.insert("x-operator", HeaderValue::from_static("configured"));
        headers.insert(TE, HeaderValue::from_static("trailers"));

        strip_hop_by_hop_headers(&mut headers);

        assert!(headers.get(CONNECTION).is_none());
        assert!(headers.get(TE).is_none());
        assert_eq!(headers["x-operator"], "configured");
    }

    #[test]
    fn responses_consume_connection_nominated_and_hop_by_hop_fields() {
        let mut headers = HeaderMap::new();
        headers.insert(CONNECTION, HeaderValue::from_static("x-upstream-hop"));
        headers.insert("x-upstream-hop", HeaderValue::from_static("internal"));
        headers.insert("keep-alive", HeaderValue::from_static("timeout=5"));
        headers.insert("x-visible", HeaderValue::from_static("ok"));

        strip_response_hop_by_hop_headers(&mut headers);

        assert!(headers.get(CONNECTION).is_none());
        assert!(headers.get("x-upstream-hop").is_none());
        assert!(headers.get("keep-alive").is_none());
        assert_eq!(headers["x-visible"], "ok");
    }

    #[test]
    fn retry_after_uses_integer_seconds_rounded_up() {
        for (duration, expected) in [
            (Duration::ZERO, "0"),
            (Duration::from_nanos(1), "1"),
            (Duration::from_millis(500), "1"),
            (Duration::from_secs(1), "1"),
            (Duration::from_millis(1001), "2"),
            (Duration::from_secs(60), "60"),
            (Duration::new(60, 1), "61"),
        ] {
            assert_eq!(retry_after_header_value(Some(duration)), expected);
        }
    }

    #[test]
    fn retry_after_defaults_to_sixty_seconds_and_preserves_the_full_duration_range() {
        assert_eq!(retry_after_header_value(None), "60");
        assert_eq!(
            retry_after_header_value(Some(Duration::from_secs(u64::MAX))),
            "18446744073709551615"
        );
        assert_eq!(
            retry_after_header_value(Some(Duration::MAX)),
            "18446744073709551616"
        );
    }

    #[test]
    fn hosted_app_policy_lists_self_once_and_each_origin_once() {
        let policy = HostedAppPolicy::with_form_action(&[
            "https://identity.example.com".to_string(),
            "https://identity.example.com".to_string(),
            "https://admin.example.com".to_string(),
        ]);
        let csp = policy.content_security_policy.to_str().unwrap();

        assert!(
            csp.contains(
                "connect-src 'self' https://identity.example.com https://admin.example.com"
            )
        );
        assert!(
            csp.contains(
                "form-action 'self' https://identity.example.com https://admin.example.com"
            )
        );
        assert!(csp.contains("script-src 'self'"));
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("base-uri 'self'"));
        assert!(csp.contains("font-src 'self'"));
    }

    #[test]
    fn auth_app_pages_leave_form_actions_unrestricted() {
        let policy = HostedAppPolicy::new(&["https://identity.example.com".to_string()]);
        let csp = policy.content_security_policy.to_str().unwrap();

        assert!(csp.contains("connect-src 'self' https://identity.example.com"));
        assert!(!csp.contains("form-action"), "{csp}");
    }

    #[test]
    fn vary_accept_encoding_is_added_once() {
        let mut headers = http::HeaderMap::new();
        headers.append(VARY, HeaderValue::from_static("Origin"));
        ensure_vary_accept_encoding(&mut headers);
        ensure_vary_accept_encoding(&mut headers);

        let tokens = headers
            .get_all(VARY)
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>()
            .join(", ");
        assert_eq!(
            tokens
                .split(',')
                .filter(|token| token.trim().eq_ignore_ascii_case("accept-encoding"))
                .count(),
            1,
            "{tokens}"
        );
        assert_eq!(tokens, "Origin, Accept-Encoding");
    }
}
