/// Name of the session cookie over plain HTTP, where the `__Host-` prefix
/// (RFC 6265bis §4.1.3) cannot be used.
const SESSION_COOKIE: &str = "jwt";

/// The session cookie over HTTPS: the browser enforces `Secure`, `Path=/`, and
/// no `Domain`, so a sibling subdomain or an HTTP page cannot overwrite it.
const HOST_SESSION_COOKIE: &str = "__Host-jwt";

/// The cookie name this request's scheme uses. Writing, reading, and clearing
/// all take it from here: a request never reads the other scheme's name.
pub fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        HOST_SESSION_COOKIE
    } else {
        SESSION_COOKIE
    }
}

/// Whether a cookie name belongs to the session, whichever scheme set it.
/// The gateway strips both before forwarding to an upstream.
pub fn is_session_cookie(name: &str) -> bool {
    name == SESSION_COOKIE || name == HOST_SESSION_COOKIE
}

/// Whether a `Set-Cookie` name belongs to the session. Cookie names are
/// case-sensitive (RFC 6265 §4.1.1), but an upstream must not overwrite,
/// delete, or plant a case variant either, so this comparison ignores ASCII
/// case. Reading a request cookie uses [`is_session_cookie`], which is exact.
pub fn is_session_set_cookie(name: &str) -> bool {
    SESSION_COOKIE.eq_ignore_ascii_case(name) || HOST_SESSION_COOKIE.eq_ignore_ascii_case(name)
}

/// `SameSite=Lax` (not `Strict`) so the session reaches `/oauth/authorize`
/// when a relying party on another site redirects the browser there; the
/// cookie still stays off cross-site subrequests and non-GET navigations.
/// `secure` follows the listener that answered the request
/// ([`crate::web::request::RequestExt::is_https`]).
pub fn build_jwt_cookie(access_token: &str, max_age_secs: i64, secure: bool) -> String {
    let mut parts = vec![
        format!("{}={access_token}", session_cookie_name(secure)),
        "Path=/".to_string(),
        "HttpOnly".to_string(),
        "SameSite=Lax".to_string(),
        format!("Max-Age={}", max_age_secs),
    ];
    if secure {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_https_name_carries_the_host_prefix() {
        assert_eq!(session_cookie_name(false), "jwt");
        assert_eq!(session_cookie_name(true), "__Host-jwt");
        assert!(is_session_cookie("jwt"));
        assert!(is_session_cookie("__Host-jwt"));
        assert!(!is_session_cookie("JWT"));
        assert!(!is_session_cookie("__Host-other"));
        assert!(!is_session_cookie("jwt-other"));
    }

    #[test]
    fn set_cookie_names_ignore_ascii_case_but_request_names_do_not() {
        for name in [
            "jwt",
            "JWT",
            "Jwt",
            "__Host-jwt",
            "__host-JWT",
            "__HOST-JWT",
        ] {
            assert!(is_session_set_cookie(name), "{name}");
        }
        for name in ["__Host-other", "jwt-other", "notjwt", "sidebar"] {
            assert!(!is_session_set_cookie(name), "{name}");
        }
        assert!(!is_session_cookie("JWT"));
        assert!(!is_session_cookie("__host-JWT"));
    }

    #[test]
    fn cookies_take_the_name_and_attributes_of_the_request_scheme() {
        let plain = build_jwt_cookie("token", 60, false);
        assert_eq!(
            plain,
            "jwt=token; Path=/; HttpOnly; SameSite=Lax; Max-Age=60"
        );

        let secure = build_jwt_cookie("token", 60, true);
        assert_eq!(
            secure,
            "__Host-jwt=token; Path=/; HttpOnly; SameSite=Lax; Max-Age=60; Secure"
        );
        assert!(!secure.contains("Domain"));
    }

    #[test]
    fn clearing_uses_the_same_name() {
        assert_eq!(
            build_jwt_cookie("", 0, true),
            "__Host-jwt=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure"
        );
        assert_eq!(
            build_jwt_cookie("", 0, false),
            "jwt=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"
        );
    }
}
