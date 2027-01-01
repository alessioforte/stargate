use super::SignupCompleteRequestBody;
use crate::ctx::audit_request_from;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::user::{
    email_verification, nicknames,
    profile::{format_name, with_locale},
};
use crate::iam::{auth::jwt::jwt_config, pwd};
use crate::web::messages::{MessageCode, MessageWithContinuation};
use axum::Json;
use axum::extract::Request;
use db::ent::{
    CredentialType, NewOrganizationMembership, Organization, Profile, TrustedAuditActor,
    TrustedAuditContext, TrustedAuditRequest, User, UserInvitation,
};
use smtp::Smtp;
use tools::Locale;
use tracing::error;

#[utoipa::path(
    put,
    path = "/signup",
    tags = ["Signup"],
    request_body = SignupCompleteRequestBody,
    responses(
        (status = 200, description = "OK, plus the app to continue on when the signup started there", body = MessageWithContinuation),
        (status = 400, description = "Bad Request, or the invitation expired (`signup.invitation_expired`)", body = ErrorResponse),
        (status = 403, description = "The email domain is no longer allowed (`signup.domain_not_allowed`)", body = ErrorResponse),
        (status = 404, description = "Not Found (`signup.request_not_found`, `signup.invitation_not_found`), or disabled by `SIGNUP_MODE` (`feature.disabled`)", body = ErrorResponse),
        (status = 409, description = "Conflict", body = ErrorResponse),
        (status = 503, description = "Service Unavailable", body = ErrorResponse),
        (status = 500, description = "Internal Server Error", body = ErrorResponse),
    )
)]
pub async fn put_signup(req: Request) -> Result<Json<MessageWithContinuation>, ErrorResponse> {
    let audit_request = audit_request_from(req.extensions());

    let body = crate::web::body::json_body::<SignupCompleteRequestBody>(req).await?;
    crate::iam::user::names::ensure_names_valid(Some(&body.given_name), Some(&body.family_name))?;

    let jwt_cfg = jwt_config();
    let claim = jwt_cfg
        .validate_signup_token(&body.token)
        .map_err(|error| {
            ErrorResponse::new(ErrorCode::SignupTokenInvalid).with_message(error.to_string())
        })?;

    let subject_id = claim
        .sub_id
        .clone()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupTokenInvalid))?;

    let response = match claim.sub.as_str() {
        "signup" => complete_self_service(&subject_id, &claim, body, audit_request).await?,
        "signup_invitation" => {
            complete_invitation(&subject_id, &claim, body, audit_request).await?
        }
        _ => return Err(ErrorResponse::new(ErrorCode::SignupTokenInvalid)),
    };

    Ok(Json(response))
}

async fn complete_self_service(
    sid: &str,
    claim: &jwt::Claims,
    body: SignupCompleteRequestBody,
    audit_request: TrustedAuditRequest,
) -> Result<MessageWithContinuation, ErrorResponse> {
    let signup = email_verification::validate_email_verification_token(sid)
        .await?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupRequestNotFound))?;

    ensure_claim_email(claim, &signup.email)?;
    super::ensure_self_service(&signup.email)?;

    if crate::data::db::get_user_by_email(&signup.email)
        .await
        .map_err(ErrorResponse::internal)?
        .is_some()
    {
        return Err(ErrorResponse::new(ErrorCode::SignupUserAlreadyExists));
    }

    let nickname = nickname_for(&body, &signup.email);
    nicknames::ensure_nickname_available(&nickname, &signup.email, None).await?;
    validate_password(None, &body, &nickname, &signup.email)?;

    // The app the flow began in still has to be enabled and keep its endpoint
    // (OpenID Connect Core 1.0 §4).
    let continuation =
        crate::iam::oidc::continuation::complete(signup.continuation.as_ref(), &signup.email)
            .await
            .map_err(ErrorResponse::internal)?;

    let locale = signup.locale;
    let profile = Profile::new(signup.email.clone(), nickname)
        .given_name(optional_nonempty(&body.given_name))
        .family_name(optional_nonempty(&body.family_name))
        .phone_number(body.phone_number.clone())
        .attrs(with_locale(serde_json::json!({}), locale));

    let password = pwd::hash::hash_password(body.password.clone()).await?;
    let audit_context =
        TrustedAuditContext::application(TrustedAuditActor::anonymous(), audit_request);
    let user = crate::data::db::create_user(
        profile,
        CredentialType::Password,
        &password,
        None,
        audit_context,
    )
    .await
    .map_err(user_create_error)?;

    let _ = email_verification::delete_email_verification_request(sid).await;
    send_completed_email(&user, locale).await?;

    Ok(completion_response(continuation))
}

