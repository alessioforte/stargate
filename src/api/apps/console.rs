use crate::api::middleware::features::disabled;
use crate::conf::apps::console_app_base_path;
use crate::conf::features::{Feature, features};
use crate::web::headers::hosted_app_middleware;
use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::OnceLock;
use tower_http::services::{ServeDir, ServeFile};

const DEFAULT_CONSOLE_APP_DIR: &str = ".stargate/apps/console";

/// The deployment values the Console browser app needs before its first call,
/// published under the app's path so one image serves any origin. The admin API
/// is not here: it is the origin the Console itself was served from, and no
/// value is a secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConsoleConfig {
    /// OAuth/OIDC issuer: authorize, token, revoke, and logout.
    issuer: String,
    /// Public base URL of the hosted auth app.
    auth_url: String,
    /// OAuth client the Console signs in with.
    client_id: String,
    /// Callback registered on that client.
    redirect_uri: String,
}

impl ConsoleConfig {
    /// The same values `admin bootstrap` registers, so the browser and the
    /// provider agree without build-time configuration.
    fn from_deployment() -> Result<Self, String> {
        Ok(Self {
            issuer: crate::conf::public_base_url(),
            auth_url: crate::conf::apps::auth_app_public_url(),
            client_id: crate::iam::boot::resolve_console_oauth_client_id(None)
                .map_err(|error| format!("CONSOLE_OAUTH_CLIENT_ID: {error}"))?,
            redirect_uri: crate::iam::boot::resolve_console_oauth_redirect_uri(None).map_err(
                |error| {
                    // Name the source: a derived callback has no variable the
                    // operator can fix directly.
                    let source = if crate::iam::boot::console_oauth_redirect_uri_configured() {
                        "CONSOLE_OAUTH_REDIRECT_URI"
                    } else {
                        "Console callback derived from CONSOLE_PUBLIC_URL (or the public base URL)"
                    };
                    format!("{source}: {error}")
                },
            )?,
        })
    }
}

static CONFIG: OnceLock<ConsoleConfig> = OnceLock::new();

/// Reads and validates the Console's public configuration once at startup, so
/// an invalid deployment value stops the server instead of breaking sign-in in
/// the browser. With the Console disabled the values are never read: a
/// switched-off capability must not block startup.
pub(crate) fn init() -> Result<(), String> {
    if !features().console {
        return Ok(());
    }
    let config = ConsoleConfig::from_deployment()?;
    let _ = CONFIG.set(config);
    Ok(())
}

fn config() -> &'static ConsoleConfig {
    CONFIG.get_or_init(|| {
        ConsoleConfig::from_deployment().expect("Console configuration is validated at startup")
    })
}

