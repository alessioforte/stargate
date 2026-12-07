use super::registry;
use crate::err::{ErrorCode, ErrorResponse};
use crate::iam::auth::login_generation::LoginGeneration;
use crate::iam::auth::{jwt::jwt_config, subject::Subject};
use crate::iam::user::profile::format_name;

/// A session just started: its tokens and the organization it acts in.
pub struct IssuedSession {
    pub access_token: String,
    pub refresh_token: String,
    /// The organization this session acts in, when the user has one.
    pub org_id: Option<String>,
    /// How long the access token lives, in seconds.
    pub access_ttl_secs: i64,
    /// The renewed device cookie of a completed password login, ready to set.
    pub device_cookie: Option<String>,
}

/// Sign `user` in: a new session authenticated at `auth_time` with the
/// methods `amr` (OIDC `amr` values, e.g. `pwd`). `generation` is the
/// full-revocation marker read at the start of the flow; the session is
/// confirmed only while it is still current.
pub async fn start_user_session(
    user: db::ent::User,
    auth_time: usize,
    requested_org_id: Option<&str>,
    amr: Vec<String>,
    generation: &LoginGeneration,
) -> Result<IssuedSession, ErrorResponse> {
    start_session(
        user,
        auth_time,
        requested_org_id,
        amr,
        SessionConfirmation::Generation(generation),
    )
    .await
}

/// What a password login adds to a session: the source network it recognizes
/// and the device cookie it renews.
pub(crate) struct PasswordLogin<'a> {
    pub(crate) client: &'a str,
    pub(crate) generation: &'a LoginGeneration,
    pub(crate) devices: &'a crate::iam::auth::device_cookie::Devices,
}

/// The fact read before a session was created and checked again, after it is
/// indexed and before its tokens are returned. A full revocation either
/// prevents this confirmation or finds the indexed session.
enum SessionConfirmation<'a> {
    /// A password login also writes its recognized network.
    Password(PasswordLogin<'a>),
    /// Passwordless, social and organization-switch sessions only compare
    /// the marker; they never write `login-known`.
    Generation(&'a LoginGeneration),
}

impl SessionConfirmation<'_> {
    fn generation(&self) -> &LoginGeneration {
        match self {
            Self::Password(login) => login.generation,
            Self::Generation(generation) => generation,
        }
    }
}

pub(crate) async fn start_password_session(
    user: db::ent::User,
    auth_time: usize,
    requested_org_id: Option<&str>,
    amr: Vec<String>,
    login: PasswordLogin<'_>,
) -> Result<IssuedSession, ErrorResponse> {
    start_session(
        user,
        auth_time,
        requested_org_id,
        amr,
        SessionConfirmation::Password(login),
    )
    .await
}

async fn start_session(
    user: db::ent::User,
    auth_time: usize,
    requested_org_id: Option<&str>,
    amr: Vec<String>,
    confirmation: SessionConfirmation<'_>,
) -> Result<IssuedSession, ErrorResponse> {
    let org = registry::resolve_org_context(&user, requested_org_id).await?;

    let mut subject = Subject::from(user.clone());
    subject.org_id = org.as_ref().map(|org| org.org_id.clone());
    subject.org_role = org.as_ref().map(|org| org.role.clone());

    let given_name = user.given_name.clone().unwrap_or_default();
    let family_name = user.family_name.clone().unwrap_or_default();
    let name = format_name(&given_name, &family_name);

    let sid = ulid::Ulid::generate().to_string();

    let mut claims = jwt::Claims::default()
        .subject(user.email.to_owned())
        .sub_id(user.id.to_owned())
        .name(name)
        .email(user.email.to_owned())
        .email_verified(true)
        .sid(sid.clone());

    claims.auth_time = Some(auth_time);
    claims.org_id = org.as_ref().map(|org| org.org_id.clone());

    let is_super_admin = crate::iam::authz::admin::is_super_admin_user_id(&user.id)
        .await
        .map_err(ErrorResponse::internal)?;

    if is_super_admin {
        claims = claims.role(crate::iam::authz::admin::SUPER_ADMIN_ROLE.to_string());
    }

    let tokens = super::tokens::generate_tokens(claims).map_err(ErrorResponse::internal)?;

    let refresh_exp = jwt_config().refresh_exp;
    let access_exp = jwt_config().access_exp;
    let sttl: u64 = refresh_exp.as_seconds_f64() as u64;
    let cttl: i64 = access_exp.as_seconds_f64() as i64;

    #[cfg(test)]
    super::test_support::pause_at(super::test_support::Stage::Registration).await;
    let org_id = subject.org_id.clone();
    registry::register_session(
        registry::NewSession {
            sid: &sid,
            subject,
            authenticated_at_unix: auth_time as u64,
            amr,
            login_generation: confirmation.generation().clone(),
        },
        &tokens.refresh_jti,
        sttl,
    )
    .await?;

    if let Err(error) = registry::reconcile_new_session(&user.id, &sid, org_id.as_deref()).await {
        if let Err(revoke_error) = registry::revoke_session(&sid).await {
            tracing::error!(sid, %revoke_error, "Failed to revoke an unconfirmed session");
        }
        if let SessionConfirmation::Password(login) = &confirmation {
            login.generation.check(&user.id).await?;
        }
        return Err(error);
    }

    let mut device_cookie = None;
    match confirmation {
        SessionConfirmation::Password(login) => {
            let confirmation = crate::iam::auth::login_guard::record_success(
                &user.id,
                login.client,
                login.generation,
                login.devices,
            )
            .await
            .map_err(ErrorResponse::from)?;
            let Some(confirmation) = confirmation else {
                if let Err(revoke_error) = registry::revoke_session(&sid).await {
                    tracing::error!(sid, %revoke_error, "Failed to revoke an unconfirmed password session");
                }
                return Err(ErrorResponse::new(ErrorCode::AuthInvalidCredentials));
            };
            device_cookie = confirmation.device_cookie;
        }
        SessionConfirmation::Generation(generation) => {
            if !generation
                .is_current(&user.id)
                .await
                .map_err(ErrorResponse::from)?
            {
                if let Err(revoke_error) = registry::revoke_session(&sid).await {
                    tracing::error!(sid, %revoke_error, "Failed to revoke an unconfirmed session");
                }
                return Err(ErrorResponse::new(ErrorCode::AuthTokenInvalid));
            }
        }
    }

    Ok(IssuedSession {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        org_id,
        access_ttl_secs: cttl,
        device_cookie,
    })
}