async fn complete_invitation(
    invitation_id: &str,
    claim: &jwt::Claims,
    body: SignupCompleteRequestBody,
    audit_request: TrustedAuditRequest,
) -> Result<MessageWithContinuation, ErrorResponse> {
    // The completion token names the link it was opened from; a resend
    // replaces that link, so the token must still match the stored hash.
    let token_hash = claim
        .sid
        .as_deref()
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupTokenInvalid))?;
    let invitation = crate::data::db::get_user_invitation(invitation_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| ErrorResponse::new(ErrorCode::SignupInvitationNotFound))?;
    if invitation.token_hash != token_hash {
        return Err(ErrorResponse::new(ErrorCode::SignupInvitationNotFound));
    }
    if invitation.expires_at <= db::Timestamp::now() {
        return Err(ErrorResponse::new(ErrorCode::SignupInvitationExpired));
    }

    ensure_claim_email(claim, &invitation.email)?;

    if crate::data::db::get_user_by_email(&invitation.email)
        .await
        .map_err(ErrorResponse::internal)?
        .is_some()
    {
        return Err(ErrorResponse::new(ErrorCode::SignupUserAlreadyExists));
    }

    let nickname = nickname_for(&body, &invitation.email);
    nicknames::ensure_nickname_available(&nickname, &invitation.email, None).await?;
    let membership = invitation_membership(&invitation);
    let organization = completion_organization(membership.as_ref()).await?;
    validate_password(organization.as_ref(), &body, &nickname, &invitation.email)?;

    let continuation = invitation_continuation(&invitation);
    let response =
        crate::iam::oidc::continuation::complete(continuation.as_ref(), &invitation.email)
            .await
            .map_err(ErrorResponse::internal)?;

    let locale = Locale::parse(&invitation.locale).unwrap_or_else(smtp::default_locale);
    let profile = Profile::new(invitation.email.clone(), nickname)
        .given_name(optional_nonempty(&body.given_name))
        .family_name(optional_nonempty(&body.family_name))
        .phone_number(body.phone_number.clone())
        .picture(invitation.picture.clone())
        .attrs(with_locale(invitation.attrs.clone(), locale));

    let password = pwd::hash::hash_password(body.password.clone()).await?;
    let audit_context =
        TrustedAuditContext::application(TrustedAuditActor::anonymous(), audit_request);
    let user = crate::data::db::complete_user_invitation(
        invitation_id,
        token_hash,
        profile,
        &password,
        audit_context,
    )
    .await
    .map_err(invitation_completion_error)?;

    send_completed_email(&user, locale).await?;

    Ok(completion_response(response))
}

fn ensure_claim_email(claim: &jwt::Claims, email: &str) -> Result<(), ErrorResponse> {
    if let Some(ref claim_email) = claim.email
        && claim_email != email
    {
        return Err(ErrorResponse::new(ErrorCode::SignupEmailMismatch));
    }
    Ok(())
}

fn nickname_for(body: &SignupCompleteRequestBody, email: &str) -> String {
    let nickname = body.nickname.trim();
    if nickname.is_empty() {
        email.to_string()
    } else {
        nickname.to_string()
    }
}

async fn completion_organization(
    membership: Option<&NewOrganizationMembership>,
) -> Result<Option<Organization>, ErrorResponse> {
    let Some(membership) = membership else {
        return Ok(None);
    };
    let organization = crate::data::db::get_organization_by_id(&membership.organization_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| {
            ErrorResponse::new(ErrorCode::OrganizationNotFound)
                .with_param("id", membership.organization_id.clone())
        })?;
    Ok(Some(organization))
}

fn validate_password(
    organization: Option<&Organization>,
    body: &SignupCompleteRequestBody,
    nickname: &str,
    email: &str,
) -> Result<(), ErrorResponse> {
    let validation = match organization {
        Some(organization) => pwd::policy::validate_for_organization(
            organization,
            &body.password,
            Some(nickname),
            Some(email),
        ),
        None => pwd::policy::validate_global(&body.password, Some(nickname), Some(email)),
    };
    validation.map_err(|message| {
        ErrorResponse::new(ErrorCode::PasswordPolicyViolation).with_message(message)
    })
}

