use crate::api::middleware::features::disabled;
use crate::conf::apps::console_app_base_path;
use crate::conf::features::{Feature, features};
use crate::web::headers::hosted_app_middleware;
use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::any;
use std::path::PathBuf;
use tower_http::services::{ServeDir, ServeFile};

const DEFAULT_CONSOLE_APP_DIR: &str = ".stargate/apps/console";

pub fn router() -> Router {
    let base_path = console_app_base_path();
    if !features().console {
        return disabled_router(&base_path);
    }
    let app_dir = std::env::var_os("CONSOLE_APP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONSOLE_APP_DIR));
    router_from(base_path, app_dir)
}

/// `CONSOLE_ENABLED=false`: the base path and everything under it answer
/// `404 feature.disabled` instead of falling through to the gateway.
fn disabled_router(base_path: &str) -> Router {
    let answer = any(|| async { disabled(Feature::Console) });
    Router::new().nest_service(base_path, answer)
}

fn router_from(base_path: String, app_dir: PathBuf) -> Router {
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
        .nest_service(&base_path, service)
        .layer(from_fn_with_state(
            super::console_app_policy(),
            hosted_app_middleware,
        ))
}

#[cfg(test)]
mod tests {
    use super::{disabled_router, router_from};
    use axum::body::Body;
    use http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tower::ServiceExt;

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

        let app = router_from("/stargate".to_string(), dir.clone());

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
    async fn console_pages_and_assets_carry_security_and_cache_headers() {
        let dir = temp_console_app_dir();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "console-index").unwrap();
        std::fs::write(dir.join("assets/app-abc123.js"), "console.log('ok');").unwrap();

        let app = router_from("/stargate".to_string(), dir.clone());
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

    fn temp_console_app_dir() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "stargate-console-app-test-{}-{nanos}",
            std::process::id()
        ))
    }
}
