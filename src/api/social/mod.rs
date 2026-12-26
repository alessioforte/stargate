//! Sign-in with Google and GitHub.
//!
//! Browsers start at `/oauth/{provider}/start`, which binds a `state` to a
//! cookie and redirects to the provider; its callback (`/oauth/{provider}`)
//! redirects to the auth app for login MFA or organization selection.
//! API clients take a `state` from `POST /oauth/state`, run the provider's
//! authorization themselves, and get a challenge or tokens as JSON.

pub mod github;
pub mod google;
pub(crate) mod state;

pub use state::post_state;

use crate::api::account::session::{session_cookie, session_response};
use crate::conf::features::{SelfServiceRefusal, features};
use crate::ctx::audit_request_from;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::fed::state::{BrowserSignIn, OAuthState, create_oauth_state, take_oauth_state};
use crate::iam::otp::service::maybe_start_login_mfa;
use crate::iam::otp::types::{LoginFirstFactor, LoginMfaRequiredResponse};
use crate::iam::sess::issuance::{IssuedSession, start_user_session};
use crate::web::request::RequestExt;
use axum::extract::{Query, Request};
use axum::response::{IntoResponse, Response};
use db::ent::TrustedAuditRequest;
use http::header::{CACHE_CONTROL, LOCATION, SET_COOKIE};
use http::{HeaderValue, StatusCode};
use serde::Deserialize;

/// Binds a browser sign-in to the browser that started it, so a callback URL
/// from someone else's sign-in cannot sign this browser in (login CSRF).
const STATE_COOKIE: &str = "social_state";
/// As long as the state itself (`iam::fed::state`).
const STATE_COOKIE_MAX_AGE_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    Google,
    GitHub,
}

impl Provider {
    /// The name in error params and logs.
    const fn display_name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::GitHub => "GitHub",
        }
    }

    /// The name in URLs and in `/account/features`.
    const fn slug(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::GitHub => "github",
        }
    }

    fn authorize_url(
        self,
        state: &str,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        match self {
            Self::Google => idp::google::google_authorize_url(state),
            Self::GitHub => idp::github::github_authorize_url(state),
        }
    }

    async fn sign_in(
        self,
        code: &str,
        audit_request: TrustedAuditRequest,
        locale: Option<tools::Locale>,
    ) -> Result<db::ent::User, ErrorResponse> {
        match self {
            Self::Google => google::sign_in(code, audit_request, locale).await,
            Self::GitHub => github::sign_in(code, audit_request, locale).await,
        }
    }
}

/// A first sign-in creates the account only as self-registration would
/// (`SIGNUP_MODE=open`, an allowed email domain); otherwise the person needs
/// an invitation or an account created by an administrator.
fn ensure_provisioning(provider: &'static str, email: &str) -> Result<(), ErrorResponse> {
    match features().self_service_signup(email) {
        Ok(()) => Ok(()),
        Err(SelfServiceRefusal::Disabled) => {
            Err(ErrorResponse::new(ErrorCode::SocialAccountNotProvisioned)
                .with_param("provider", provider))
        }
        Err(SelfServiceRefusal::DomainNotAllowed(domain)) => {
            Err(ErrorResponse::new(ErrorCode::SignupDomainNotAllowed).with_param("domain", domain))
        }
    }
}

/// The provider's verified email must be one Stargate can store: the same
/// length and syntax rule as every other address ingress, checked before any
/// account read or write. The refusal stays in the social family, so the
/// hosted login page can explain it instead of surfacing a `500`.
fn ensure_provider_email(provider: &'static str, email: &str) -> Result<(), ErrorResponse> {
    if crate::iam::user::emails::email_address_is_valid(email) {
        return Ok(());
    }
    tracing::warn!(
        provider,
        "social sign-in refused an address Stargate cannot store"
    );
    Err(ErrorResponse::new(ErrorCode::SocialEmailInvalid).with_param("provider", provider))
}

#[derive(Debug, Deserialize)]
struct StartQuery {
    return_to: Option<String>,
}

/// The origin the browser reached this server at: its `Host`, with `https`
/// when this request arrived over TLS or the proxy in front of it terminates
/// TLS ([`crate::web::request::RequestExt::is_https`]).
fn request_origin(req: &Request) -> Option<String> {
    let host = req.headers().get(http::header::HOST)?.to_str().ok()?;
    let scheme = if req.is_https() { "https" } else { "http" };
    Some(format!("{scheme}://{host}"))
}