fn invitation_membership(invitation: &UserInvitation) -> Option<NewOrganizationMembership> {
    match (&invitation.organization_id, &invitation.role) {
        (Some(organization_id), Some(role)) => Some(NewOrganizationMembership {
            organization_id: organization_id.clone(),
            role: role.clone(),
        }),
        _ => None,
    }
}

fn invitation_continuation(
    invitation: &UserInvitation,
) -> Option<crate::iam::oidc::continuation::LoginContinuation> {
    invitation.client_id.clone().map(|client_id| {
        crate::iam::oidc::continuation::LoginContinuation::new(
            client_id,
            invitation.target_link_uri.clone(),
        )
    })
}

fn user_create_error(error: anyhow::Error) -> ErrorResponse {
    if db::is_unique_violation(&error) {
        ErrorResponse::new(ErrorCode::SignupUserAlreadyExists)
    } else {
        ErrorResponse::internal(&error)
    }
}

fn invitation_completion_error(error: anyhow::Error) -> ErrorResponse {
    if let Some(reason) = error.downcast_ref::<db::ent::InvitationCompletionError>() {
        return match reason {
            db::ent::InvitationCompletionError::NotFound => {
                ErrorResponse::new(ErrorCode::SignupInvitationNotFound)
            }
            db::ent::InvitationCompletionError::Expired => {
                ErrorResponse::new(ErrorCode::SignupInvitationExpired)
            }
            db::ent::InvitationCompletionError::OrganizationNotFound { id } => {
                ErrorResponse::new(ErrorCode::OrganizationNotFound).with_param("id", id.clone())
            }
        };
    }
    user_create_error(error)
}

async fn send_completed_email(user: &User, locale: Locale) -> Result<(), ErrorResponse> {
    let email = user.email.clone();
    let given_name = user.given_name.clone().unwrap_or_default();
    let family_name = user.family_name.clone().unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = Smtp::new()
            .template(smtp::Template::SignupCompleted)
            .locale(locale)
            .to(email)
            .name(Some(format_name(&given_name, &family_name)))
            .build()
            .and_then(|smtp| smtp.send())
        {
            error!("Could not send email: {:?}", e);
        }
    })
    .await
    .map_err(ErrorResponse::internal)?;
    Ok(())
}

fn completion_response(
    continuation: Option<crate::iam::oidc::continuation::Continuation>,
) -> MessageWithContinuation {
    match continuation {
        Some(continuation) => MessageWithContinuation::new(MessageCode::SignupCompleted)
            .with_app_redirect(continuation.url, continuation.client_name),
        None => MessageWithContinuation::new(MessageCode::SignupCompleted),
    }
}

fn optional_nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

#[cfg(all(test, feature = "memory", feature = "sqlite"))]
mod tests {
    use super::put_signup;
    use crate::data::db::with_test_database;
    use crate::err::ErrorCode;
    use crate::iam::auth::jwt::jwt_config;
    use crate::iam::oidc::continuation::LoginContinuation;
    use crate::iam::user::{email_verification, invitation as user_invitation, link_token};
    use crate::web::messages::MessageWithContinuation;
    use axum::body::Body;
    use db::ent::{OAuthClient, OutboxEventFilter, TrustedAuditContext, UserInvitation};
    use http::{Method, Request, header::CONTENT_TYPE};
    use tools::Locale;

    const PASSWORD: &str = "Str0ng-Passw0rd!";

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

    async fn app_client(
        client_id: &str,
        name: &str,
        enabled: bool,
        initiate_login_uri: Option<&str>,
    ) {
        let mut client = OAuthClient::new(
            client_id.to_string(),
            None,
            name.to_string(),
            None,
            "none".to_string(),
            vec!["authorization_code".to_string()],
            vec!["code".to_string()],
            vec!["https://orders.example/callback".to_string()],
            vec!["openid".to_string()],
            Vec::new(),
            serde_json::json!({}),
        );
        client.enabled = enabled;
        client.initiate_login_uri = initiate_login_uri.map(str::to_string);
        crate::data::db::create_oauth_client(client, admin_context())
            .await
            .expect("create client");
    }

    fn future() -> db::Timestamp {
        user_invitation::expires_at(db::Timestamp::now())
    }

