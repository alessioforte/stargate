use crate::err::ErrorResponse;
use crate::iam::email_throttle::{EmailFlow, check_and_record_email_request};
use crate::iam::oidc::continuation::LoginContinuation;
use crate::iam::pwd;
use crate::iam::user::profile::{format_name, locale as user_locale};
use crate::web::links::change_password_url;
use crate::web::messages::{MessageCode, MessageResponse};
use axum::Json;
use db::ent::User;
use serde::{Deserialize, Serialize};
use smtp::{Smtp, Template};
use utoipa::ToSchema;

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgotPasswordRequestBody {
    pub email: String,
    /// The parked authorization request the reset started from, when it began
    /// in an app: the changed password continues there.
    #[serde(default)]
    pub interaction_id: Option<String>,
}

#[utoipa::path(
    post,
    path = "/account/credentials",
    tags = ["Account"],
    summary = "Initiate Password Reset",
    description = "Request a password-reset link for an email address. The response is the same whether or not an account uses the address: the pending request and its email are prepared after it, so a store failure on those keys changes nothing. A new request issues a new link and ends the previous one. When the reset starts from an app (`interactionId`), the completed reset returns there.",
    request_body = ForgotPasswordRequestBody,
    responses(
        (status = 200, description = "OK", body = MessageResponse),
        (status = 429, description = "Too many emails requested for this address", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
    )
)]
pub async fn post_credentials(
    Json(body): Json<ForgotPasswordRequestBody>,
) -> Result<Json<MessageResponse>, ErrorResponse> {
    check_and_record_email_request(EmailFlow::PasswordReset, &body.email).await?;

    // Resolved before the account lookup, so an address without an account
    // takes the same path whether or not the flow started in an app.
    let continuation =
        crate::iam::oidc::continuation::from_interaction(body.interaction_id.as_deref()).await?;

    // Email only: a nickname or phone number would select a recipient outside
    // the per-recipient throttle's bucket.
    let user = crate::data::db::get_user_by_email(&body.email)
        .await
        .map_err(ErrorResponse::internal)?;

    if let Some(user) = user {
        spawn_reset_request(user, continuation);
    }

    // Same response and no store or delivery wait either way, so neither the
    // body nor the response time reveals whether the address has an account.
    Ok(Json(MessageResponse::new(
        MessageCode::PasswordResetRequested,
    )))
}

/// Issue the pending request and send its link after the response: the store
/// keys belong to the account alone, so their failure must not reach the
/// caller. A failure is logged and the address can ask again.
fn spawn_reset_request(user: User, continuation: Option<LoginContinuation>) {
    std::mem::drop(tokio::spawn(async move {
        // A new link replaces any pending one, because the plain token is
        // never kept; the per-recipient throttle bounds the repeats.
        let token = match pwd::reset::issue_change_password_request(&user.email, continuation).await
        {
            Ok(token) => token,
            Err(error) => {
                tracing::error!(
                    %error,
                    flow = EmailFlow::PasswordReset.name(),
                    "failed to issue the password-reset request"
                );
                return;
            }
        };
        let locale = user_locale(&user).unwrap_or_else(smtp::default_locale);
        std::mem::drop(tokio::task::spawn_blocking(move || {
            if let Err(error) = send_reset_email(&user, token, locale) {
                tracing::error!(%error, user_id = %user.id, "failed to send password-reset email");
            }
        }));
    }));
}

fn send_reset_email(user: &User, token: String, locale: tools::Locale) -> anyhow::Result<()> {
    let given_name = user.given_name.clone().unwrap_or_default();
    let family_name = user.family_name.clone().unwrap_or_default();
    Smtp::new()
        .template(Template::ChangePasswordRequest)
        .locale(locale)
        .to(user.email.clone())
        .name(Some(format_name(&given_name, &family_name)))
        .link(change_password_url(&token))
        .build()
        .and_then(|smtp| smtp.send())?;
    Ok(())
}

#[cfg(all(test, feature = "memory", feature = "sqlite"))]
mod tests {
    use super::{ForgotPasswordRequestBody, post_credentials};
    use crate::data::db::with_test_database;
    use axum::Json;
    use db::ent::{
        CredentialType, Profile, TrustedAuditActor, TrustedAuditContext, TrustedAuditRequest,
    };
    use store::Store;

