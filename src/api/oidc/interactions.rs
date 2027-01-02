//! The browser side of parked authorization requests (see
//! `iam::oidc::interactions` for the state).
//!
//! When `/oauth/authorize` needs an interactive login, the browser is sent to
//! the hosted auth app's login page with
//! `return_to=/oauth/authorize?interaction={id}`, which resumes the original
//! request after sign-in. The id also travels in the [`INTERACTION_COOKIE`]
//! for the page's no-JavaScript form post to `/oauth/login` (see `login.rs`).
//! Consent and step-up send the browser to the app's consent page (see
//! `consent.rs`) and step-up page.

use crate::iam::oidc::request::AuthorizationRequest;
use axum::body::Body;
use axum::response::Response;
use http::header::{CACHE_CONTROL, LOCATION};
use http::{HeaderValue, StatusCode};

pub(super) use crate::iam::oidc::interactions::{
    ConsentDecision, ConsentStage, INTERACTION_TTL_SECS, PendingAuthorization, StepUpStage,
    decide_consent, get, park, park_for_consent, park_for_step_up, take,
};

/// Endpoint the login page's form posts to when JavaScript is unavailable.
pub(crate) const LOGIN_ENDPOINT_PATH: &str = "/oauth/login";

/// Carries the parked request id to [`LOGIN_ENDPOINT_PATH`]. Being
/// `SameSite=Strict`, it is never sent with a cross-site post, so it also
/// guards the form post against login CSRF.
pub(crate) const INTERACTION_COOKIE: &str = "oauth_interaction";

pub(crate) fn interaction_cookie(id: &str, max_age_secs: u64, secure: bool) -> String {
    let mut cookie = format!(
        "{INTERACTION_COOKIE}={id}; Path={LOGIN_ENDPOINT_PATH}; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}"
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Path that resumes a parked request.
pub(crate) fn resume_path(id: &str) -> String {
    format!("/oauth/authorize?interaction={id}")
}

/// Query of the hosted auth app's login page.
#[derive(Default)]
pub(crate) struct LoginPage<'a> {
    /// Parked request to resume after sign-in.
    pub(crate) interaction: Option<&'a str>,
    /// Error code the page displays.
    pub(crate) error: Option<&'a str>,
    /// The relying party's `login_hint`, prefilled as the username.
    pub(crate) login_hint: Option<&'a str>,
    /// Presentation hints from the parked authorization request.
    pub(crate) ui: Option<&'a AuthorizationRequest>,
}

/// The hosted auth app's login page URL. `return_to` is absolute because
/// the app treats relative values as its own routes.
pub(crate) fn login_page_url(page: LoginPage) -> String {
    login_page_url_from(
        &crate::web::links::auth_app_href(),
        &crate::conf::public_base_url(),
        page,
    )
}

pub(super) fn expired_login_redirect() -> Response {
    see_other(&login_page_url(LoginPage {
        error: Some("interaction_expired"),
        ..LoginPage::default()
    }))
}

pub(super) fn see_other(location: &str) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    if let Ok(location) = HeaderValue::from_str(location) {
        response.headers_mut().insert(LOCATION, location);
    }
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn login_page_url_from(auth_app: &str, endpoint_base: &str, page: LoginPage) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if let Some(id) = page.interaction {
        let resume_url = format!("{}{}", endpoint_base.trim_end_matches('/'), resume_path(id));
        query.append_pair("return_to", &resume_url);
    }
    if let Some(error) = page.error {
        query.append_pair("error", error);
    }
    if let Some(hint) = page
        .login_hint
        .map(str::trim)
        .filter(|hint| !hint.is_empty())
    {
        query.append_pair("login_hint", hint);
    }
    if let Some(ui) = page.ui {
        append_ui_hints(&mut query, ui);
    }
    let query = query.finish();

    let login = format!("{}/login", auth_app.trim_end_matches('/'));
    if query.is_empty() {
        login
    } else {
        format!("{login}?{query}")
    }
}

/// The hosted auth app's step-up page (email code) for a parked request.
pub(crate) fn step_up_page_url(id: &str, ui: &AuthorizationRequest) -> String {
    interaction_page_url("step-up", id, ui)
}