/// `/oauth/{provider}/start`: a state bound to this browser, then the
/// provider's authorization page. `own_origin` is [`request_origin`].
async fn start(
    provider: Provider,
    uri: http::Uri,
    own_origin: Option<String>,
    secure: bool,
) -> Result<Response, ErrorResponse> {
    let Query(query) = Query::<StartQuery>::try_from_uri(&uri).map_err(|error| {
        ErrorResponse::new(ErrorCode::RequestInvalidQuery).with_message(error.body_text())
    })?;
    let return_to = match query
        .return_to
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => None,
        Some(value) => Some(safe_return_to(value, own_origin).ok_or_else(|| {
            tracing::warn!(
                return_to = value,
                "social sign-in refused a return_to outside this deployment (allowed: paths, and the origins of JWT_ISSUER, OAUTH_BASE_URL, AUTH_PUBLIC_BASE_URL, TRUSTED_ORIGINS, CORS_ORIGINS, and this server)"
            );
            ErrorResponse::new(ErrorCode::RequestInvalidQuery).with_param("field", "return_to")
        })?),
    };

    let record = OAuthState {
        browser: Some(BrowserSignIn {
            provider: provider.slug().to_string(),
            return_to,
        }),
    };
    let state = create_oauth_state(&record).await?;
    let location = provider.authorize_url(&state).map_err(|error| {
        tracing::error!(%error, provider = provider.display_name(), "cannot build the authorization URL");
        ErrorResponse::new(ErrorCode::SystemInternal)
    })?;
    Ok(redirect(
        &location,
        &[state_cookie(&state, STATE_COOKIE_MAX_AGE_SECS, secure)],
    ))
}

#[derive(Debug, Default, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    /// Set by the provider when the user did not authorize.
    error: Option<String>,
}

/// `/oauth/{provider}`, where the provider returns the browser.
async fn callback(req: Request, provider: Provider) -> Response {
    let audit_request = audit_request_from(req.extensions());
    let locale = crate::web::request::accept_language(req.headers());
    let bound_state = req.get_cookie_value(STATE_COOKIE);
    let secure = req.is_https();
    let query = match Query::<CallbackQuery>::try_from_uri(req.uri()) {
        Ok(Query(query)) => query,
        Err(error) if bound_state.is_none() => {
            return ErrorResponse::new(ErrorCode::RequestInvalidQuery)
                .with_message(error.body_text())
                .into_response();
        }
        Err(_) => CallbackQuery::default(),
    };
    let record = match nonempty(query.state.as_deref()) {
        Some(state) => match take_oauth_state(state).await {
            Ok(record) => record,
            Err(error) => return ErrorResponse::from(error).into_response(),
        },
        None => None,
    };

    match record {
        Some(OAuthState {
            browser: Some(browser),
        }) => {
            browser_callback(
                provider,
                browser,
                query,
                bound_state,
                audit_request,
                locale,
                secure,
            )
            .await
        }
        // The browser started a sign-in whose state expired or was used.
        None if bound_state.is_some() => login_failure(None, LoginError::Failed, secure),
        Some(OAuthState { browser: None }) => {
            match api_callback(provider, &query, audit_request, locale, secure).await {
                Ok(response) => response,
                Err(error) => error.into_response(),
            }
        }
        None => {
            let code = if nonempty(query.code.as_deref()).is_none() {
                ErrorCode::SocialAuthorizationCodeMissing
            } else {
                ErrorCode::SocialStateInvalid
            };
            ErrorResponse::new(code).into_response()
        }
    }
}

async fn browser_callback(
    provider: Provider,
    browser: BrowserSignIn,
    query: CallbackQuery,
    bound_state: Option<String>,
    audit_request: TrustedAuditRequest,
    locale: Option<tools::Locale>,
    secure: bool,
) -> Response {
    let return_to = browser.return_to.as_deref();
    // Only the browser that started this sign-in may finish it.
    if bound_state.as_deref() != query.state.as_deref() || browser.provider != provider.slug() {
        tracing::warn!(
            provider = provider.display_name(),
            "social sign-in state does not match this browser"
        );
        return login_failure(return_to, LoginError::Failed, secure);
    }
    if query.error.is_some() {
        return login_failure(return_to, LoginError::Cancelled, secure);
    }
    let Some(code) = nonempty(query.code.as_deref()) else {
        return login_failure(return_to, LoginError::Failed, secure);
    };
    match sign_in(provider, code, audit_request, locale).await {
        Ok(FederatedLogin::MfaRequired(challenge)) => {
            let mut params = vec![("challenge_id", challenge.challenge_id.as_str())];
            params.extend(return_to.map(|value| ("return_to", value)));
            let location = crate::web::links::auth_app_redirect("login/mfa", &params);
            redirect(&location, &[state_cookie("", 0, secure)])
        }
        Ok(FederatedLogin::SignedIn(session)) => {
            let params: Vec<(&str, &str)> = return_to
                .map(|return_to| vec![("return_to", return_to)])
                .unwrap_or_default();
            // Through the organization picker, as after a password sign-in.
            let location = crate::web::links::auth_app_redirect("select-organization", &params);
            redirect(
                &location,
                &[
                    session_cookie(&session, secure),
                    state_cookie("", 0, secure),
                ],
            )
        }
        Err(error) => {
            tracing::debug!(code = ?error.code, provider = provider.display_name(), "social sign-in refused");
            login_failure(return_to, LoginError::from(&error), secure)
        }
    }
}

