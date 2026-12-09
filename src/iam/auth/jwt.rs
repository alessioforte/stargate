use super::jwt_keyring::{self, JWKS_DIR, SECRET_FILE};
use jwt::{Algorithm, JwtConfig, KeyMaterial};
use once_cell::sync::Lazy;
use std::{env, fs, io, path::Path};
use tools::parse_duration;
use tracing::info;

const DEFAULT_ACCESS_EXP: &str = "1h";
const DEFAULT_REFRESH_EXP: &str = "1d";
pub(crate) const DEFAULT_KEY_ID: &str = "stargate-current";

pub static JWT_CONFIG: Lazy<JwtConfig> = Lazy::new(|| {
    // Unset means "whatever the active key is"; RS256 for a first start.
    let configured = env::var("JWT_ALGORITHM")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value
                .trim()
                .parse::<Algorithm>()
                .expect("Invalid JWT algorithm")
        });

    let jwt_access_exp =
        env::var("JWT_ACCESS_EXP").unwrap_or_else(|_| DEFAULT_ACCESS_EXP.to_owned());
    let jwt_refresh_exp =
        env::var("JWT_REFRESH_EXP").unwrap_or_else(|_| DEFAULT_REFRESH_EXP.to_owned());
    let access_exp = representable_ttl(
        "JWT_ACCESS_EXP",
        parse_duration(&jwt_access_exp).expect("Invalid JWT access expiration duration"),
    );
    let refresh_exp = representable_ttl(
        "JWT_REFRESH_EXP",
        parse_duration(&jwt_refresh_exp).expect("Invalid JWT refresh expiration duration"),
    );

    let key_id = env::var("JWT_KID")
        .ok()
        .filter(|kid| !kid.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_KEY_ID.to_owned());
    // Optional RS256 key for ID tokens while JWT_KID is an EC key or an HMAC
    // secret (OpenID Connect requires RS256 support).
    let id_token_key_id = env::var("JWT_ID_TOKEN_KID")
        .ok()
        .map(|kid| kid.trim().to_owned())
        .filter(|kid| !kid.is_empty());

    let invalid = |error: String| -> ! { panic!("Invalid JWT signing keys: {error}") };
    let root = Path::new(JWKS_DIR);
    let (active, additional) = match configured {
        Some(algorithm @ (Algorithm::HS256 | Algorithm::HS384 | Algorithm::HS512)) => {
            let secret = env::var("JWT_SECRET").unwrap_or_else(|_| load_or_generate_secret(root));
            let active = KeyMaterial::from_secret(&key_id, algorithm, secret.as_bytes())
                .unwrap_or_else(|error| invalid(error.to_string()));
            let additional = match id_token_key_id.as_deref() {
                Some(id_key) => jwt_keyring::load_for_id_tokens(root, id_key)
                    .unwrap_or_else(|error| invalid(error)),
                None => Vec::new(),
            };
            (active, additional)
        }
        Some(algorithm) if !jwt_keyring::is_asymmetric(algorithm) => {
            panic!("Unsupported JWT algorithm: {algorithm:?}")
        }
        _ => {
            let keyring = jwt_keyring::load(root, &key_id, id_token_key_id.as_deref(), configured)
                .unwrap_or_else(|error| invalid(error));
            (keyring.active, keyring.additional)
        }
    };

    info!("JWT signing key: {} ({:?})", key_id, active.algorithm());
    for key in &additional {
        if Some(key.key_id()) != id_token_key_id.as_deref() {
            info!(
                "JWT verification key: {} ({:?})",
                key.key_id(),
                key.algorithm()
            );
        }
    }

    let mut config = JwtConfig::from_keyring(active, additional, access_exp, refresh_exp)
        .unwrap_or_else(|error| invalid(error.to_string()));
    if let Some(id_key) = id_token_key_id.as_deref() {
        config = config
            .with_id_token_key(id_key)
            .unwrap_or_else(|error| invalid(error.to_string()));
        if config.id_token_algorithm() != jwt_keyring::ID_TOKEN_ALGORITHM {
            invalid(format!(
                "JWT_ID_TOKEN_KID '{id_key}' is {:?}; ID token keys must be {:?}",
                config.id_token_algorithm(),
                jwt_keyring::ID_TOKEN_ALGORITHM
            ));
        }
        info!(
            "JWT ID token key: {} ({:?})",
            id_key,
            config.id_token_algorithm()
        );
    }
    if config.id_token_algorithm() != Algorithm::RS256 {
        tracing::warn!(
            "ID tokens are signed with {:?}; OpenID Connect requires RS256 support, so certified relying parties may reject this provider. Set JWT_ID_TOKEN_KID to an RS256 key.",
            config.id_token_algorithm()
        );
    }
    config
});