/// The hosted auth app's consent page for a parked request.
pub(crate) fn consent_page_url(id: &str, ui: &AuthorizationRequest) -> String {
    interaction_page_url("consent", id, ui)
}

fn interaction_page_url(page: &str, id: &str, ui: &AuthorizationRequest) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("interaction", id);
    append_ui_hints(&mut query, ui);
    format!(
        "{}/{page}?{}",
        crate::web::links::auth_app_href().trim_end_matches('/'),
        query.finish()
    )
}

fn append_ui_hints(
    query: &mut url::form_urlencoded::Serializer<'_, String>,
    ui: &AuthorizationRequest,
) {
    for (name, value) in [
        ("ui_locales", ui.ui_locales.as_deref()),
        ("color_scheme", ui.color_scheme.as_deref()),
        ("flow", ui.ui_flow.as_deref()),
    ] {
        if let Some(value) = value {
            query.append_pair(name, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_are_see_other_and_not_cached() {
        let response = see_other("/oauth/authorize?interaction=abc");

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()[LOCATION],
            "/oauth/authorize?interaction=abc"
        );
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    }

    #[test]
    fn login_page_url_returns_to_the_parked_request() {
        assert_eq!(
            login_page_url_from(
                "/auth",
                "https://id.example.com/",
                LoginPage {
                    interaction: Some("abc"),
                    ..LoginPage::default()
                }
            ),
            "/auth/login?return_to=https%3A%2F%2Fid.example.com%2Foauth%2Fauthorize%3Finteraction%3Dabc"
        );
        assert_eq!(
            login_page_url_from(
                "https://login.example.com/",
                "https://id.example.com",
                LoginPage {
                    interaction: Some("abc"),
                    error: Some("invalid_credentials"),
                    login_hint: Some(" alice@example.com "),
                    ..LoginPage::default()
                }
            ),
            "https://login.example.com/login?return_to=https%3A%2F%2Fid.example.com%2Foauth%2Fauthorize%3Finteraction%3Dabc&error=invalid_credentials&login_hint=alice%40example.com"
        );
        assert_eq!(
            login_page_url_from(
                "/auth",
                "https://id.example.com",
                LoginPage {
                    error: Some("interaction_expired"),
                    login_hint: Some("  "),
                    ..LoginPage::default()
                }
            ),
            "/auth/login?error=interaction_expired"
        );
    }

    #[test]
    fn interaction_cookie_is_strict_and_scoped_to_the_login_endpoint() {
        let cookie = interaction_cookie("abc", 600, false);

        assert!(cookie.starts_with("oauth_interaction=abc; Path=/oauth/login;"));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Strict"));
        assert!(cookie.contains("Max-Age=600"));
        assert!(!cookie.contains("Secure"));
        assert!(interaction_cookie("abc", 600, true).ends_with("; Secure"));
    }

    #[test]
    fn login_errors_keep_only_normalized_presentation_hints() {
        let query: AuthorizationRequest = serde_json::from_value(serde_json::json!({
            "ui_locales": "fr it-IT en", "color_scheme": "dark", "ui_flow": "sample-flow",
        }))
        .unwrap();
        let url = login_page_url_from(
            "https://login.example.com/auth",
            "https://id.example.com",
            LoginPage {
                interaction: Some("abc"),
                error: Some("invalid_credentials"),
                ui: Some(&query),
                ..Default::default()
            },
        );
        let url = url::Url::parse(&url).unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(params["ui_locales"], "it");
        assert_eq!(params["color_scheme"], "dark");
        assert_eq!(params["flow"], "sample-flow");
        assert_eq!(params["error"], "invalid_credentials");

        for value in ["it ".repeat(1000), "\"><script>alert(1)</script>".into()] {
            let query: AuthorizationRequest = serde_json::from_value(serde_json::json!({
                "ui_locales": value, "color_scheme": value,
            }))
            .unwrap();
            let url = login_page_url_from(
                "/auth",
                "https://id.example.com",
                LoginPage {
                    ui: Some(&query),
                    ..Default::default()
                },
            );
            assert_eq!(url, "/auth/login");
        }
    }
}
