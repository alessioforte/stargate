use super::Provider;
use crate::err::{ErrorCode, ErrorResponse};
use crate::web::request::RequestExt;
use axum::extract::Request;
use axum::response::Response;
use db::ent::{
    CredentialType, Profile, TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest,
};
use idp::github::{GitHubUser, get_github_oauth_token, get_github_user};

#[utoipa::path(
    get,
    path = "/oauth/github/start",
    tags = ["OAuth"],
    description = "Start signing in with GitHub in the browser: redirects to GitHub, which returns to `/oauth/github`. After signing in the browser goes to the auth app's organization picker, then to `return_to`.",
    params(
        ("return_to" = Option<String>, Query, description = "Where to go once signed in: a path on this server, or a URL on the issuer's or the auth app's origin"),
    ),
    responses(
        (status = 302, description = "Redirect to GitHub"),
        (status = 400, description = "`return_to` is not allowed", body = ErrorResponse),
        (status = 404, description = "GitHub sign-in is not configured on this server (`feature.disabled`)", body = ErrorResponse),
    )
)]
pub async fn get_github_start(req: Request) -> Result<Response, ErrorResponse> {
    let own_origin = super::request_origin(&req);
    super::start(
        Provider::GitHub,
        req.uri().clone(),
        own_origin,
        req.is_https(),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/oauth/github",
    tags = ["OAuth"],
    description = "GitHub's callback. A sign-in started at `/oauth/github/start` redirects to the auth app for required email verification, organization selection or a login error. With a `state` from `POST /oauth/state`, the callback returns JSON. If MFA is required, submit the code to `PUT /account/login/mfa/challenges/{challenge_id}` to get tokens. The GitHub authorization must include the `user:email` scope: the account is matched or created by its primary verified email.",
    params(
        ("code" = Option<String>, Query, description = "Authorization code"),
        ("state" = Option<String>, Query, description = "OAuth state token"),
        ("error" = Option<String>, Query, description = "Set by GitHub when the user did not authorize"),
    ),
    responses(
        (status = 200, description = "OK (`POST /oauth/state` sign-ins)", body = crate::api::account::AuthResponse),
        (status = 202, description = "Login MFA required", body = crate::api::account::otp::LoginMfaRequiredResponse),
        (status = 302, description = "Browser sign-ins: to the auth app"),
        (status = 400, description = "Missing code or invalid state", body = ErrorResponse),
        (status = 403, description = "The GitHub account has no verified primary email or an email Stargate cannot use (`social.email_unverified`, `social.email_invalid`), or no Stargate account uses it and `SIGNUP_MODE` does not create one (`social.account_not_provisioned`, `signup.domain_not_allowed`)", body = ErrorResponse),
        (status = 404, description = "GitHub sign-in is not configured on this server (`feature.disabled`)", body = ErrorResponse),
        (status = 429, description = "Too many verification-code requests", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
        (status = 502, description = "Bad Gateway", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
    )
)]
pub async fn get_github(req: Request) -> Response {
    super::callback(req, Provider::GitHub).await
}

/// The account behind a GitHub authorization `code`: the one using the
/// GitHub account's primary verified email, created on a first sign-in when
/// `SIGNUP_MODE` allows.
pub(super) async fn sign_in(
    code: &str,
    audit_request: TrustedAuditRequest,
    locale: Option<tools::Locale>,
) -> Result<db::ent::User, ErrorResponse> {
    let locale = locale.unwrap_or_else(smtp::default_locale);
    let token = get_github_oauth_token(code).await.map_err(|e| {
        tracing::error!("GitHub OAuth token error: {}", e);
        ErrorResponse::new(ErrorCode::SocialTokenExchangeFailed).with_param("provider", "GitHub")
    })?;

    let github_user = get_github_user(&token.access_token).await.map_err(|e| {
        tracing::error!("GitHub user info error: {}", e);
        ErrorResponse::new(ErrorCode::SocialUserInfoFailed).with_param("provider", "GitHub")
    })?;
    account_for(&github_user, audit_request, locale).await
}

/// The account behind a verified GitHub identity: the one using the GitHub
/// account's primary verified email, created on a first sign-in when
/// `SIGNUP_MODE` allows.
async fn account_for(
    github_user: &GitHubUser,
    audit_request: TrustedAuditRequest,
    locale: tools::Locale,
) -> Result<db::ent::User, ErrorResponse> {
    // Accounts are matched and created by email, so only an address GitHub
    // has verified as the account's own, and that Stargate can store, will do.
    let Some(email) = github_user.verified_email.clone() else {
        return Err(
            ErrorResponse::new(ErrorCode::SocialEmailUnverified).with_param("provider", "GitHub")
        );
    };
    super::ensure_provider_email("GitHub", &email)?;
    let audit_context = TrustedAuditContext::application(
        TrustedAuditActor::external_identity(format!("github:{}", github_user.id)),
        audit_request,
    );

    let user = match crate::data::db::get_user_by_email(&email)
        .await
        .map_err(|e| {
            tracing::error!("Database error during GitHub OAuth: {}", e);
            ErrorResponse::new(ErrorCode::SystemInternal)
        })? {
        Some(user) => user,
        None => {
            super::ensure_provisioning("GitHub", &email)?;
            create_github_user(github_user, &email, audit_context.clone(), locale).await?
        }
    };

    if user.picture.is_none()
        && let Some(avatar_url) = github_user.avatar_url.clone()
    {
        let updated = user.picture(Some(avatar_url));
        return crate::iam::user::profile::update_user(updated, audit_context)
            .await
            .map_err(|e| {
                tracing::error!("Failed to update GitHub OAuth user picture: {}", e);
                ErrorResponse::new(ErrorCode::SystemInternal)
            });
    }
    Ok(user)
}

/// Times the account creation is retried when another sign-up takes the
/// chosen nickname between the check and the insert.
const CREATE_ATTEMPTS: usize = 3;

/// The account for a first GitHub sign-in. Its nickname is the GitHub
/// username, suffixed when another account already has it.
async fn create_github_user(
    github_user: &GitHubUser,
    email: &str,
    audit_context: TrustedAuditContext,
    locale: tools::Locale,
) -> Result<db::ent::User, ErrorResponse> {
    let credential = format!("github:{}", github_user.id);
    let mut attempt = 1;
    loop {
        let nickname =
            crate::iam::user::nicknames::available_nickname(&github_user.login, email).await?;
        let profile = Profile::new(email.to_string(), nickname.clone())
            .given_name(
                github_user
                    .name
                    .as_deref()
                    .and_then(db::ent::clean_display_name),
            )
            .picture(github_user.avatar_url.clone())
            .attrs(crate::iam::user::profile::with_locale(
                serde_json::Value::Object(serde_json::Map::new()),
                locale,
            ));
        let error = match crate::data::db::create_user(
            profile,
            CredentialType::Oauth,
            &credential,
            None,
            audit_context.clone(),
        )
        .await
        {
            Ok(user) => return Ok(user),
            Err(error) => error,
        };

        // A concurrent sign-in of the same GitHub user created the account.
        if let Some(user) = crate::data::db::get_user_by_email(email)
            .await
            .map_err(ErrorResponse::internal)?
        {
            return Ok(user);
        }
        if attempt < CREATE_ATTEMPTS
            && crate::iam::user::nicknames::nickname_taken(&nickname).await?
        {
            tracing::debug!(%nickname, "nickname taken during GitHub sign-up, retrying");
            attempt += 1;
            continue;
        }
        tracing::error!("Failed to create GitHub OAuth user: {}", error);
        return Err(ErrorResponse::new(ErrorCode::SystemInternal));
    }
}

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod tests {
    use super::{account_for, create_github_user};
    use crate::data::db::with_test_database;
    use crate::err::ErrorCode;
    use db::ent::{TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest};
    use http::StatusCode;
    use idp::github::GitHubUser;

    /// The characters that reorder or hide rendered text: the bidirectional
    /// embeddings and overrides, the bidirectional isolates, the zero-width
    /// space, the word joiner, and the byte-order mark.
    const INVISIBLE_ORDER_CHARS: [char; 12] = [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200B}', '\u{2060}', '\u{FEFF}',
    ];

    fn audit_request() -> TrustedAuditRequest {
        TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None)
    }

    fn audit_context(id: i64) -> TrustedAuditContext {
        TrustedAuditContext::application(
            TrustedAuditActor::external_identity(format!("github:{id}")),
            audit_request(),
        )
    }

    fn provider_user(id: i64, name: &str, email: &str) -> GitHubUser {
        GitHubUser {
            id,
            login: format!("octocat{id}"),
            name: Some(name.to_string()),
            avatar_url: None,
            verified_email: Some(email.to_string()),
        }
    }

    #[tokio::test]
    async fn provider_names_lose_control_characters_instead_of_refusing_the_sign_in() {
        with_test_database(async {
            let github_user = provider_user(42, "Ada\r\nLovelace", "octocat@example.com");

            let user = create_github_user(
                &github_user,
                "octocat@example.com",
                audit_context(42),
                tools::Locale::En,
            )
            .await
            .expect("GitHub sign-in");

            assert_eq!(user.given_name.as_deref(), Some("AdaLovelace"));
            let stored = crate::data::db::get_user_by_id(&user.id)
                .await
                .unwrap()
                .expect("stored user");
            assert_eq!(stored.given_name.as_deref(), Some("AdaLovelace"));
        })
        .await;
    }

    #[tokio::test]
    async fn provider_names_lose_the_invisible_characters_that_reorder_text() {
        with_test_database(async {
            for (index, ch) in INVISIBLE_ORDER_CHARS.into_iter().enumerate() {
                let email = format!("octocat{index}@example.com");
                let github_user = provider_user(index as i64, &format!("Ada{ch}Lovelace"), &email);

                let user = create_github_user(
                    &github_user,
                    &email,
                    audit_context(index as i64),
                    tools::Locale::En,
                )
                .await
                .unwrap_or_else(|error| panic!("{ch:?}: {error:?}"));

                assert_eq!(user.given_name.as_deref(), Some("AdaLovelace"), "{ch:?}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn provider_names_keep_joiners_and_direction_marks() {
        with_test_database(async {
            let name = "Ada\u{200C}\u{200D}\u{200E}\u{200F}\u{061C}Lovelace";
            let github_user = provider_user(42, name, "octocat@example.com");

            let user = create_github_user(
                &github_user,
                "octocat@example.com",
                audit_context(42),
                tools::Locale::En,
            )
            .await
            .expect("GitHub sign-in");

            assert_eq!(user.given_name.as_deref(), Some(name));
        })
        .await;
    }

    #[tokio::test]
    async fn an_address_stargate_cannot_store_is_refused_before_any_account_read() {
        with_test_database(async {
            let too_long = format!("{}@example.com", "a".repeat(250));
            for address in ["not-an-email", too_long.as_str()] {
                let github_user = provider_user(42, "Ada", address);

                let error = account_for(&github_user, audit_request(), tools::Locale::En)
                    .await
                    .expect_err(address);

                assert_eq!(error.code, ErrorCode::SocialEmailInvalid, "{address}");
                assert_eq!(error.status, StatusCode::FORBIDDEN, "{address}");
                assert_eq!(error.params["provider"], "GitHub", "{address}");
            }
            assert!(
                crate::data::db::page_users(
                    &db::ent::SearchPage {
                        limit: 10,
                        ..Default::default()
                    },
                    &db::ent::UserFilter::default(),
                )
                .await
                .unwrap()
                .is_empty()
            );
        })
        .await;
    }
}