/// Reject a token lifetime whose expiry would leave the range of
/// [`jiff::Timestamp`]. The limit is technical, not a policy on how long a
/// token may live: every deadline the server computes has to be representable.
fn representable_ttl(name: &str, ttl: std::time::Duration) -> std::time::Duration {
    let duration = jiff::SignedDuration::try_from(ttl).ok();
    if duration.is_none_or(|duration| jiff::Timestamp::now().checked_add(duration).is_err()) {
        panic!("{name} is too large: a token expiry would leave the supported timestamp range");
    }
    ttl
}

/// The HMAC secret, generated on a keyring that has none. An existing secret
/// is never replaced: when several replicas start together on a fresh
/// keyring, the first publication wins and the others load it, so every
/// replica signs with the same secret.
fn load_or_generate_secret(root: &Path) -> String {
    let path = root.join(SECRET_FILE);
    if let Ok(secret) = fs::read_to_string(&path) {
        return secret;
    }

    let secret = pw::Generator::new(512).lowercase().digits().generate();
    match jwt_keyring::create_once(root, SECRET_FILE, secret.as_bytes()) {
        Ok(()) => secret,
        // Another replica published the secret first: sign with the same one.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::read_to_string(&path).expect("read the JWT HMAC secret another start published")
        }
        Err(error) => panic!(
            "Unable to write the JWT HMAC secret '{}': {error}",
            path.display()
        ),
    }
}

pub fn init() {
    Lazy::force(&JWT_CONFIG);
}

pub fn jwt_config() -> &'static JwtConfig {
    &JWT_CONFIG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_rejects_token_lifetimes_outside_the_supported_timestamp_range() {
        const CHILD: &str = "STARGATE_JWT_TTL_RANGE_TEST";
        if std::env::var_os(CHILD).is_none() {
            for variable in ["JWT_ACCESS_EXP", "JWT_REFRESH_EXP"] {
                let output = crate::conf::child_test::run(
                    "iam::auth::jwt::tests::startup_rejects_token_lifetimes_outside_the_supported_timestamp_range",
                    |command| {
                        command.env(CHILD, "1").env(variable, "253402300800s");
                    },
                );
                assert!(
                    !output.status.success(),
                    "{variable} outside the timestamp range must stop startup"
                );
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains(variable),
                    "{variable}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            return;
        }
        init();
    }

    /// Replicas that share one keyring volume can start together on a fresh
    /// keyring. Threads stand in for them: the secret has no in-process lock,
    /// so they race on the filesystem exactly as processes do.
    #[test]
    fn racing_starts_on_a_fresh_keyring_publish_one_secret() {
        const STARTS: usize = 8;
        let root =
            std::env::temp_dir().join(format!("stargate-jwt-secret-{}", ulid::Ulid::generate()));
        let barrier = std::sync::Barrier::new(STARTS);
        let secrets: Vec<_> = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..STARTS)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        load_or_generate_secret(&root)
                    })
                })
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .collect()
        });

        assert!(!secrets[0].is_empty());
        assert!(secrets.iter().all(|secret| secret == &secrets[0]));
        assert_eq!(
            fs::read_to_string(root.join(SECRET_FILE)).unwrap(),
            secrets[0],
            "the published secret is complete"
        );
        assert_eq!(
            load_or_generate_secret(&root),
            secrets[0],
            "a later start loads the published secret"
        );

        let entries: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [SECRET_FILE], "no staging file is left behind");
        fs::remove_dir_all(root).unwrap();
    }
}