    fn past() -> db::Timestamp {
        db::Timestamp::now() - jiff::SignedDuration::from_secs(1)
    }

    async fn pending_invitation(
        email: &str,
        continuation: Option<LoginContinuation>,
        expires_at: db::Timestamp,
    ) -> (UserInvitation, String) {
        let token = link_token::generate();
        let invitation = crate::data::db::create_user_invitation(
            db::ent::NewUserInvitation {
                email: email.to_string(),
                token_hash: link_token::hash(&token),
                locale: "en".to_string(),
                given_name: None,
                family_name: None,
                nickname: Some("ada".to_string()),
                picture: None,
                phone_number: None,
                attrs: serde_json::json!({}),
                organization_id: None,
                role: None,
                client_id: continuation.as_ref().map(|value| value.client_id.clone()),
                target_link_uri: continuation
                    .as_ref()
                    .and_then(|value| value.target_link_uri.clone()),
                expires_at,
            },
            admin_context(),
        )
        .await
        .expect("create invitation");
        (invitation, token)
    }

    fn body_request(token: String, given_name: &str, family_name: &str) -> Request<Body> {
        let body = serde_json::json!({
            "token": token,
            "givenName": given_name,
            "familyName": family_name,
            "nickname": "",
            "password": PASSWORD,
            "phoneNumber": null,
        });
        Request::builder()
            .method(Method::PUT)
            .uri("/signup")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .expect("request")
    }

    fn completion_token(invitation: &UserInvitation) -> String {
        let claim = jwt::Claims::default()
            .subject("signup_invitation".to_string())
            .sub_id(invitation.id.clone())
            .sid(invitation.token_hash.clone())
            .email(invitation.email.clone());
        jwt_config()
            .generate_signup_token(claim)
            .expect("completion token")
    }