async fn get_config(State(config): State<ConsoleConfig>) -> Response {
    let mut response = Json(config).into_response();
    // The values follow the server's runtime settings and may change between
    // page loads, so a browser or proxy must not reuse an old response.
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

pub fn router() -> Router {
    let base_path = console_app_base_path();
    if !features().console {
        return disabled_router(&base_path);
    }
    let app_dir = std::env::var_os("CONSOLE_APP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONSOLE_APP_DIR));
    router_from(base_path, app_dir, config().clone())
}

/// `CONSOLE_ENABLED=false`: the base path and everything under it answer
/// `404 feature.disabled` instead of falling through to the gateway.
fn disabled_router(base_path: &str) -> Router {
    let answer = any(|| async { disabled(Feature::Console) });
    Router::new().nest_service(base_path, answer)
}

fn router_from(base_path: String, app_dir: PathBuf, config: ConsoleConfig) -> Router {
    let index = app_dir.join("index.html");
    let service = ServeDir::new(app_dir)
        .precompressed_gzip()
        .precompressed_br()
        .fallback(
            ServeFile::new(index)
                .precompressed_gzip()
                .precompressed_br(),
        );

    Router::new()
        .route(
            &format!("{base_path}/config.json"),
            get(get_config).with_state(config),
        )
        .nest_service(&base_path, service)
        .layer(from_fn_with_state(
            super::console_app_policy(),
            hosted_app_middleware,
        ))
}

#[cfg(test)]
mod tests {
    use super::{ConsoleConfig, disabled_router, router_from};
    use axum::body::Body;
    use http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::path::PathBuf;
    use tower::ServiceExt;

    fn test_config() -> ConsoleConfig {
        ConsoleConfig {
            issuer: "https://identity.example.com".to_string(),
            auth_url: "https://identity.example.com/auth".to_string(),
            client_id: "stargate_console".to_string(),
            redirect_uri: "https://identity.example.com/stargate/auth/callback".to_string(),
        }
    }

    async fn response_of(
        router: axum::Router,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut builder = Request::builder().uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        router
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn header(response: &axum::response::Response, name: &str) -> String {
        response
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap().to_string())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn serves_console_spa_under_base_path() {
        let dir = temp_console_app_dir();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "console-index").unwrap();
        std::fs::write(dir.join("assets/app.js"), "console.log('ok');").unwrap();

        let app = router_from("/stargate".to_string(), dir.clone(), test_config());

        let spa = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/stargate/users")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(spa.status(), StatusCode::OK);
        let body = spa.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"console-index");

        let asset = app
            .oneshot(
                Request::builder()
                    .uri("/stargate/assets/app.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(asset.status(), StatusCode::OK);
        let body = asset.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"console.log('ok');");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn publishes_the_console_configuration_before_the_spa_fallback() {
        let dir = temp_console_app_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "console-index").unwrap();
        let config = test_config();

        let app = router_from("/stargate".to_string(), dir.clone(), config.clone());
        let response = response_of(app, "/stargate/config.json", &[]).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(header(&response, "content-type"), "application/json");
        assert_eq!(header(&response, "cache-control"), "no-cache");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({
                "issuer": config.issuer,
                "authUrl": config.auth_url,
                "clientId": config.client_id,
                "redirectUri": config.redirect_uri,
            })
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn console_pages_and_assets_carry_security_and_cache_headers() {
        let dir = temp_console_app_dir();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "console-index").unwrap();
        std::fs::write(dir.join("assets/app-abc123.js"), "console.log('ok');").unwrap();

        let app = router_from("/stargate".to_string(), dir.clone(), test_config());
        let page = response_of(app.clone(), "/stargate/users", &[]).await;
        let csp = header(&page, "content-security-policy");
        assert!(csp.contains("script-src 'self'"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        assert!(csp.contains("form-action 'self'"), "{csp}");
        assert_eq!(header(&page, "referrer-policy"), "strict-origin");
        assert!(header(&page, "permissions-policy").contains("camera=()"));
        assert_eq!(header(&page, "cross-origin-opener-policy"), "same-origin");
        assert_eq!(header(&page, "cache-control"), "no-cache");

        let asset = response_of(app, "/stargate/assets/app-abc123.js", &[]).await;
        assert_eq!(
            header(&asset, "cache-control"),
            "public, max-age=31536000, immutable"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_disabled_console_answers_not_found_without_reaching_the_fallback() {
        let app = disabled_router("/stargate").fallback(|| async { StatusCode::IM_A_TEAPOT });

        for uri in [
            "/stargate",
            "/stargate/",
            "/stargate/users",
            "/stargate/assets/app.js",
            "/stargate/config.json",
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["code"], "feature.disabled", "{uri}");
            assert_eq!(json["params"]["feature"], "console", "{uri}");
        }

        let other = app
            .oneshot(
                Request::builder()
                    .uri("/elsewhere")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(other.status(), StatusCode::IM_A_TEAPOT);
    }

    /// The config values of a deployment where the Console and the provider
    /// share one origin: one image, no build-time URLs.
    #[test]
    fn a_single_origin_deployment_publishes_the_provider_origin() {
        const CHILD: &str = "STARGATE_CONSOLE_SINGLE_ORIGIN_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "api::apps::console::tests::a_single_origin_deployment_publishes_the_provider_origin",
                |command| {
                    clean_feature_env(command)
                        .env(CHILD, "1")
                        .env("OAUTH_BASE_URL", "https://identity.example.com")
                        .env_remove("CONSOLE_PUBLIC_URL")
                        .env_remove("CONSOLE_OAUTH_CLIENT_ID")
                        .env_remove("CONSOLE_OAUTH_REDIRECT_URI")
                        .env_remove("AUTH_PUBLIC_BASE_URL");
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

        super::init().unwrap();
        assert_eq!(
            super::config(),
            &ConsoleConfig {
                issuer: "https://identity.example.com".to_string(),
                auth_url: "https://identity.example.com/auth".to_string(),
                client_id: "stargate_console".to_string(),
                redirect_uri: "https://identity.example.com/stargate/auth/callback".to_string(),
            }
        );
    }

    /// The same build served from a separate Console origin: OAuth stays on the
    /// issuer, the callback is on the Console's own origin.
    #[test]
    fn a_separate_console_origin_keeps_oauth_on_the_issuer() {
        const CHILD: &str = "STARGATE_CONSOLE_SEPARATE_ORIGIN_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "api::apps::console::tests::a_separate_console_origin_keeps_oauth_on_the_issuer",
                |command| {
                    clean_feature_env(command)
                        .env(CHILD, "1")
                        .env("OAUTH_BASE_URL", "https://identity.example.com")
                        .env("AUTH_PUBLIC_BASE_URL", "https://auth.example.com")
                        .env("CONSOLE_PUBLIC_URL", "https://console.example.com")
                        .env("CONSOLE_OAUTH_CLIENT_ID", "console_client")
                        .env_remove("CONSOLE_OAUTH_REDIRECT_URI");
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

        super::init().unwrap();
        assert_eq!(
            super::config(),
            &ConsoleConfig {
                issuer: "https://identity.example.com".to_string(),
                auth_url: "https://auth.example.com".to_string(),
                client_id: "console_client".to_string(),
                redirect_uri: "https://console.example.com/stargate/auth/callback".to_string(),
            }
        );
    }

    /// Child tests inherit the caller's environment; drop feature settings so
    /// an unrelated `SIGNUP_MODE` or half-configured provider cannot change the
    /// outcome.
    fn clean_feature_env(command: &mut std::process::Command) -> &mut std::process::Command {
        command
            .env_remove("SIGNUP_MODE")
            .env_remove("SIGNUP_ALLOWED_DOMAINS")
            .env_remove("PASSWORDLESS_LOGIN_ENABLED")
            .env_remove("GOOGLE_OAUTH_CLIENT_ID")
            .env_remove("GOOGLE_OAUTH_CLIENT_SECRET")
            .env_remove("GITHUB_OAUTH_CLIENT_ID")
            .env_remove("GITHUB_OAUTH_CLIENT_SECRET")
    }

    /// A switched-off capability must not block startup: with
    /// `CONSOLE_ENABLED=false` an unusable derived callback is never read.
    #[test]
    fn a_disabled_console_does_not_validate_its_configuration() {
        const CHILD: &str = "STARGATE_CONSOLE_DISABLED_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "api::apps::console::tests::a_disabled_console_does_not_validate_its_configuration",
                |command| {
                    clean_feature_env(command)
                        .env(CHILD, "1")
                        .env("CONSOLE_ENABLED", "false")
                        .env("OAUTH_BASE_URL", "http://identity.internal:5050")
                        .env_remove("CONSOLE_PUBLIC_URL")
                        .env_remove("CONSOLE_OAUTH_CLIENT_ID")
                        .env_remove("CONSOLE_OAUTH_REDIRECT_URI");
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

        super::init().unwrap();
    }

    /// With the Console enabled the same callback stops startup, and the
    /// message names the derived source instead of an unset variable.
    #[test]
    fn an_enabled_console_rejects_an_unusable_callback_at_startup() {
        const CHILD: &str = "STARGATE_CONSOLE_STARTUP_FAILURE_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "api::apps::console::tests::an_enabled_console_rejects_an_unusable_callback_at_startup",
                |command| {
                    clean_feature_env(command)
                        .env(CHILD, "1")
                        .env_remove("CONSOLE_ENABLED")
                        .env("OAUTH_BASE_URL", "http://identity.internal:5050")
                        .env_remove("CONSOLE_PUBLIC_URL")
                        .env_remove("CONSOLE_OAUTH_CLIENT_ID")
                        .env_remove("CONSOLE_OAUTH_REDIRECT_URI");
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

        let error = super::init().unwrap_err();
        assert!(error.contains("must use HTTPS"), "{error}");
        assert!(error.contains("derived from CONSOLE_PUBLIC_URL"), "{error}");
    }

    fn temp_console_app_dir() -> PathBuf {
        std::env::temp_dir().join(format!(
            "stargate-console-app-test-{}",
            ulid::Ulid::generate()
        ))
    }
}
