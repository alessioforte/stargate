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
    description = "GitHub's callback. A sign-in started at `/oauth/github/start` redirects to the auth app (the organization picker, or the login page with `error`). A `state` from `POST /oauth/state` gets the tokens as JSON. The GitHub authorization must include the `user:email` scope: the account is matched or created by its primary verified email.",
    params(
        ("code" = Option<String>, Query, description = "Authorization code"),
        ("state" = Option<String>, Query, description = "OAuth state token"),
        ("error" = Option<String>, Query, description = "Set by GitHub when the user did not authorize"),
    ),
    responses(
        (status = 200, description = "OK (`POST /oauth/state` sign-ins)", body = crate::api::account::AuthResponse),
        (status = 302, description = "Browser sign-ins: to the auth app"),
        (status = 400, description = "Missing code or invalid state", body = ErrorResponse),
        (status = 403, description = "The GitHub account has no verified primary email, or no Stargate account uses it and `SIGNUP_MODE` does not create one (`social.account_not_provisioned`, `signup.domain_not_allowed`)", body = ErrorResponse),
        (status = 404, description = "GitHub sign-in is not configured on this server (`feature.disabled`)", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
        (status = 502, description = "Bad Gateway", body = ErrorResponse),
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
    // Accounts are matched and created by email, so only an address GitHub
    // has verified as the account's own will do.
    let Some(email) = github_user.verified_email.clone() else {
        return Err(
            ErrorResponse::new(ErrorCode::SocialEmailUnverified).with_param("provider", "GitHub")
        );
    };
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
            create_github_user(&github_user, &email, audit_context.clone(), locale).await?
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
    use super::create_github_user;
    use crate::data::db::with_test_database;
    use db::ent::{TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest};
    use idp::github::GitHubUser;

    #[tokio::test]
    async fn provider_names_lose_control_characters_instead_of_refusing_the_sign_in() {
        with_test_database(async {
            let github_user = GitHubUser {
                id: 42,
                login: "octocat".to_string(),
                name: Some("Ada\r\nLovelace".to_string()),
                avatar_url: None,
                verified_email: Some("octocat@example.com".to_string()),
            };
            let audit = TrustedAuditContext::application(
                TrustedAuditActor::external_identity("github:42".to_string()),
                TrustedAuditRequest::from_http(
                    ulid::Ulid::generate().to_string(),
                    None,
                    None,
                    None,
                ),
            );

            let user = create_github_user(
                &github_user,
                "octocat@example.com",
                audit,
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
}