    async fn open_invitation(
        token: &str,
    ) -> Result<crate::api::signup::EmailVerificationResponse, crate::err::ErrorResponse> {
        crate::api::signup::verification::get_signup(
            Request::builder()
                .uri("/signup")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .map(|json| json.0)
    }

    async fn complete(invitation: &UserInvitation) -> MessageWithContinuation {
        complete_with(invitation, "Ada", "Lovelace").await
    }

    async fn complete_with(
        invitation: &UserInvitation,
        given_name: &str,
        family_name: &str,
    ) -> MessageWithContinuation {
        put_signup(body_request(
            completion_token(invitation),
            given_name,
            family_name,
        ))
        .await
        .expect("invitation completes")
        .0
    }

    #[tokio::test]
    async fn an_invitation_from_an_app_continues_there() {
        with_test_database(async {
            app_client(
                "orders",
                "Orders",
                true,
                Some("https://orders.example/login"),
            )
            .await;
            let (invitation, _) = pending_invitation(
                "ada@example.com",
                Some(LoginContinuation::new(
                    "orders",
                    Some("https://orders.example/inbox".to_string()),
                )),
                future(),
            )
            .await;

            let response = complete(&invitation).await;

            assert_eq!(
                response.message.code,
                crate::web::messages::MessageCode::SignupCompleted
            );
            assert_eq!(response.client_name.as_deref(), Some("Orders"));
            let url = url::Url::parse(response.continue_url.as_deref().expect("continue url"))
                .expect("absolute endpoint");
            let params = url
                .query_pairs()
                .collect::<std::collections::HashMap<_, _>>();
            assert_eq!(
                params.get("iss").map(|value| value.as_ref()),
                Some(jwt::issuer_from_env().as_str())
            );
            assert_eq!(
                params.get("login_hint").map(|value| value.as_ref()),
                Some("ada@example.com")
            );
            assert_eq!(
                params.get("target_link_uri").map(|value| value.as_ref()),
                Some("https://orders.example/inbox")
            );
            let user = crate::data::db::get_user_by_email("ada@example.com")
                .await
                .unwrap()
                .expect("user created");
            assert_eq!(user.email, "ada@example.com");
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_none(),
                "completion removes the invitation"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_invitation_without_an_app_ends_on_the_login_page() {
        with_test_database(async {
            let (invitation, _) = pending_invitation("grace@example.com", None, future()).await;

            let response = complete(&invitation).await;

            assert_eq!(response.continue_url, None);
            assert_eq!(response.client_name, None);
        })
        .await;
    }

    #[tokio::test]
    async fn the_opaque_link_opens_the_invitation_once() {
        with_test_database(async {
            let (invitation, token) = pending_invitation("ada@example.com", None, future()).await;

            let opened = open_invitation(&token).await.expect("the link opens");
            assert_eq!(opened.email, "ada@example.com");
            assert_eq!(opened.nickname.as_deref(), Some("ada"));
            assert_ne!(opened.token, token, "the opaque token is exchanged");

            let unknown = open_invitation(&link_token::generate()).await.unwrap_err();
            assert_eq!(unknown.code, ErrorCode::SignupRequestNotFound);

            let (expired, expired_token) =
                pending_invitation("expired@example.com", None, past()).await;
            let error = open_invitation(&expired_token).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::SignupInvitationExpired);
            assert!(
                crate::data::db::get_user_invitation(&expired.id)
                    .await
                    .unwrap()
                    .is_some(),
                "opening an expired invitation does not remove it"
            );

            let response = put_signup(body_request(opened.token, "Ada", "Lovelace"))
                .await
                .expect("the invitation completes")
                .0;
            assert_eq!(
                response.message.code,
                crate::web::messages::MessageCode::SignupCompleted
            );

            let used = open_invitation(&token).await.unwrap_err();
            assert_eq!(used.code, ErrorCode::SignupRequestNotFound);
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_resend_ends_the_signup_page_opened_from_the_previous_link() {
        with_test_database(async {
            let (invitation, old_link) =
                pending_invitation("ada@example.com", None, future()).await;
            let opened = open_invitation(&old_link).await.expect("the link opens");

            let new_link = link_token::generate();
            crate::data::db::resend_user_invitation(
                &invitation.id,
                None,
                &link_token::hash(&new_link),
                future(),
                admin_context(),
            )
            .await
            .unwrap()
            .expect("invitation resent");

            // The old hash names no row and no pending signup any more.
            let previous = open_invitation(&old_link).await.unwrap_err();
            assert_eq!(previous.code, ErrorCode::SignupRequestNotFound);
            let stale = put_signup(body_request(opened.token, "Ada", "Lovelace"))
                .await
                .unwrap_err();
            assert_eq!(stale.code, ErrorCode::SignupInvitationNotFound);
            assert!(
                crate::data::db::get_user_by_email("ada@example.com")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_some(),
                "a refused completion keeps the invitation"
            );

            let current = open_invitation(&new_link)
                .await
                .expect("the new link opens");
            let response = put_signup(body_request(current.token, "Ada", "Lovelace"))
                .await
                .expect("the new link completes")
                .0;
            assert_eq!(
                response.message.code,
                crate::web::messages::MessageCode::SignupCompleted
            );
            assert!(
                crate::data::db::get_user_by_email("ada@example.com")
                    .await
                    .unwrap()
                    .is_some()
            );
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_invitation_token_naming_no_link_is_invalid() {
        with_test_database(async {
            let (invitation, _) = pending_invitation("grace@example.com", None, future()).await;
            let claim = jwt::Claims::default()
                .subject("signup_invitation".to_string())
                .sub_id(invitation.id.clone())
                .email(invitation.email.clone());
            let token = jwt_config()
                .generate_signup_token(claim)
                .expect("completion token");

            let error = put_signup(body_request(token, "Grace", "Hopper"))
                .await
                .unwrap_err();

            assert_eq!(error.code, ErrorCode::SignupTokenInvalid);
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_some()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_expired_invitation_cannot_complete() {
        with_test_database(async {
            let (invitation, _) = pending_invitation("grace@example.com", None, past()).await;

            let error = put_signup(body_request(
                completion_token(&invitation),
                "Grace",
                "Hopper",
            ))
            .await
            .unwrap_err();

            assert_eq!(error.code, ErrorCode::SignupInvitationExpired);
            assert!(
                crate::data::db::get_user_by_email("grace@example.com")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_some()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn names_reject_control_and_text_reordering_characters() {
        with_test_database(async {
            let (invitation, _) = pending_invitation("ada@example.com", None, future()).await;

            let mut rejected = vec![
                ("Ada\rLovelace".to_string(), "givenName"),
                ("Ada\nLovelace".to_string(), "givenName"),
                ("Love\u{2028}lace".to_string(), "familyName"),
            ];
            for ch in [
                '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
                '\u{2068}', '\u{2069}', '\u{200B}', '\u{2060}', '\u{FEFF}',
            ] {
                rejected.push((format!("Ada{ch}Lovelace"), "givenName"));
                rejected.push((format!("Love{ch}lace"), "familyName"));
            }

            for (name, field) in rejected {
                let (given_name, family_name) = if field == "givenName" {
                    (name.as_str(), "Lovelace")
                } else {
                    ("Ada", name.as_str())
                };
                let error = put_signup(body_request(
                    completion_token(&invitation),
                    given_name,
                    family_name,
                ))
                .await
                .expect_err(&name);
                assert_eq!(error.status, http::StatusCode::BAD_REQUEST, "{name:?}");
                assert_eq!(
                    error.code,
                    crate::err::ErrorCode::RequestInvalid,
                    "{name:?}"
                );
                assert_eq!(error.params["field"], field, "{name:?}");
            }

            assert!(
                crate::data::db::get_user_by_email("ada@example.com")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                crate::data::db::get_user_invitation(&invitation.id)
                    .await
                    .unwrap()
                    .is_some(),
                "the invitation survives a rejected completion"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_name_keeps_its_joiners_and_direction_marks() {
        with_test_database(async {
            let (invitation, _) = pending_invitation("grace@example.com", None, future()).await;
            let name = "Ada\u{200C}\u{200D}\u{200E}\u{200F}\u{061C}Lovelace";

            complete_with(&invitation, name, "Hopper").await;

            let stored = crate::data::db::get_user_by_email("grace@example.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.given_name.as_deref(), Some(name));
        })
        .await;
    }

    #[tokio::test]
    async fn the_link_works_in_another_tab_and_after_the_interaction_expires() {
        with_test_database(async {
            app_client(
                "orders",
                "Orders",
                true,
                Some("https://orders.example/login"),
            )
            .await;
            let query = crate::iam::oidc::request::AuthorizationRequest {
                client_id: Some("orders".to_string()),
                ..Default::default()
            };
            let interaction = crate::iam::oidc::interactions::park(query)
                .await
                .expect("parked request");
            let continuation = crate::iam::oidc::continuation::from_interaction(Some(&interaction))
                .await
                .expect("resolve continuation");
            // The parked request is gone by the time the emailed link is used.
            crate::iam::oidc::interactions::take(&interaction)
                .await
                .expect("take interaction")
                .expect("parked request");
            let (invitation, _) =
                pending_invitation("linus@example.com", continuation, future()).await;

            let response = complete(&invitation).await;

            assert!(
                response.continue_url.is_some(),
                "the continuation lives on the invitation"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_client_disabled_before_completion_has_no_continuation() {
        with_test_database(async {
            app_client(
                "orders",
                "Orders",
                true,
                Some("https://orders.example/login"),
            )
            .await;
            let (invitation, _) = pending_invitation(
                "edsger@example.com",
                Some(LoginContinuation::new("orders", None)),
                future(),
            )
            .await;
            crate::data::db::set_oauth_client_enabled("orders", false, admin_context())
                .await
                .expect("disable client");

            let response = complete(&invitation).await;

            assert_eq!(response.continue_url, None);
        })
        .await;
    }

    #[tokio::test]
    async fn an_endpoint_written_outside_the_admin_api_has_no_continuation() {
        with_test_database(async {
            app_client("dangerous", "Dangerous", true, Some("javascript:alert(1)")).await;
            let (invitation, _) = pending_invitation(
                "ada@example.com",
                Some(LoginContinuation::new("dangerous", None)),
                future(),
            )
            .await;

            let response = complete(&invitation).await;

            assert_eq!(response.continue_url, None);
            assert_eq!(response.client_name, None);
        })
        .await;
    }

    const NEW_SELF_SERVICE_CHILD: &str = "STARGATE_TEST_NEW_SELF_SERVICE_LINK";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_self_service_link_ends_the_previous_one_and_is_used_once() {
        if std::env::var_os(NEW_SELF_SERVICE_CHILD).is_some() {
            with_test_database(async {
                let email = "new-self-service@example.com";
                let (invitation, _) = pending_invitation(email, None, future()).await;
                let (first, _) =
                    email_verification::issue_email_verification_request(email, None, Locale::En)
                        .await
                        .expect("first link");
                let opened = open_invitation(&first).await.expect("the first link opens");

                let (second, _) =
                    email_verification::issue_email_verification_request(email, None, Locale::En)
                        .await
                        .expect("second link");
                assert_ne!(second, first);
                let previous = open_invitation(&first).await.unwrap_err();
                assert_eq!(previous.code, ErrorCode::SignupRequestNotFound);
                let stale = put_signup(body_request(opened.token, "Ada", "Lovelace"))
                    .await
                    .unwrap_err();
                assert_eq!(stale.code, ErrorCode::SignupRequestNotFound);

                let current = open_invitation(&second).await.expect("the new link opens");
                let response = put_signup(body_request(current.token, "Ada", "Lovelace"))
                    .await
                    .expect("the new link completes")
                    .0;
                assert_eq!(
                    response.message.code,
                    crate::web::messages::MessageCode::SignupCompleted
                );

                let used = open_invitation(&second).await.unwrap_err();
                assert_eq!(used.code, ErrorCode::SignupRequestNotFound);
                assert!(
                    crate::data::db::get_user_invitation(&invitation.id)
                        .await
                        .unwrap()
                        .is_none()
                );
                let revoked =
                    crate::data::db::query_outbox_events(&OutboxEventFilter::default(), 10, 0)
                        .await
                        .unwrap()
                        .into_iter()
                        .map(|row| serde_json::from_str::<serde_json::Value>(&row.payload).unwrap())
                        .find(|event| {
                            event["action"] == "user_invitation.revoked"
                                && event["resource"]["id"] == invitation.id
                        })
                        .expect("self-service signup revokes the invitation");
                assert_eq!(revoked["metadata"]["reason"], "user_created");
                assert_eq!(revoked["actor"]["type"], "anonymous");
                assert_eq!(revoked["scope"]["kind"], "application");
            })
            .await;
            return;
        }

        let output = tokio::task::spawn_blocking(move || {
            crate::conf::child_test::run(
                "api::signup::complete::tests::a_new_self_service_link_ends_the_previous_one_and_is_used_once",
                |command| {
                    command
                        .env(NEW_SELF_SERVICE_CHILD, "1")
                        .env("SIGNUP_MODE", "open");
                },
            )
        })
        .await
        .expect("child test task");
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    const SELF_SERVICE_CHILD: &str = "STARGATE_TEST_SELF_SERVICE_CONTINUATION";

    /// A self-service signup completes only while `SIGNUP_MODE=open`, read once
    /// per process, so the child runs with that setting.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_self_service_signup_follows_the_last_app_its_link_was_requested_from() {
        if std::env::var_os(SELF_SERVICE_CHILD).is_some() {
            with_test_database(async {
                app_client(
                    "orders",
                    "Orders",
                    true,
                    Some("https://orders.example/login"),
                )
                .await;
                app_client(
                    "billing",
                    "Billing",
                    true,
                    Some("https://billing.example/login"),
                )
                .await;
                let (first, _) = email_verification::issue_email_verification_request(
                    "ada@example.com",
                    Some(LoginContinuation::new("orders", None)),
                    Locale::En,
                )
                .await
                .expect("pending email verification");
                // A later registration request for the same address starts in
                // another app and issues a new link.
                let (token, _) = email_verification::issue_email_verification_request(
                    "ada@example.com",
                    Some(LoginContinuation::new("billing", None)),
                    Locale::En,
                )
                .await
                .expect("renew request");
                assert_ne!(token, first);

                let claim = jwt::Claims::default()
                    .subject("signup".to_string())
                    .sub_id(link_token::hash(&token))
                    .email("ada@example.com".to_string());
                let token = jwt_config()
                    .generate_signup_token(claim)
                    .expect("completion token");
                let response = put_signup(body_request(token, "Ada", "Lovelace"))
                    .await
                    .expect("signup completes")
                    .0;

                assert_eq!(response.client_name.as_deref(), Some("Billing"));
            })
            .await;
            return;
        }

        let output = tokio::task::spawn_blocking(move || {
            crate::conf::child_test::run(
                "api::signup::complete::tests::a_self_service_signup_follows_the_last_app_its_link_was_requested_from",
                |command| {
                    command
                        .env(SELF_SERVICE_CHILD, "1")
                        .env("SIGNUP_MODE", "open");
                },
            )
        })
        .await
        .expect("child test task");

        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