    async fn user(email: &str, nickname: &str) {
        let context = TrustedAuditContext::application(
            TrustedAuditActor::anonymous(),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        );
        crate::data::db::create_user(
            Profile::new(email.to_string(), nickname.to_string()),
            CredentialType::Password,
            "TEST_PASSWORD_HASH",
            None,
            context,
        )
        .await
        .expect("create user");
    }

    async fn request(email: &str, interaction_id: Option<&str>) -> serde_json::Value {
        let response = post_credentials(Json(ForgotPasswordRequestBody {
            email: email.to_string(),
            interaction_id: interaction_id.map(str::to_string),
        }))
        .await
        .expect("password reset requested");
        serde_json::to_value(response.0).expect("response json")
    }

    /// The pending request is issued after the response; wait for the
    /// background task instead of reading the store immediately.
    async fn wait_for_pending_request(
        email: &str,
        done: impl Fn(&crate::iam::pwd::reset::ChangePasswordRequest) -> bool,
    ) -> crate::iam::pwd::reset::ChangePasswordRequest {
        for _ in 0..200 {
            let pending = crate::iam::pwd::reset::get_change_password_request(email)
                .await
                .expect("read pending request");
            if let Some(request) = pending.filter(&done) {
                return request;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the pending reset request was never issued");
    }

    fn admin_context() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            db::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
            db::ent::TrustedAuditRequest::from_http(
                ulid::Ulid::generate().to_string(),
                None,
                None,
                None,
            ),
        )
    }

    async fn app_client(client_id: &str, initiate_login_uri: &str) {
        let mut client = db::ent::OAuthClient::new(
            client_id.to_string(),
            None,
            "Orders".to_string(),
            None,
            "none".to_string(),
            vec!["authorization_code".to_string()],
            vec!["code".to_string()],
            vec!["https://orders.example/callback".to_string()],
            vec!["openid".to_string()],
            Vec::new(),
            serde_json::json!({}),
        );
        client.initiate_login_uri = Some(initiate_login_uri.to_string());
        crate::data::db::create_oauth_client(client, admin_context())
            .await
            .expect("create client");
    }

    async fn interaction(client_id: &str) -> String {
        let query = crate::iam::oidc::request::AuthorizationRequest {
            client_id: Some(client_id.to_string()),
            ..Default::default()
        };
        crate::iam::oidc::interactions::park(query)
            .await
            .expect("parked request")
    }

    #[tokio::test]
    async fn the_reset_request_response_is_the_same_for_known_and_unknown_addresses() {
        with_test_database(async {
            user("known@example.com", "known").await;

            let known = request("known@example.com", None).await;
            let unknown = request("unknown@example.com", None).await;
            let with_interaction = request("known@example.com", Some("expired")).await;

            assert_eq!(known, unknown);
            assert_eq!(known, with_interaction);
            assert_eq!(known["code"], "password.reset_requested");
        })
        .await;
    }

    #[tokio::test]
    async fn a_new_link_replaces_the_pending_request_and_its_token() {
        with_test_database(async {
            let email = "known@example.com";
            user(email, "known").await;
            app_client("orders", "https://orders.example/login").await;
            request(email, None).await;

            let store = crate::data::store::use_store();
            let lookup = store::keys::account::password_reset_lookup(email);
            wait_for_pending_request(email, |_| true).await;
            let first_hash = store
                .get::<String>(lookup.as_str())
                .await
                .unwrap()
                .expect("the issued token hash");
            let first_deadline = store
                .expiry(&store::keys::account::password_reset(&first_hash))
                .expect("pending request");

            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            // The link is requested again, this time from an app.
            let interaction = interaction("orders").await;
            request(email, Some(&interaction)).await;

            // The new link replaces the previous token and renews the request.
            let renewal = crate::iam::oidc::continuation::LoginContinuation::new("orders", None);
            let request = wait_for_pending_request(email, |pending| {
                pending.continuation.as_ref() == Some(&renewal)
            })
            .await;
            let second_hash = store
                .get::<String>(lookup.as_str())
                .await
                .unwrap()
                .expect("the new token hash");
            assert_ne!(second_hash, first_hash);
            assert!(
                !store
                    .exists(&store::keys::account::password_reset(&first_hash))
                    .await
                    .unwrap(),
                "the previous request is removed"
            );
            let renewed_deadline = store
                .expiry(&store::keys::account::password_reset(&second_hash))
                .expect("pending request");
            assert!(
                renewed_deadline > first_deadline + 1000,
                "{first_deadline} and {renewed_deadline}"
            );
            assert_eq!(request.email, email);
            assert_eq!(request.continuation, Some(renewal));
        })
        .await;
    }
}