async fn api_callback(
    provider: Provider,
    query: &CallbackQuery,
    audit_request: TrustedAuditRequest,
    locale: Option<tools::Locale>,
    secure: bool,
) -> Result<Response, ErrorResponse> {
    let code = nonempty(query.code.as_deref())
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SocialAuthorizationCodeMissing))?;
    match sign_in(provider, code, audit_request, locale).await? {
        FederatedLogin::MfaRequired(challenge) => Ok(challenge.into_response()),
        FederatedLogin::SignedIn(session) => session_response(session, secure),
    }
}

pub(crate) enum FederatedLogin {
    MfaRequired(LoginMfaRequiredResponse),
    SignedIn(IssuedSession),
}

async fn sign_in(
    provider: Provider,
    code: &str,
    audit_request: TrustedAuditRequest,
    locale: Option<tools::Locale>,
) -> Result<FederatedLogin, ErrorResponse> {
    let user = provider.sign_in(code, audit_request, locale).await?;
    start_federated_login(user).await
}

/// Sign a provider identity in. The generation is read as soon as the account
/// is known, before any session state is written, so a full revocation cannot
/// leave a session created by a callback that started before it.
pub(crate) async fn start_federated_login(
    user: db::ent::User,
) -> Result<FederatedLogin, ErrorResponse> {
    let generation = crate::iam::auth::login_generation::LoginGeneration::read(&user.id).await?;
    let auth_time = jiff::Timestamp::now().as_second() as usize;
    if let Some(challenge) =
        maybe_start_login_mfa(&user, auth_time, LoginFirstFactor::Federated, &generation).await?
    {
        return Ok(FederatedLogin::MfaRequired(challenge));
    }
    start_user_session(
        user,
        auth_time,
        None,
        vec![oidc::authentication::AMR_FEDERATED.to_string()],
        &generation,
    )
    .await
    .map(FederatedLogin::SignedIn)
}

/// Why a browser sign-in failed, as the auth app's login page reads it from
/// `?error=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoginError {
    Cancelled,
    EmailUnverified,
    EmailInvalid,
    AccountNotProvisioned,
    DomainNotAllowed,
    TooManyAttempts,
    ServerError,
    Failed,
}

impl LoginError {
    const fn code(self) -> &'static str {
        match self {
            Self::Cancelled => "social_cancelled",
            Self::EmailUnverified => "social_email_unverified",
            Self::EmailInvalid => "social_email_invalid",
            Self::AccountNotProvisioned => "social_account_not_provisioned",
            Self::DomainNotAllowed => "social_domain_not_allowed",
            Self::TooManyAttempts => "too_many_attempts",
            Self::ServerError => "server_error",
            Self::Failed => "social_failed",
        }
    }
}

impl From<&ErrorResponse> for LoginError {
    fn from(error: &ErrorResponse) -> Self {
        match error.code {
            ErrorCode::SocialEmailUnverified => Self::EmailUnverified,
            ErrorCode::SocialEmailInvalid => Self::EmailInvalid,
            ErrorCode::SocialAccountNotProvisioned => Self::AccountNotProvisioned,
            ErrorCode::SignupDomainNotAllowed => Self::DomainNotAllowed,
            ErrorCode::SocialTokenExchangeFailed | ErrorCode::SocialUserInfoFailed => Self::Failed,
            _ if error.status == StatusCode::TOO_MANY_REQUESTS => Self::TooManyAttempts,
            _ if error.status.is_server_error() => Self::ServerError,
            _ => Self::Failed,
        }
    }
}

