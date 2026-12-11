//! Canonical names for the state keys Stargate writes.
//!
//! Every key starts with the versioned schema root and carries a hash tag for
//! its entity:
//!
//! ```text
//! [REDIS_KEY_PREFIX]stargate:v1:{<entity>}:<name>[:<qualifier>...]
//! ```
//!
//! * The version is part of the prefix, so a schema change starts from empty
//!   sessions and counters instead of reading incompatible state.
//! * Keys used together in one command, script or transaction share the same
//!   `{<entity>}` tag and therefore the same Redis Cluster slot. Keys of one
//!   entity may only be combined when the names below put them in one tag.
//! * The Redis store prepends `REDIS_KEY_PREFIX` (operator setting, empty by
//!   default) before the root; that prefix is outside every tag and does not
//!   move a key to another slot.
//!
//! The values that form a tag are generated identifiers (ULIDs, digests) or a
//! client network: an IP address, or an IPv6 block such as `2001:db8::/64`.
//! Free-form input (an email, an identifier typed at login, an OTP
//! subject) is hashed first: the caller canonicalizes it and the builders hash
//! it with SHA-256. A tag never contains `{` or `}`.
//!
//! Audit streams are the one exception: they are external contracts named by
//! `AUDIT_REDIS_STREAM` and deliberately not namespaced.

use sha2::{Digest, Sha256};

/// Root of every state key, including its schema version.
pub const ROOT: &str = "stargate:v1";

/// A key under an entity tag. Callers own tag uniqueness and safety.
pub fn scoped(tag: &str, name: &str) -> String {
    debug_assert!(!tag.is_empty(), "state key tag cannot be empty");
    debug_assert!(
        !tag.contains('{') && !tag.contains('}'),
        "state key tag cannot contain braces: {tag}"
    );
    debug_assert!(!name.is_empty(), "state key name cannot be empty");
    format!("{ROOT}:{{{tag}}}:{name}")
}

/// The entity of a key built here, split into its kind and identifier:
/// `stargate:v1:{sub:<id>}:quota` gives `("sub", "<id>")`. `None` for a key
/// outside the schema.
pub fn entity(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(ROOT)?.strip_prefix(":{")?;
    let (tag, _) = rest.split_once('}')?;
    tag.split_once(':')
}

/// The Redis Cluster slot unit of a key: the text between the first `{` and the
/// following `}`. Keys without a hash tag are their own slot unit.
pub(crate) fn slot(key: &str) -> &str {
    let Some(open) = key.find('{') else {
        return key;
    };
    let rest = &key[open + 1..];
    match rest.find('}') {
        Some(close) if close > 0 => &rest[..close],
        _ => key,
    }
}

/// Whether a full in-memory store must still accept a new `key`. A revocation
/// ends access, so it never waits for memory to free up.
#[cfg(feature = "memory")]
pub(crate) fn admitted_when_full(key: &str) -> bool {
    match entity(key) {
        Some(("j", _)) => true,
        Some(("s", _)) => key.contains("}:revoked:"),
        Some(("u", _)) => key.ends_with(":login-generation"),
        _ => false,
    }
}

