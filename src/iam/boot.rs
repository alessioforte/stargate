use anyhow::{Context, Result, bail, ensure};
use db::InstanceBootstrapResult;
use db::ent::{OAuthClient, Profile, TrustedAuditContext};
use tracing::info;
use url::Url;

use crate::conf::apps::console_public_url;

pub const DEFAULT_CONSOLE_OAUTH_CLIENT_ID: &str = "stargate_console";

pub async fn super_admin_exists() -> Result<bool> {
    crate::data::db::super_admin_exists().await
}

pub fn resolve_console_oauth_client_id(explicit: Option<String>) -> Result<String> {
    let client_id = explicit
        .or_else(|| nonempty_env("CONSOLE_OAUTH_CLIENT_ID"))
        .unwrap_or_else(|| DEFAULT_CONSOLE_OAUTH_CLIENT_ID.to_string());
    let client_id = client_id.trim().to_string();

    ensure!(
        !client_id.is_empty()
            && client_id.len() <= 128
            && client_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')),
        "console OAuth client ID must contain only ASCII letters, numbers, '.', '-', or '_'"
    );
    Ok(client_id)
}

pub fn resolve_console_oauth_redirect_uri(explicit: Option<String>) -> Result<String> {
    let redirect_uri = explicit
        .or_else(|| nonempty_env("CONSOLE_OAUTH_REDIRECT_URI"))
        .unwrap_or_else(default_console_oauth_redirect_uri);
    validate_console_oauth_redirect_uri(&redirect_uri)?;
    Ok(redirect_uri)
}

/// Whether `CONSOLE_OAUTH_REDIRECT_URI` supplies the Console callback, rather
/// than the default derived from the Console's public origin.
pub fn console_oauth_redirect_uri_configured() -> bool {
    nonempty_env("CONSOLE_OAUTH_REDIRECT_URI").is_some()
}

pub async fn bootstrap_instance(
    email: Option<String>,
    password: Option<String>,
    name: Option<String>,
    nickname: Option<String>,
    client_id: String,
    redirect_uri: String,
) -> Result<InstanceBootstrapResult> {
    let (profile, password_hash) = match (email, password) {
        (Some(email), Some(password)) => {
            if password.trim().is_empty() {
                bail!("password must not be empty");
            }
            ensure!(
                smtp::is_valid_address(&db::ent::canonical_email(&email)),
                "email must be a deliverable address"
            );
            ensure!(
                name.as_deref().is_none_or(db::ent::display_name_is_valid),
                "name must not contain control characters, line separators, or invisible formatting characters"
            );
            let nickname = nickname.unwrap_or_else(|| email.clone());
            if !db::ent::nickname_is_valid(&nickname, &email) {
                bail!(
                    "nickname must not be empty or exceed {} octets, and may contain '@' only as the account's own email",
                    db::ent::MAX_NICKNAME_LEN
                );
            }
            let hash = crate::iam::pwd::hash::hash_password(password)
                .await
                .context("failed to hash bootstrap password")?;
            (
                Some(Profile::new(email, nickname).given_name(name)),
                Some(hash),
            )
        }
        (None, None) => (None, None),
        _ => bail!("bootstrap requires both an email and a password for the first super admin"),
    };

    let post_logout_redirect_uri = console_post_logout_redirect_uri(&redirect_uri);
    let mut client = OAuthClient::new(
        client_id.clone(),
        None,
        "Stargate Console".to_string(),
        Some("Built-in public client for the Stargate Console".to_string()),
        "none".to_string(),
        vec![
            "authorization_code".to_string(),
            "refresh_token".to_string(),
        ],
        vec!["code".to_string()],
        vec![redirect_uri],
        vec![
            "openid".to_string(),
            "email".to_string(),
            "profile".to_string(),
            "offline_access".to_string(),
        ],
        Vec::new(),
        serde_json::json!({
            "first_party": true,
            "system": true,
        }),
    );
    client.post_logout_redirect_uris.0 = post_logout_redirect_uri.into_iter().collect();
    let result = crate::data::db::bootstrap_instance(
        profile,
        password_hash.as_deref(),
        client,
        TrustedAuditContext::system_control_plane(),
    )
    .await?;

    if result.super_admin_created {
        info!("First super admin bootstrapped");
    }
    if result.oauth_client_created {
        info!("Console OAuth client '{}' bootstrapped", client_id);
    }
    Ok(result)
}

/// The Console root, where it lands after RP-Initiated Logout: its callback
/// URI without `/auth/callback` (the Console derives the same value).
fn console_post_logout_redirect_uri(redirect_uri: &str) -> Option<String> {
    redirect_uri
        .strip_suffix("/auth/callback")
        .map(|base| format!("{base}/"))
}

fn nonempty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn default_console_oauth_redirect_uri() -> String {
    format!(
        "{}{}/auth/callback",
        console_public_url().trim_end_matches('/'),
        crate::conf::apps::console_app_base_path()
    )
}

