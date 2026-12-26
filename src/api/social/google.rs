use super::Provider;
use crate::err::{ErrorCode, ErrorResponse};
use crate::web::request::RequestExt;
use axum::extract::Request;
use axum::response::Response;
use db::ent::{
    CredentialType, Profile, TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest,
};
use idp::google::{GoogleUser, get_google_oauth_token, get_google_user};

#[utoipa::path(
    get,
    path = "/oauth/google/start",
    tags = ["OAuth"],
    description = "Start signing in with Google in the browser: redirects to Google, which returns to `GOOGLE_OAUTH_REDIRECT_URI` (`/oauth/google`). After signing in the browser goes to the auth app's organization picker, then to `return_to`.",
    params(
        ("return_to" = Option<String>, Query, description = "Where to go once signed in: a path on this server, or a URL on the issuer's or the auth app's origin"),
    ),
    responses(
        (status = 302, description = "Redirect to Google"),
        (status = 400, description = "`return_to` is not allowed", body = ErrorResponse),
        (status = 404, description = "Google sign-in is not configured on this server (`feature.disabled`)", body = ErrorResponse),
    )
)]
pub async fn get_google_start(req: Request) -> Result<Response, ErrorResponse> {
    let own_origin = super::request_origin(&req);
    super::start(
        Provider::Google,
        req.uri().clone(),
        own_origin,
        req.is_https(),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/oauth/google",
    tags = ["OAuth"],
    description = "Google's callback. A sign-in started at `/oauth/google/start` redirects to the auth app for required email verification, organization selection or a login error. With a `state` from `POST /oauth/state`, the callback returns JSON. If MFA is required, submit the code to `PUT /account/login/mfa/challenges/{challenge_id}` to get tokens. The Google authorization must include the `email` scope: the account is matched or created by its verified email.",
    params(
        ("code" = Option<String>, Query, description = "Authorization code"),
        ("state" = Option<String>, Query, description = "OAuth state token"),
        ("error" = Option<String>, Query, description = "Set by Google when the user did not consent"),
    ),
    responses(
        (status = 200, description = "OK (`POST /oauth/state` sign-ins)", body = crate::api::account::AuthResponse),
        (status = 202, description = "Login MFA required", body = crate::api::account::otp::LoginMfaRequiredResponse),
        (status = 302, description = "Browser sign-ins: to the auth app"),
        (status = 400, description = "Missing code or invalid state", body = ErrorResponse),
        (status = 403, description = "The Google account's email is not verified or is an address Stargate cannot use (`social.email_unverified`, `social.email_invalid`), or no Stargate account uses it and `SIGNUP_MODE` does not create one (`social.account_not_provisioned`, `signup.domain_not_allowed`)", body = ErrorResponse),
        (status = 404, description = "Google sign-in is not configured on this server (`feature.disabled`)", body = ErrorResponse),
        (status = 429, description = "Too many verification-code requests", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
        (status = 502, description = "Bad Gateway", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
    )
)]
pub async fn get_google(req: Request) -> Response {
    super::callback(req, Provider::Google).await
}

/// The account behind a Google authorization `code`: the one using the
/// Google account's verified email, created on a first sign-in when
/// `SIGNUP_MODE` allows.
pub(super) async fn sign_in(
    code: &str,
    audit_request: TrustedAuditRequest,
    locale: Option<tools::Locale>,
) -> Result<db::ent::User, ErrorResponse> {
    let locale = locale.unwrap_or_else(smtp::default_locale);
    let token = get_google_oauth_token(code).await.map_err(|e| {
        tracing::error!("Google OAuth token error: {}", e);
        ErrorResponse::new(ErrorCode::SocialTokenExchangeFailed).with_param("provider", "Google")
    })?;

    let google_user = get_google_user(&token.access_token).await.map_err(|e| {
        tracing::error!("Google user info error: {}", e);
        ErrorResponse::new(ErrorCode::SocialUserInfoFailed).with_param("provider", "Google")
    })?;
    account_for(&google_user, audit_request, locale).await
}

/// The account behind a verified Google identity: the one using the Google
/// account's verified email, created on a first sign-in when `SIGNUP_MODE`
/// allows.
async fn account_for(
    google_user: &GoogleUser,
    audit_request: TrustedAuditRequest,
    locale: tools::Locale,
) -> Result<db::ent::User, ErrorResponse> {
    // Accounts are matched and created by email, so only an address Google
    // has verified as the account's own, and that Stargate can store, will do.
    let Some(email) = google_user.verified_email.clone() else {
        return Err(
            ErrorResponse::new(ErrorCode::SocialEmailUnverified).with_param("provider", "Google")
        );
    };
    super::ensure_provider_email("Google", &email)?;
    let audit_context = TrustedAuditContext::application(
        TrustedAuditActor::external_identity(format!("google:{}", google_user.id)),
        audit_request,
    );

    let user = match crate::data::db::get_user_by_email(&email)
        .await
        .map_err(|e| {
            tracing::error!("Database error during Google OAuth: {}", e);
            ErrorResponse::new(ErrorCode::SystemInternal)
        })? {
        Some(user) => user,
        None => {
            super::ensure_provisioning("Google", &email)?;
            create_google_user(google_user, &email, audit_context.clone(), locale).await?
        }
    };

    if user.picture.is_none()
        && let Some(picture) = google_user.picture.clone()
    {
        let updated = user.picture(Some(picture));
        return crate::iam::user::profile::update_user(updated, audit_context)
            .await
            .map_err(|e| {
                tracing::error!("Failed to update Google OAuth user picture: {}", e);
                ErrorResponse::new(ErrorCode::SystemInternal)
            });
    }
    Ok(user)
}

/// The account for a first Google sign-in; its nickname is the email.
async fn create_google_user(
    google_user: &GoogleUser,
    email: &str,
    audit_context: TrustedAuditContext,
    locale: tools::Locale,
) -> Result<db::ent::User, ErrorResponse> {
    // Google's full name is the given name when it sends no name parts.
    let (given_name, family_name) = match (&google_user.given_name, &google_user.family_name) {
        (None, None) => (
            google_user
                .name
                .as_deref()
                .and_then(db::ent::clean_display_name),
            None,
        ),
        (given_name, family_name) => (
            given_name.as_deref().and_then(db::ent::clean_display_name),
            family_name.as_deref().and_then(db::ent::clean_display_name),
        ),
    };
    let profile = Profile::new(email.to_string(), email.to_string())
        .given_name(given_name)
        .family_name(family_name)
        .picture(google_user.picture.clone())
        .attrs(crate::iam::user::profile::with_locale(
            serde_json::Value::Object(serde_json::Map::new()),
            locale,
        ));
    let credential = format!("google:{}", google_user.id);
    match crate::data::db::create_user(
        profile,
        CredentialType::Oauth,
        &credential,
        None,
        audit_context,
    )
    .await
    {
        Ok(user) => Ok(user),
        Err(error) => {
            // A concurrent sign-in of the same Google user created the account.
            if let Some(user) = crate::data::db::get_user_by_email(email)
                .await
                .map_err(ErrorResponse::internal)?
            {
                return Ok(user);
            }
            tracing::error!("Failed to create Google OAuth user: {}", error);
            Err(ErrorResponse::new(ErrorCode::SystemInternal))
        }
    }
}

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod tests {
    use super::{account_for, create_google_user};
    use crate::data::db::with_test_database;
    use crate::err::ErrorCode;
    use db::ent::{TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest};
    use http::StatusCode;
    use idp::google::GoogleUser;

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

    fn audit_context(id: &str) -> TrustedAuditContext {
        TrustedAuditContext::application(
            TrustedAuditActor::external_identity(format!("google:{id}")),
            audit_request(),
        )
    }

    fn provider_user(id: &str, given_name: &str, email: &str) -> GoogleUser {
        GoogleUser {
            id: id.to_string(),
            name: Some(given_name.to_string()),
            given_name: Some(given_name.to_string()),
            family_name: None,
            picture: None,
            verified_email: Some(email.to_string()),
        }
    }

    #[tokio::test]
    async fn provider_names_lose_control_characters_and_empty_parts_vanish() {
        with_test_database(async {
            let mut google_user = provider_user("google-42", "Grace\u{2028}", "grace@example.com");
            google_user.family_name = Some("\n".to_string());

            let user = create_google_user(
                &google_user,
                "grace@example.com",
                audit_context("google-42"),
                tools::Locale::En,
            )
            .await
            .expect("Google sign-in");

            assert_eq!(user.given_name.as_deref(), Some("Grace"));
            assert_eq!(user.family_name, None);
            let stored = crate::data::db::get_user_by_id(&user.id)
                .await
                .unwrap()
                .expect("stored user");
            assert_eq!(stored.given_name.as_deref(), Some("Grace"));
            assert_eq!(stored.family_name, None);
        })
        .await;
    }

    #[tokio::test]
    async fn provider_names_lose_the_invisible_characters_that_reorder_text() {
        with_test_database(async {
            for (index, ch) in INVISIBLE_ORDER_CHARS.into_iter().enumerate() {
                let id = format!("google-{index}");
                let email = format!("grace{index}@example.com");
                let google_user = provider_user(&id, &format!("Ada{ch}Lovelace"), &email);

                let user =
                    create_google_user(&google_user, &email, audit_context(&id), tools::Locale::En)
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
            let google_user = provider_user("google-42", name, "grace@example.com");

            let user = create_google_user(
                &google_user,
                "grace@example.com",
                audit_context("google-42"),
                tools::Locale::En,
            )
            .await
            .expect("Google sign-in");

            assert_eq!(user.given_name.as_deref(), Some(name));
        })
        .await;
    }

    #[tokio::test]
    async fn an_address_stargate_cannot_store_is_refused_before_any_account_read() {
        with_test_database(async {
            let too_long = format!("{}@example.com", "a".repeat(250));
            for address in ["not-an-email", too_long.as_str()] {
                let google_user = provider_user("google-42", "Grace", address);

                let error = account_for(&google_user, audit_request(), tools::Locale::En)
                    .await
                    .expect_err(address);

                assert_eq!(error.code, ErrorCode::SocialEmailInvalid, "{address}");
                assert_eq!(error.status, StatusCode::FORBIDDEN, "{address}");
                assert_eq!(error.params["provider"], "Google", "{address}");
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
