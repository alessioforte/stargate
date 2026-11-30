use crate::conf::apps::auth_app_base_path;
use crate::web::headers::hosted_app_middleware;
use axum::Router;
use axum::middleware::from_fn_with_state;
use std::path::PathBuf;
use tower_http::services::{ServeDir, ServeFile};

const DEFAULT_AUTH_APP_DIR: &str = ".stargate/apps/auth";

pub fn router() -> Router {
    let app_dir = std::env::var_os("AUTH_APP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_AUTH_APP_DIR));
    router_from(auth_app_base_path(), app_dir)
}

/// Pages the provider sends browsers to. The app build prerenders them
/// (apps/auth/scripts/prerender.mjs, same list) into `<route>.html` so their
/// forms work without JavaScript.
const PRERENDERED_ROUTES: [&str; 3] = ["login", "logout", "signed-out"];

fn router_from(base_path: String, app_dir: PathBuf) -> Router {
    let index = app_dir.join("index.html");
    // Builds without a prerendered page fall back to the client-rendered index.
    let page_file = |path: PathBuf| ServeFile::new(path).precompressed_gzip().precompressed_br();
    let mut router = Router::new();
    for route in PRERENDERED_ROUTES {
        let page = app_dir.join(format!("{route}.html"));
        let page = if page.is_file() { page } else { index.clone() };
        router = router.route_service(&format!("{base_path}/{route}"), page_file(page));
    }
    let service = ServeDir::new(app_dir)
        .precompressed_gzip()
        .precompressed_br()
        .fallback(page_file(index));
    router
        .nest_service(&base_path, service)
        .layer(from_fn_with_state(
            super::auth_app_policy(),
            hosted_app_middleware,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn body_of(router: Router, uri: &str) -> String {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let response = router.oneshot(request).await.unwrap();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn response_of(
        router: Router,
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

    fn app_dir(name: &str, prerendered: bool) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "index").unwrap();
        if prerendered {
            for route in PRERENDERED_ROUTES {
                std::fs::write(dir.join(format!("{route}.html")), route).unwrap();
            }
        }
        dir
    }

    #[tokio::test]
    async fn serves_prerendered_pages_only_on_their_routes() {
        let dir = app_dir("auth-app-login", true);
        let router = router_from("/auth".to_string(), dir.clone());

        assert_eq!(body_of(router.clone(), "/auth/login").await, "login");
        assert_eq!(
            body_of(router.clone(), "/auth/login?return_to=x").await,
            "login"
        );
        assert_eq!(body_of(router.clone(), "/auth/logout").await, "logout");
        assert_eq!(
            body_of(router.clone(), "/auth/logout?error=logout_expired").await,
            "logout"
        );
        assert_eq!(
            body_of(router.clone(), "/auth/signed-out").await,
            "signed-out"
        );
        assert_eq!(body_of(router, "/auth/signup").await, "index");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn login_route_falls_back_to_index_without_prerender() {
        let dir = app_dir("auth-app-index", false);
        let router = router_from("/auth".to_string(), dir.clone());

        assert_eq!(body_of(router, "/auth/login").await, "index");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn pages_and_assets_carry_security_and_cache_headers() {
        let dir = app_dir("auth-app-headers", true);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/app-abc123.js"), "asset").unwrap();
        let router = router_from("/auth".to_string(), dir.clone());

        let page = response_of(router.clone(), "/auth/login", &[]).await;
        let csp = header(&page, "content-security-policy");
        assert!(csp.contains("script-src 'self'"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        assert!(csp.contains("base-uri 'self'"), "{csp}");
        assert!(!csp.contains("form-action"), "{csp}");
        assert_eq!(header(&page, "referrer-policy"), "strict-origin");
        assert!(header(&page, "permissions-policy").contains("camera=()"));
        assert_eq!(header(&page, "cross-origin-opener-policy"), "same-origin");
        assert_eq!(header(&page, "cache-control"), "no-cache");

        let asset = response_of(router, "/auth/assets/app-abc123.js", &[]).await;
        assert_eq!(
            header(&asset, "cache-control"),
            "public, max-age=31536000, immutable"
        );
        assert!(header(&asset, "content-security-policy").contains("script-src 'self'"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn serves_precompressed_assets_when_the_client_accepts_them() {
        let dir = app_dir("auth-app-precompressed", false);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/app.js"), "plain").unwrap();
        std::fs::write(dir.join("assets/app.js.gz"), "gzipped").unwrap();
        let router = router_from("/auth".to_string(), dir.clone());

        let response = response_of(
            router,
            "/auth/assets/app.js",
            &[("accept-encoding", "gzip")],
        )
        .await;

        assert_eq!(header(&response, "content-encoding"), "gzip");
        let vary = response
            .headers()
            .get_all("vary")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>()
            .join(",");
        let tokens = vary
            .split(',')
            .map(|token| token.trim().to_ascii_lowercase())
            .collect::<Vec<_>>();
        assert_eq!(tokens, vec!["accept-encoding"]);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&body[..], b"gzipped");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