/// Back to the auth app's login page, which shows `error` and keeps
/// `return_to` for another attempt.
fn login_failure(return_to: Option<&str>, error: LoginError, secure: bool) -> Response {
    let mut params = vec![("error", error.code())];
    params.extend(return_to.map(|return_to| ("return_to", return_to)));
    let location = crate::web::links::auth_app_redirect("login", &params);
    redirect(&location, &[state_cookie("", 0, secure)])
}

fn redirect(location: &str, cookies: &[String]) -> Response {
    let Ok(location) = HeaderValue::from_str(location) else {
        return ErrorResponse::internal("invalid redirect location").into_response();
    };
    let mut response = StatusCode::FOUND.into_response();
    let headers = response.headers_mut();
    headers.insert(LOCATION, location);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(cookie) {
            headers.append(SET_COOKIE, value);
        }
    }
    response
}

/// `SameSite=Lax`, so it comes back with the provider's top-level redirect
/// to the callback. An empty value with `max_age` 0 clears it.
fn state_cookie(value: &str, max_age_secs: u64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{STATE_COOKIE}={value}; Path=/oauth; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}{secure}"
    )
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// `return_to` is where the browser ends up after signing in, so it must stay
/// on this deployment: a path on this server, or an absolute URL on an origin
/// the deployment already trusts with browsers (the issuer, the public
/// endpoints, the auth app, `TRUSTED_ORIGINS`, `CORS_ORIGINS`) or on the one
/// this request reached.
fn safe_return_to(value: &str, own_origin: Option<String>) -> Option<String> {
    let mut bases = vec![
        jwt::issuer_from_env(),
        crate::conf::public_base_url(),
        std::env::var("AUTH_PUBLIC_BASE_URL").unwrap_or_default(),
    ];
    bases.extend(crate::web::origin::configured_origin_urls());
    bases.extend(crate::web::cors::configured_origin_urls());
    bases.extend(own_origin);
    return_to_within(value, &bases)
}

fn return_to_within(value: &str, bases: &[String]) -> Option<String> {
    if !value.is_ascii() || value.chars().any(|c| c.is_ascii_control()) {
        return None;
    }
    if value.starts_with('/') {
        let other_host = value.starts_with("//") || value.starts_with("/\\");
        return (!other_host).then(|| value.to_string());
    }
    let url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    bases
        .iter()
        .filter_map(|base| url::Url::parse(base).ok())
        .any(|base| base.origin().ascii_serialization() == origin)
        .then(|| url.to_string())
}

