pub mod auth;
pub mod console;

use crate::web::headers::HostedAppPolicy;
use crate::web::origin::origin_of_url;

/// Browser-serialized origins of deployment URLs, for a hosted app's CSP. A
/// relative value (for example `AUTH_PUBLIC_BASE_URL=/auth`) is the app's own
/// origin, which `'self'` already covers.
fn deployment_origins(urls: &[String]) -> Vec<String> {
    urls.iter()
        .filter_map(|url| origin_of_url(url).ok())
        .map(|origin| origin.to_url())
        .collect()
}

/// The auth app talks to the API on the public origin, and submits its no-JS
/// forms there. When the app itself is hosted elsewhere, its origin comes from
/// `AUTH_PUBLIC_BASE_URL`.
pub(crate) fn auth_app_policy() -> HostedAppPolicy {
    let mut urls = vec![crate::conf::public_base_url()];
    if let Some(auth_app) = std::env::var("AUTH_PUBLIC_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        urls.push(auth_app);
    }
    HostedAppPolicy::new(&deployment_origins(&urls))
}

/// The Console calls the issuer for OAuth, the message catalog, and the
/// profile, and its own origin for `/admin`.
pub(crate) fn console_app_policy() -> HostedAppPolicy {
    let urls = vec![
        crate::conf::public_base_url(),
        crate::conf::apps::console_public_url(),
    ];
    HostedAppPolicy::with_form_action(&deployment_origins(&urls))
}
