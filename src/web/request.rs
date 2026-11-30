use http::Request;
use http::header::{ACCEPT_LANGUAGE, AUTHORIZATION, COOKIE, HeaderMap, USER_AGENT};
use std::net::IpAddr;
use tools::Locale;

pub(crate) const TOKEN_QUERY_KEYS: &[&str] = &["token", "access_token", "jwt"];

/// The client of a request without a peer address (a request a test builds
/// itself): such requests share one conservative bucket.
pub(crate) const UNKNOWN_CLIENT: &str = "unknown";

pub trait RequestExt {
    fn get_bearer_token(&self) -> Option<String>;
    fn get_gateway_token(&self, allow_query: bool) -> Option<String>;
    fn get_token(&self) -> Option<String>;
    fn get_api_key(&self) -> Option<String>;
    fn get_protocol(&self) -> &'static str;
    fn get_client_ip(&self) -> String;
    fn get_client_ip_addr(&self) -> Option<IpAddr>;
    /// What per-address limits count: [`crate::srv::client_ip::ClientNetwork`].
    fn get_client_network(&self) -> String;
    fn is_https(&self) -> bool;
    fn get_user_agent(&self) -> Option<String>;
    fn get_host(&self) -> Option<String>;
    fn get_query_values(&self, name: &str) -> Vec<String>;
    fn get_cookie_value(&self, name: &str) -> Option<String>;
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The first supported language in the request's `Accept-Language` header.
pub(crate) fn accept_language(headers: &HeaderMap) -> Option<Locale> {
    header_str(headers, ACCEPT_LANGUAGE.as_str()).and_then(Locale::from_accept_language)
}

fn normalize_host(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }

    if let Ok(authority) = raw.parse::<http::uri::Authority>() {
        return Some(authority.host().to_ascii_lowercase());
    }

    Some(raw.to_ascii_lowercase())
}

fn token_from_authorization(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn token_from_cookie(headers: &HeaderMap, secure: bool) -> Option<String> {
    let raw = headers.get(COOKIE)?.to_str().ok()?;
    let name = super::cookies::session_cookie_name(secure);
    for item in raw.split(';') {
        let item = item.trim();
        if let Some(rest) = item
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
        {
            let value = rest.trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn token_from_query(query: Option<&str>) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        if TOKEN_QUERY_KEYS.contains(&k) && !v.is_empty() {
            let decoded = percent_decode(v);
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
    }
    None
}

pub(crate) fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.as_bytes().iter().copied();
    while let Some(b) = bytes.next() {
        match b {
            b'+' => out.push(b' '),
            b'%' => {
                let h = bytes.next();
                let l = bytes.next();
                if let (Some(h), Some(l)) = (h, l)
                    && let (Some(hi), Some(lo)) = (from_hex(h), from_hex(l))
                {
                    out.push((hi << 4) | lo);
                    continue;
                }
                out.push(b'%');
            }
            _ => out.push(b),
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn query_values(query: Option<&str>, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    let Some(query) = query else {
        return values;
    };

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }

        let (raw_key, raw_value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };

        if percent_decode(raw_key) == name {
            values.push(percent_decode(raw_value));
        }
    }

    values
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(COOKIE)?.to_str().ok()?;
    for item in raw.split(';') {
        let item = item.trim();
        let Some((cookie_name, cookie_value)) = item.split_once('=') else {
            continue;
        };
        if cookie_name.trim() == name {
            return Some(cookie_value.trim().trim_matches('"').to_string());
        }
    }
    None
}

impl<B> RequestExt for Request<B> {
    fn get_bearer_token(&self) -> Option<String> {
        token_from_authorization(self.headers())
    }

    /// Gateway credential extraction is separate from the IAM API contract.
    /// Query parameters are read only when the matched route's auth policy
    /// opts in.
    fn get_gateway_token(&self, allow_query: bool) -> Option<String> {
        self.get_token().or_else(|| {
            allow_query
                .then(|| token_from_query(self.uri().query()))
                .flatten()
        })
    }

    fn get_token(&self) -> Option<String> {
        // An Authorization header is the credential whenever it is present:
        // a malformed one does not fall back to the session cookie, so a
        // header-authenticated request never authenticates with the cookie
        // too. `get_bearer_token` still ignores non-bearer schemes.
        if self.headers().contains_key(AUTHORIZATION) {
            return self.get_bearer_token();
        }
        token_from_cookie(self.headers(), self.is_https())
    }

    fn get_api_key(&self) -> Option<String> {
        let v = header_str(self.headers(), "x-api-key")?;
        if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        }
    }

    fn get_protocol(&self) -> &'static str {
        // RFC 8441 section 5: identify extended CONNECT as WebSocket intent so
        // the HTTP/1-only proxy rejects it instead of forwarding it as HTTP.
        let extended_ws = self
            .extensions()
            .get::<hyper::ext::Protocol>()
            .is_some_and(|protocol| protocol.as_str() == "websocket");
        let is_ws = self
            .headers()
            .get_all(http::header::UPGRADE)
            .iter()
            .any(|value| {
                value
                    .as_bytes()
                    .split(|byte| *byte == b',')
                    .any(|protocol| protocol.trim_ascii().eq_ignore_ascii_case(b"websocket"))
            });
        if is_ws || extended_ws { "ws" } else { "http" }
    }

    fn get_client_ip(&self) -> String {
        self.get_client_ip_addr()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| UNKNOWN_CLIENT.to_string())
    }

    fn get_client_network(&self) -> String {
        let prefix = crate::srv::ConnectionInfo::of(self)
            .map_or(crate::srv::client_ip::Ipv6Prefix::DEFAULT, |connection| {
                connection.listener.ipv6_prefix
            });
        self.get_client_ip_addr()
            .map(|ip| prefix.network(ip).to_string())
            .unwrap_or_else(|| UNKNOWN_CLIENT.to_string())
    }

    fn get_client_ip_addr(&self) -> Option<IpAddr> {
        // The server resolves this once at ingress; a request built outside a
        // listener (tests, direct service calls) has the peer as safest answer.
        if let Some(crate::srv::client_ip::ClientIp(ip)) = self.extensions().get() {
            return Some(*ip);
        }
        crate::srv::ConnectionInfo::of(self).map(|connection| connection.peer.ip())
    }

    fn is_https(&self) -> bool {
        let listener_tls =
            crate::srv::ConnectionInfo::of(self).is_some_and(|connection| connection.listener.tls);
        crate::srv::tls::request_https(listener_tls)
    }

    fn get_user_agent(&self) -> Option<String> {
        let v = header_str(self.headers(), USER_AGENT.as_str())?;
        if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        }
    }

    fn get_host(&self) -> Option<String> {
        if let Some(host) = header_str(self.headers(), "host").and_then(normalize_host) {
            return Some(host);
        }

        self.uri()
            .authority()
            .map(|authority| authority.host().to_ascii_lowercase())
    }

    fn get_query_values(&self, name: &str) -> Vec<String> {
        query_values(self.uri().query(), name)
    }

    fn get_cookie_value(&self, name: &str) -> Option<String> {
        cookie_value(self.headers(), name)
    }
}

#[cfg(test)]
mod tests;
