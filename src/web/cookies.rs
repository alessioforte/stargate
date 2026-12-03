/// Name of the session cookie over plain HTTP, where the `__Host-` prefix
/// (RFC 6265bis §4.1.3) cannot be used.
const SESSION_COOKIE: &str = "jwt";

/// The session cookie over HTTPS: the browser enforces `Secure`, `Path=/`, and
/// no `Domain`, so a sibling subdomain or an HTTP page cannot overwrite it.
const HOST_SESSION_COOKIE: &str = "__Host-jwt";

/// Plain-HTTP name of the device cookie the login guard reads.
const DEVICE_COOKIE: &str = "stargate_device";

/// Its `__Host-` form over HTTPS, with the same enforcement as the session.
const HOST_DEVICE_COOKIE: &str = "__Host-stargate_device";

/// The cookie name this request's scheme uses. Writing, reading, and clearing
/// all take it from here: a request never reads the other scheme's name.
pub fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        HOST_SESSION_COOKIE
    } else {
        SESSION_COOKIE
    }
}

/// The device cookie name for this request's scheme.
pub fn device_cookie_name(secure: bool) -> &'static str {
    if secure {
        HOST_DEVICE_COOKIE
    } else {
        DEVICE_COOKIE
    }
}

/// Whether a cookie name belongs to the session, whichever scheme set it.
/// The gateway strips both before forwarding to an upstream.
pub fn is_session_cookie(name: &str) -> bool {
    name == SESSION_COOKIE || name == HOST_SESSION_COOKIE
}

/// Whether a cookie name is Stargate's own: the session and the device cookie.
/// Neither leaves the server for an upstream, and no upstream may set them.
pub fn is_server_cookie(name: &str) -> bool {
    is_session_cookie(name) || name == DEVICE_COOKIE || name == HOST_DEVICE_COOKIE
}

/// Whether a `Set-Cookie` name belongs to the session. Cookie names are
/// case-sensitive (RFC 6265 §4.1.1), but an upstream must not overwrite,
/// delete, or plant a case variant either, so this comparison ignores ASCII
/// case. Reading a request cookie uses [`is_session_cookie`], which is exact.
pub fn is_session_set_cookie(name: &str) -> bool {
    SESSION_COOKIE.eq_ignore_ascii_case(name) || HOST_SESSION_COOKIE.eq_ignore_ascii_case(name)
}

/// The [`is_server_cookie`] rule for a `Set-Cookie` name.
pub fn is_server_set_cookie(name: &str) -> bool {
    is_session_set_cookie(name)
        || DEVICE_COOKIE.eq_ignore_ascii_case(name)
        || HOST_DEVICE_COOKIE.eq_ignore_ascii_case(name)
}

/// `SameSite=Lax` (not `Strict`) so the session reaches `/oauth/authorize`
/// when a relying party on another site redirects the browser there; the
/// cookie still stays off cross-site subrequests and non-GET navigations.
/// `secure` follows the listener that answered the request
/// ([`crate::web::request::RequestExt::is_https`]).
pub fn build_jwt_cookie(access_token: &str, max_age_secs: i64, secure: bool) -> String {
    cookie(
        session_cookie_name(secure),
        access_token,
        max_age_secs,
        secure,
        "Lax",
    )
}

/// The device cookie: `SameSite=Strict`, because only the sign-in page of this
/// site reads it and a cross-site form must never spend a device's allowance.
pub fn build_device_cookie(token: &str, max_age_secs: i64, secure: bool) -> String {
    cookie(
        device_cookie_name(secure),
        token,
        max_age_secs,
        secure,
        "Strict",
    )
}

fn cookie(name: &str, value: &str, max_age_secs: i64, secure: bool, same_site: &str) -> String {
    let mut parts = vec![
        format!("{name}={value}"),
        "Path=/".to_string(),
        "HttpOnly".to_string(),
        format!("SameSite={same_site}"),
        format!("Max-Age={max_age_secs}"),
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
        assert_eq!(device_cookie_name(false), "stargate_device");
        assert_eq!(device_cookie_name(true), "__Host-stargate_device");
        assert!(is_session_cookie("jwt"));
        assert!(is_session_cookie("__Host-jwt"));
        assert!(!is_session_cookie("JWT"));
        assert!(!is_session_cookie("__Host-other"));
        assert!(!is_session_cookie("jwt-other"));
        assert!(!is_session_cookie("stargate_device"));
    }

    #[test]
    fn server_cookies_are_the_session_and_the_device() {
        for name in [
            "jwt",
            "__Host-jwt",
            "stargate_device",
            "__Host-stargate_device",
        ] {
            assert!(is_server_cookie(name), "{name}");
            assert!(is_server_set_cookie(name), "{name}");
            assert!(is_server_set_cookie(&name.to_ascii_uppercase()), "{name}");
        }
        for name in [
            "other",
            "stargate",
            "stargate_device_other",
            "__Host-device",
        ] {
            assert!(!is_server_cookie(name), "{name}");
            assert!(!is_server_set_cookie(name), "{name}");
        }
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

    #[test]
    fn device_cookies_are_strict_and_follow_the_scheme() {
        assert_eq!(
            build_device_cookie("token", 60, false),
            "stargate_device=token; Path=/; HttpOnly; SameSite=Strict; Max-Age=60"
        );
        let secure = build_device_cookie("token", 60, true);
        assert_eq!(
            secure,
            "__Host-stargate_device=token; Path=/; HttpOnly; SameSite=Strict; Max-Age=60; Secure"
        );
        assert!(!secure.contains("Domain"));
    }
}