/// Each route answers `404 feature.disabled` while its provider has no
/// credentials (`/oauth/state` while none has).
pub fn router() -> axum::Router {
    use crate::api::middleware::features::require_feature;
    use crate::conf::features::Feature;
    use axum::middleware::{from_fn, from_fn_with_state};
    use axum::routing::{get, post};

    let state = axum::Router::new()
        .route("/oauth/state", post(post_state))
        .layer(from_fn(crate::web::origin::trusted_origin_middleware))
        .layer(from_fn_with_state(Feature::Social, require_feature));
    let github = axum::Router::new()
        .route("/oauth/github", get(github::get_github))
        .route("/oauth/github/start", get(github::get_github_start))
        .layer(from_fn_with_state(Feature::SocialGithub, require_feature));
    let google = axum::Router::new()
        .route("/oauth/google", get(google::get_google))
        .route("/oauth/google/start", get(google::get_google_start))
        .layer(from_fn_with_state(Feature::SocialGoogle, require_feature));

    axum::Router::new().merge(state).merge(github).merge(google)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[cfg_attr(feature = "redis", ignore = "requires the disposable Redis fixture")]
    async fn concurrent_callbacks_consume_social_state_once() {
        #[cfg(feature = "redis")]
        crate::data::store::init().await.unwrap();

        let state = create_oauth_state(&OAuthState {
            browser: Some(BrowserSignIn {
                provider: Provider::Google.slug().into(),
                return_to: None,
            }),
        })
        .await
        .unwrap();
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let callback_task = || {
            let barrier = barrier.clone();
            let request = Request::builder()
                .uri(format!("/oauth/google?state={state}&error=access_denied"))
                .header(http::header::COOKIE, format!("{STATE_COOKIE}={state}"))
                .body(axum::body::Body::empty())
                .unwrap();
            tokio::spawn(async move {
                barrier.wait().await;
                let response = callback(request, Provider::Google).await;
                assert_eq!(response.status(), StatusCode::FOUND);
                response.headers()[LOCATION].to_str().unwrap().to_string()
            })
        };
        let (first, second) = tokio::join!(callback_task(), callback_task());
        let redirects = [first.unwrap(), second.unwrap()];
        // Only the callback that consumed the record can reach the provider
        // cancellation branch. This requires no live social provider.
        for code in ["social_cancelled", "social_failed"] {
            assert_eq!(
                redirects.iter().filter(|url| url.contains(code)).count(),
                1,
                "{redirects:?}"
            );
        }
    }

    fn bases() -> Vec<String> {
        vec![
            "https://id.example.com".to_string(),
            "https://login.example.com/auth".to_string(),
        ]
    }

    #[test]
    fn return_to_stays_on_this_deployment() {
        for allowed in [
            "/auth/consent?interaction=1",
            "https://id.example.com/oauth/authorize?interaction=01J",
            "https://login.example.com/somewhere",
        ] {
            assert!(return_to_within(allowed, &bases()).is_some(), "{allowed}");
        }
        for refused in [
            "//evil.example.com/x",
            "/\\evil.example.com",
            "https://evil.example.com/oauth/authorize",
            "https://id.example.com.evil.example/",
            "http://id.example.com/plain-http",
            "javascript:alert(1)",
            "relative/path",
            "/caf\u{e9}",
            "/line\nbreak",
        ] {
            assert_eq!(return_to_within(refused, &bases()), None, "{refused}");
        }
    }

    /// A `blob:` URL takes the origin of the URL it wraps, and resolving a
    /// deeply nested one overflowed the stack in url 2.5.8
    /// (RUSTSEC-2026-0592). The scheme check refuses both before any origin
    /// is computed, even when the wrapped URL is on an allowed origin.
    #[test]
    fn blob_return_to_is_refused_before_its_origin_is_computed() {
        let wrapped = "blob:https://id.example.com/x";
        let origin = url::Url::parse(wrapped).unwrap().origin();
        assert_eq!(origin.ascii_serialization(), "https://id.example.com");
        assert_eq!(return_to_within(wrapped, &bases()), None);

        let nested = format!("{}https://id.example.com/x", "blob:".repeat(10_000));
        assert_eq!(url::Url::parse(&nested).unwrap().scheme(), "blob");
        assert_eq!(return_to_within(&nested, &bases()), None);
    }

    /// URL Standard, path percent-encode set: `^` is encoded in the path but
    /// not in the query.
    #[test]
    fn return_to_is_serialized_per_the_url_standard() {
        assert_eq!(
            return_to_within("https://id.example.com/a^b?c^d", &bases()).as_deref(),
            Some("https://id.example.com/a%5Eb?c^d")
        );
    }

    #[test]
    fn refusals_map_to_login_page_errors() {
        let cases = [
            (ErrorCode::SocialEmailUnverified, "social_email_unverified"),
            (ErrorCode::SocialEmailInvalid, "social_email_invalid"),
            (
                ErrorCode::SocialAccountNotProvisioned,
                "social_account_not_provisioned",
            ),
            (
                ErrorCode::SignupDomainNotAllowed,
                "social_domain_not_allowed",
            ),
            (ErrorCode::SocialTokenExchangeFailed, "social_failed"),
        ];
        for (code, expected) in cases {
            assert_eq!(LoginError::from(&ErrorResponse::new(code)).code(), expected);
        }
    }

    #[test]
    fn an_address_stargate_cannot_store_is_refused_in_the_social_family() {
        let too_long = format!("{}@example.com", "a".repeat(250));
        for provider in ["GitHub", "Google"] {
            for address in ["not-an-email", "", "ada@", too_long.as_str()] {
                let error = ensure_provider_email(provider, address).expect_err(address);
                assert_eq!(
                    error.code,
                    ErrorCode::SocialEmailInvalid,
                    "{provider} {address}"
                );
                assert_eq!(error.status, StatusCode::FORBIDDEN, "{provider} {address}");
                assert_eq!(error.params["provider"], provider, "{provider} {address}");
            }
            assert!(
                ensure_provider_email(provider, " Ada@Example.com ").is_ok(),
                "{provider}"
            );
        }
    }

    #[test]
    fn the_state_cookie_rides_top_level_redirects_only_under_oauth() {
        let cookie = state_cookie("01J", 300, false);
        assert!(
            cookie
                .starts_with("social_state=01J; Path=/oauth; HttpOnly; SameSite=Lax; Max-Age=300")
        );
        assert!(state_cookie("", 0, false).contains("Max-Age=0"));
        assert!(!cookie.contains("Secure"));
        assert!(state_cookie("01J", 300, true).ends_with("; Secure"));
    }
}