fn digest(value: &str) -> String {
    let hash = Sha256::digest(value.as_bytes());
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Login sessions and their registry.
pub mod session {
    use super::scoped;

    /// The signed-in subject, keyed by the stable session id.
    pub fn subject(sid: &str) -> String {
        scoped(&format!("s:{sid}"), "subject")
    }

    /// The current refresh-token `jti` of the session (rotation state).
    pub fn refresh(sid: &str) -> String {
        scoped(&format!("s:{sid}"), "refresh")
    }

    /// The session record: owner, org, times, linked clients and `amr`.
    pub fn record(sid: &str) -> String {
        scoped(&format!("s:{sid}"), "session")
    }

    /// The user's session index: sid to org and expiry.
    pub fn index(user_id: &str) -> String {
        scoped(&format!("u:{user_id}"), "sessions")
    }

    /// A revoked JWT `jti`, until its expiry.
    pub fn revoked_jti(jti: &str, sid: Option<&str>) -> String {
        match sid {
            Some(sid) => scoped(&format!("s:{sid}"), &format!("revoked:{jti}")),
            None => scoped(&format!("j:{jti}"), "revoked"),
        }
    }
}

/// Verified API key subjects, cached until their attributes change.
pub mod api_key {
    use super::scoped;

    pub fn subject(key_hash: &str) -> String {
        scoped(&format!("k:{key_hash}"), "subject")
    }
}

/// OAuth and OpenID Connect provider state.
pub mod oauth {
    use super::scoped;

    /// A pending or redeemed authorization code, keyed by its hash.
    pub fn authorization_code(code_hash: &str) -> String {
        scoped(&format!("c:{code_hash}"), "code")
    }

    /// A rotating refresh-token family.
    pub fn refresh_family(family_id: &str) -> String {
        scoped(&format!("f:{family_id}"), "refresh")
    }

    /// A parked authorization request (login, consent or step-up).
    pub fn authorize_interaction(id: &str) -> String {
        scoped(&format!("i:{id}"), "authorize")
    }

    /// A parked RP-initiated logout request.
    pub fn logout_request(id: &str) -> String {
        scoped(&format!("i:{id}"), "logout")
    }

    /// A social sign-in `state`.
    pub fn state(id: &str) -> String {
        scoped(&format!("o:{id}"), "state")
    }

    /// A client assertion `jti` already accepted, until its expiry.
    pub fn client_assertion(client_id: &str, jti_hash: &str) -> String {
        scoped(&format!("a:{client_id}"), &format!("assertion:{jti_hash}"))
    }
}

/// Email OTP challenges and their request throttles.
pub mod otp {
    use super::{digest, scoped};

    /// A passwordless email login challenge.
    pub fn passwordless(challenge_id: &str) -> String {
        scoped(&format!("otp:{challenge_id}"), "passwordless")
    }

    /// A login waiting for its MFA challenge.
    pub fn pending_login(challenge_id: &str) -> String {
        scoped(&format!("otp:{challenge_id}"), "login")
    }

    /// An authenticated MFA challenge, keyed by the user it belongs to.
    pub fn challenge(user_id: &str, challenge_id: &str) -> String {
        scoped(&format!("u:{user_id}"), &format!("mfa:{challenge_id}"))
    }

    /// A step-up marker verified in a session for a purpose.
    pub fn verified(sid: &str, purpose: &str) -> String {
        scoped(&format!("s:{sid}"), &format!("mfa:{purpose}"))
    }

    /// Passwordless OTP requests from one client network.
    pub fn request_ip(client_ip: &str) -> String {
        scoped(&format!("ip:{client_ip}"), "otp-request")
    }

    /// Passwordless OTP requests for one subject (the address requesting the
    /// code) from one client network.
    pub fn request_subject(subject: &str, client_ip: &str) -> String {
        scoped(
            &format!("otp:{}", digest(subject)),
            &format!("requests:{client_ip}"),
        )
    }

    /// MFA code requests of one user, across client networks.
    pub fn request_user(user_id: &str) -> String {
        scoped(&format!("u:{user_id}"), "otp-request")
    }
}

/// Sign-up, password reset, login guard and email throttles.
pub mod account {
    use super::{digest, scoped};

    /// A pending password reset, keyed by the digest of the token its link
    /// carries.
    pub fn password_reset(token_hash: &str) -> String {
        scoped(&format!("pr:{token_hash}"), "password-reset")
    }

    /// The reset token an address may presently use, keyed by its digest.
    pub fn password_reset_lookup(email: &str) -> String {
        scoped(&format!("em:{}", digest(email)), "password-reset")
    }

    /// A pending email verification request, keyed by the digest of the token
    /// its link carries.
    pub fn email_verification(token_hash: &str) -> String {
        scoped(&format!("v:{token_hash}"), "verification")
    }

    /// The verification token an address may presently use, keyed by its
    /// digest.
    pub fn email_verification_lookup(email: &str) -> String {
        scoped(&format!("em:{}", digest(email)), "verification-lookup")
    }

    /// Requests one address may make through an email-sending flow.
    pub fn email_throttle(flow: &str, email: &str) -> String {
        scoped(&format!("em:{}", digest(email)), &format!("email:{flow}"))
    }

    /// Password attempts from one client address.
    pub fn login_ip(client_ip: &str) -> String {
        scoped(&format!("ip:{client_ip}"), "login-attempts")
    }

    /// Password attempts against one account, across all addresses or from one address.
    pub fn login_user(user_id: &str, client_ip: Option<&str>) -> String {
        login_attempts(&format!("u:{user_id}"), client_ip)
    }

    /// Persistent fence for password logins crossing a full session revocation.
    pub fn login_generation(user_id: &str) -> String {
        scoped(&format!("u:{user_id}"), "login-generation")
    }

    /// Recognized client networks of completed password logins, as a network → deadline hash.
    pub fn login_known(user_id: &str) -> String {
        scoped(&format!("u:{user_id}"), "login-known")
    }

    /// Password attempts from one browser that completed a login (a device cookie).
    pub fn login_device(device_id: &str) -> String {
        scoped(&format!("dev:{device_id}"), "login-attempts")
    }

    /// Password attempts for an unknown identifier, across all addresses or from one address.
    pub fn login_identifier(identifier: &str, client_ip: Option<&str>) -> String {
        login_attempts(&format!("id:{}", digest(identifier)), client_ip)
    }

    fn login_attempts(tag: &str, client_ip: Option<&str>) -> String {
        match client_ip {
            Some(ip) => scoped(tag, &format!("login-attempts:{ip}")),
            None => scoped(tag, "login-attempts"),
        }
    }
}

/// Gateway traffic limits and organization limit overrides.
pub mod limits {
    use super::scoped;

    /// A client network's ingress allowance on one serving plane: a flood on
    /// one plane never spends another plane's allowance.
    pub fn ingress(plane: &str, client: &str) -> String {
        scoped(&format!("ip:{client}"), &format!("ingress:{plane}"))
    }

    /// A subject's rate limit bucket.
    pub fn subject_rate(subject: &str) -> String {
        scoped(&format!("sub:{subject}"), "rate")
    }

    /// A subject's quota bucket.
    pub fn subject_quota(subject: &str) -> String {
        scoped(&format!("sub:{subject}"), "quota")
    }

    /// An organization's rate limit bucket.
    pub fn org_rate(org_id: &str) -> String {
        scoped(&format!("org:{org_id}"), "rate")
    }

    /// An organization's quota bucket.
    pub fn org_quota(org_id: &str) -> String {
        scoped(&format!("org:{org_id}"), "quota")
    }

    /// An organization rate limit charged to the client address instead.
    pub fn org_ip_rate(client_ip: &str) -> String {
        scoped(&format!("ip:{client_ip}"), "org-rate")
    }

    /// An organization quota charged to the client address instead.
    pub fn org_ip_quota(client_ip: &str) -> String {
        scoped(&format!("ip:{client_ip}"), "org-quota")
    }

    /// An admin principal's own bucket; `principal` is `user:<id>` or
    /// `key:<id>`.
    pub fn admin_principal(principal: &str) -> String {
        scoped(&format!("admin:{principal}"), "requests")
    }

    /// The cached named-limit overrides of an organization.
    pub fn org_overrides(org_id: &str) -> String {
        scoped(&format!("org:{org_id}"), "limit-overrides")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(key: &str) -> &str {
        let root = format!("{ROOT}:");
        let rest = key.strip_prefix(&root).expect("schema root");
        let rest = rest.strip_prefix('{').expect("opening brace");
        let (tag, _) = rest.split_once('}').expect("closing brace");
        tag
    }

    #[test]
    fn revocations_follow_the_session_slot_only_when_a_session_exists() {
        let subject = session::subject("sid");
        assert_eq!(
            slot(&subject),
            slot(&session::revoked_jti("jti", Some("sid")))
        );
        assert_ne!(slot(&subject), slot(&session::revoked_jti("jti", None)));
        assert_ne!(
            session::revoked_jti("first", Some("sid")),
            session::revoked_jti("second", Some("sid"))
        );
    }

    #[test]
    fn the_entity_of_a_limit_bucket_names_its_owner() {
        let bucket = format!(
            "{}:monthly",
            limits::subject_quota("01JZ00000000000000000000U1")
        );
        assert_eq!(entity(&bucket), Some(("sub", "01JZ00000000000000000000U1")));
        assert_eq!(entity(&limits::org_quota("org-1")), Some(("org", "org-1")));
        assert_eq!(
            entity(&limits::org_ip_quota("2001:db8::1")),
            Some(("ip", "2001:db8::1"))
        );
        assert_eq!(entity(&scoped("untyped", "name")), None);
        assert_eq!(entity("other:{sub:1}:quota"), None);
    }

    #[test]
    fn every_key_has_one_tag_and_the_versioned_root() {
        let sid = "01JZ00000000000000000000AA";
        let keys = [
            session::subject(sid),
            session::refresh(sid),
            session::record(sid),
            session::index("01JZ00000000000000000000U1"),
            session::revoked_jti("jti", None),
            session::revoked_jti("jti", Some(sid)),
            api_key::subject("hash"),
            oauth::authorization_code("hash"),
            oauth::refresh_family("family"),
            oauth::authorize_interaction("interaction"),
            oauth::logout_request("interaction"),
            oauth::state("state"),
            oauth::client_assertion("client", "jti-hash"),
            otp::passwordless("challenge"),
            otp::pending_login("challenge"),
            otp::challenge("01JZ00000000000000000000U1", "challenge"),
            otp::verified(sid, "admin"),
            otp::request_ip("203.0.113.1"),
            otp::request_subject("alice@example.com", "203.0.113.1"),
            otp::request_user("01JZ00000000000000000000U1"),
            account::password_reset("token-hash"),
            account::password_reset_lookup("alice@example.com"),
            account::email_verification("token-hash"),
            account::email_verification_lookup("alice@example.com"),
            account::email_throttle("signup", "alice@example.com"),
            account::login_ip("203.0.113.1"),
            account::login_user("01JZ00000000000000000000U1", Some("203.0.113.1")),
            account::login_user("01JZ00000000000000000000U1", None),
            account::login_known("01JZ00000000000000000000U1"),
            account::login_device("01JZ00000000000000000000D1"),
            account::login_identifier("alice@example.com", Some("203.0.113.1")),
            account::login_identifier("alice@example.com", None),
            limits::ingress("gateway", "203.0.113.1"),
            limits::ingress("identity", "2001:db8::/64"),
            limits::subject_rate("01JZ00000000000000000000U1"),
            limits::subject_quota("01JZ00000000000000000000U1"),
            limits::org_rate("01JZ00000000000000000000O1"),
            limits::org_quota("01JZ00000000000000000000O1"),
            limits::org_ip_rate("203.0.113.1"),
            limits::org_ip_quota("203.0.113.1"),
            limits::admin_principal("user:01JZ00000000000000000000U1"),
            limits::org_overrides("01JZ00000000000000000000O1"),
        ];
        for key in keys {
            assert!(key.starts_with(&format!("{ROOT}:{{")), "{key}");
            let rest = key.strip_prefix(&format!("{ROOT}:{{")).unwrap();
            assert_eq!(rest.matches('}').count(), 1, "one tag in {key}");
            assert!(!tag(&key).is_empty(), "{key}");
            assert!(!tag(&key).contains(['{', '}']), "{key}");
        }
    }

    #[test]
    fn keys_of_one_entity_share_their_tag() {
        let sid = "01JZ00000000000000000000AA";
        let user = "01JZ00000000000000000000U1";
        assert_eq!(tag(&session::subject(sid)), tag(&session::refresh(sid)));
        assert_eq!(tag(&session::subject(sid)), tag(&session::record(sid)));
        assert_eq!(
            tag(&otp::verified(sid, "admin")),
            tag(&otp::verified(sid, "login"))
        );
        assert_eq!(
            tag(&account::login_user(user, Some("203.0.113.1"))),
            tag(&account::login_user(user, None))
        );
        assert_eq!(
            tag(&otp::request_user(user)),
            tag(&otp::challenge(user, "challenge"))
        );
        assert_eq!(
            tag(&limits::subject_rate(user)),
            tag(&limits::subject_quota(user))
        );
        assert_eq!(
            tag(&limits::org_rate("01JZ00000000000000000000O1")),
            tag(&limits::org_overrides("01JZ00000000000000000000O1"))
        );
        let email = "Alice@Example.com";
        assert_eq!(
            tag(&account::password_reset_lookup(email)),
            tag(&account::email_verification_lookup(email))
        );
    }

    #[test]
    fn free_form_components_are_hashed_out_of_the_tag() {
        let email = "victim{tag}@example.com";
        let key = account::password_reset_lookup(email);
        assert!(!key.contains("victim"));
        assert!(!tag(&key).contains('{'));
        assert_ne!(key, account::password_reset_lookup("other@example.com"));
    }

    #[test]
    fn exact_shapes_are_stable() {
        let sid = "01JZ00000000000000000000AA";
        assert_eq!(
            session::subject(sid),
            "stargate:v1:{s:01JZ00000000000000000000AA}:subject"
        );
        assert_eq!(api_key::subject("abc"), "stargate:v1:{k:abc}:subject");
        assert_eq!(
            otp::request_user("01JZ00000000000000000000U1"),
            "stargate:v1:{u:01JZ00000000000000000000U1}:otp-request"
        );
        assert_eq!(oauth::authorization_code("abc"), "stargate:v1:{c:abc}:code");
        assert_eq!(
            limits::ingress("gateway", "203.0.113.8"),
            "stargate:v1:{ip:203.0.113.8}:ingress:gateway"
        );
        assert_eq!(
            limits::ingress("identity", "2001:db8:1:2::/64"),
            "stargate:v1:{ip:2001:db8:1:2::/64}:ingress:identity"
        );
        assert_eq!(
            limits::admin_principal("key:01JZ00000000000000000000K1"),
            "stargate:v1:{admin:key:01JZ00000000000000000000K1}:requests"
        );
    }
}