fn validate_console_oauth_redirect_uri(redirect_uri: &str) -> Result<()> {
    ensure!(
        redirect_uri == redirect_uri.trim()
            && !redirect_uri.contains('*')
            && !redirect_uri.contains('#')
            && !redirect_uri.chars().any(char::is_whitespace),
        "console OAuth redirect URI is invalid"
    );
    let parsed = Url::parse(redirect_uri).context("console OAuth redirect URI must be absolute")?;
    let loopback = crate::iam::oidc::client_url::is_loopback_host(parsed.host_str());
    ensure!(
        parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback),
        "console OAuth redirect URI must use HTTPS; HTTP is allowed only for loopback hosts"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_post_logout_redirect_uri_is_the_console_root() {
        assert_eq!(
            console_post_logout_redirect_uri("https://id.example.com/stargate/auth/callback")
                .as_deref(),
            Some("https://id.example.com/stargate/")
        );
        assert_eq!(
            console_post_logout_redirect_uri("https://id.example.com/callback"),
            None
        );
    }

    #[test]
    fn the_console_origin_decides_the_registered_uris() {
        const CHILD: &str = "STARGATE_CONSOLE_ORIGIN_BOOTSTRAP_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "iam::boot::tests::the_console_origin_decides_the_registered_uris",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env_remove("CONSOLE_OAUTH_REDIRECT_URI")
                        .env_remove("CONSOLE_APP_BASE_PATH")
                        .env("CONSOLE_PUBLIC_URL", "https://console.example.com");
                },
            );
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let redirect = resolve_console_oauth_redirect_uri(None).unwrap();
        assert_eq!(
            redirect,
            "https://console.example.com/stargate/auth/callback"
        );
        assert_eq!(
            console_post_logout_redirect_uri(&redirect).as_deref(),
            Some("https://console.example.com/stargate/")
        );
    }

    #[test]
    fn a_single_origin_keeps_the_issuer_callback() {
        const CHILD: &str = "STARGATE_SINGLE_ORIGIN_BOOTSTRAP_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "iam::boot::tests::a_single_origin_keeps_the_issuer_callback",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env_remove("CONSOLE_OAUTH_REDIRECT_URI")
                        .env_remove("CONSOLE_APP_BASE_PATH")
                        .env_remove("CONSOLE_PUBLIC_URL")
                        .env("OAUTH_BASE_URL", "https://identity.example.com");
                },
            );
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let redirect = resolve_console_oauth_redirect_uri(None).unwrap();
        assert_eq!(
            redirect,
            "https://identity.example.com/stargate/auth/callback"
        );
        assert_eq!(
            console_post_logout_redirect_uri(&redirect).as_deref(),
            Some("https://identity.example.com/stargate/")
        );
    }

    #[test]
    fn validates_console_client_id() {
        assert_eq!(
            resolve_console_oauth_client_id(Some("stargate_console".to_string())).unwrap(),
            "stargate_console"
        );
        assert!(resolve_console_oauth_client_id(Some("bad client".to_string())).is_err());
    }

    #[test]
    fn redirect_uri_allows_https_and_loopback_http() {
        assert!(
            validate_console_oauth_redirect_uri(
                "https://identity.example.com/stargate/auth/callback"
            )
            .is_ok()
        );
        assert!(
            validate_console_oauth_redirect_uri("http://localhost:5050/stargate/auth/callback")
                .is_ok()
        );
        assert!(
            validate_console_oauth_redirect_uri("http://[::1]:5050/stargate/auth/callback").is_ok()
        );
        assert!(
            validate_console_oauth_redirect_uri(
                "http://identity.example.com/stargate/auth/callback"
            )
            .is_err()
        );
    }
}

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod bootstrap_tests {
    use super::{bootstrap_instance, super_admin_exists};
    use crate::data::db::with_test_database;

    const CLIENT_ID: &str = "stargate_console";
    const REDIRECT_URI: &str = "https://identity.example.com/stargate/auth/callback";

    async fn attempt(email: &str, name: Option<&str>) -> anyhow::Error {
        bootstrap_instance(
            Some(email.to_string()),
            Some("Str0ng-Passw0rd!".to_string()),
            name.map(str::to_string),
            None,
            CLIENT_ID.to_string(),
            REDIRECT_URI.to_string(),
        )
        .await
        .expect_err("invalid bootstrap input")
    }

    #[tokio::test]
    async fn invalid_input_stops_the_bootstrap_without_writing() {
        with_test_database(async {
            let error = attempt("not-an-email", None).await;
            assert!(error.to_string().contains("deliverable address"), "{error}");

            let error = attempt("admin@example.com", Some("Admin\r\nUser")).await;
            assert!(error.to_string().contains("control characters"), "{error}");

            let error = attempt("admin@example.com", Some("Admin\u{202E}User")).await;
            assert!(
                error.to_string().contains("invisible formatting"),
                "{error}"
            );

            assert!(!super_admin_exists().await.unwrap());
            assert!(
                crate::data::db::get_oauth_client_by_client_id(CLIENT_ID)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
    }
}
