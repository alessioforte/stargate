use super::identity::VerifiedIdentity;
use crate::{err::ErrorResponse, iam::auth::subject::Subject, web::request::RequestExt};
use store::Store;
use tracing::error;

/// How long a verified API key subject stays cached.
///
/// Attribute and organization writes purge the entry, so the TTL only bounds
/// the staleness of a change made outside those flows (a direct database
/// edit). A few minutes is enough to keep the cache useful without letting a
/// stale identity outlive a deliberate revocation by much.
const API_KEY_SUBJECT_TTL_SECS: u64 = 300;

/// Verify an API key and return its persisted or cached effective identity.
pub async fn verify_api_key<R: RequestExt + ?Sized>(
    req: &R,
) -> Result<Option<VerifiedIdentity>, ErrorResponse> {
    let Some(api_key) = req.get_api_key() else {
        return Ok(None);
    };
    // Hashing costs ~0.35 us for a 46-byte key (crates/pw/benches/api_key_hash.rs),
    // three orders of magnitude less than the subject read that follows
    // (docs/gateway-performance.md, "Request paths with cluster backends"). A
    // cache of cleartext keys would keep secrets, and the keys of anyone who
    // sends one, in memory for no measurable gain.
    let hash_key = pw::hash_api_key(&api_key);
    let store = crate::data::store::use_store();
    let cache_key = store::keys::api_key::subject(&hash_key);
    let session = store.get::<Subject>(&cache_key).await?;

    if let Some(subject) = session {
        return Ok(VerifiedIdentity::api_key(subject));
    }

    let result = crate::data::db::get_api_key_auth_by_hash(&hash_key)
        .await
        .map_err(ErrorResponse::internal)?;

    if let Some(auth) = result {
        if auth.api_key.revoked {
            return Ok(None);
        }

        let subject = Subject::from(auth);
        let ttl = Some(API_KEY_SUBJECT_TTL_SECS);
        match store.set(&cache_key, &subject, ttl).await {
            Ok(_) => (),
            Err(e) => {
                error!("Failed to store subject in the session store: {}", e);
            }
        }

        return Ok(VerifiedIdentity::api_key(subject));
    }

    Ok(None)
}

/// Drop the cached subject of one API key. Call after writing its attributes
/// or organization so the next request reads the new state instead of waiting
/// for the cache entry to expire. Best-effort: failures are logged and the
/// entry dies at its TTL.
pub async fn purge_api_key_subject(key_hash: &str) {
    if let Err(e) = crate::data::store::use_store()
        .delete(&store::keys::api_key::subject(key_hash))
        .await
    {
        error!("Failed to purge cached api key subject: {}", e);
    }
}

/// Purge all revoked keys even if a replica fails to acknowledge one.
pub async fn purge_revoked_api_keys(key_hashes: &[String]) -> store::StoreResult<()> {
    crate::data::store::without_security_budget(async {
        let mut result = Ok(());
        for hash in key_hashes {
            if let Err(error) =
                crate::data::store::delete_confirmed(&store::keys::api_key::subject(hash)).await
            {
                tracing::warn!(%error, "Failed to purge revoked API key");
                result = Err(error);
            }
        }
        result
    })
    .await
}

async fn verify_session_claims(
    claims: jwt::Claims,
) -> Result<Option<VerifiedIdentity>, ErrorResponse> {
    let Some(sid) = claims.sid.as_deref() else {
        return Ok(None);
    };
    let revoked = super::revocation::key(&claims);
    let subject = crate::iam::sess::subjects::read_unless_revoked(sid, revoked.as_deref()).await?;
    Ok(subject
        .filter(|subject| claims.sub_id.as_deref() == Some(subject.id.as_str()))
        .and_then(|subject| VerifiedIdentity::jwt(subject, sid.to_owned(), claims.auth_time)))
}

async fn verify_oauth_claims(
    claims: jwt::Claims,
) -> Result<Option<VerifiedIdentity>, ErrorResponse> {
    let (Some(sid), Some(user_id), Some(client_id), Some(auth_time)) = (
        claims.sid.as_deref(),
        claims.sub_id.as_deref(),
        claims.azp.as_deref(),
        claims.auth_time,
    ) else {
        return Ok(None);
    };
    if sid.is_empty() || user_id.is_empty() || claims.sub != user_id {
        return Ok(None);
    }

    let Some(client) = crate::iam::oidc::client_cache::get(client_id)
        .await
        .map_err(ErrorResponse::internal)?
        .filter(|client| client.enabled)
    else {
        return Ok(None);
    };
    if let Some(audience) = claims.aud.as_deref()
        && !client.audiences.iter().any(|allowed| allowed == audience)
    {
        return Ok(None);
    }

    let revoked = super::revocation::key(&claims);
    let Some((session, subject)) =
        crate::iam::sess::registry::load_session_unless_revoked(sid, revoked.as_deref())
            .await?
            .filter(|(record, _)| record.user_id == user_id)
    else {
        return Ok(None);
    };
    if !session.client_ids.iter().any(|linked| linked == client_id) {
        return Ok(None);
    }

    Ok(VerifiedIdentity::oauth(
        subject,
        sid.to_owned(),
        auth_time,
        claims.aud,
    ))
}

/// Verify a native session JWT or a user-delegated OAuth access token and bind
/// it to the current subject loaded from trusted session state.
pub async fn verify_bearer(
    token: Option<String>,
) -> Result<Option<VerifiedIdentity>, ErrorResponse> {
    let Some(token) = token else {
        return Ok(None);
    };

    match super::jwt::jwt_config().validate_bearer_token(&token) {
        Ok(jwt::BearerClaims::Session(claims)) => verify_session_claims(claims).await,
        Ok(jwt::BearerClaims::OAuth(claims)) => verify_oauth_claims(claims).await,
        Err(_) => Ok(None),
    }
}

#[cfg(all(test, feature = "memory"))]
mod tests {
    use super::*;
    use crate::iam::auth::subject::SubjectType;
    use crate::iam::sess::subjects::PublishedSubject;

    #[tokio::test]
    async fn oauth_identity_requires_a_nonempty_owner_before_loading_state() {
        let mut claims = jwt::Claims::default()
            .sub_id(String::new())
            .sid("session".into());
        claims.azp = Some("app".into());
        claims.auth_time = Some(1);
        assert!(verify_oauth_claims(claims).await.unwrap().is_none());
    }

    #[test]
    fn revocation_and_logout_take_effect_on_the_next_verification() {
        const CHILD: &str = "STARGATE_VERIFY_REVOCATION_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "iam::auth::verification::tests::revocation_and_logout_take_effect_on_the_next_verification",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env("JWT_ALGORITHM", "HS256")
                        .env("JWT_SECRET", "synthetic-verification-key-with-enough-bytes");
                },
            );
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            use crate::iam::sess::registry::{self, NewSession};
            use db::ent::{OAuthClient, TrustedAuditContext};
            crate::data::db::init().await.unwrap();
            let now = jiff::Timestamp::now().as_second() as usize;
            let sid = ulid::Ulid::generate().to_string();
            let user = ulid::Ulid::generate().to_string();
            registry::register_session(
                NewSession {
                    sid: &sid,
                    subject: Subject::new(user.clone(), SubjectType::User, None),
                    authenticated_at_unix: now as u64,
                    amr: vec!["pwd".into()],
                    login_generation: crate::iam::auth::login_generation::LoginGeneration::read(
                        &user,
                    )
                    .await
                    .unwrap(),
                },
                "refresh",
                60,
            )
            .await
            .unwrap();
            crate::data::db::create_oauth_client(
                OAuthClient::new(
                    "app".into(),
                    None,
                    "App".into(),
                    None,
                    "none".into(),
                    vec!["authorization_code".into()],
                    vec!["code".into()],
                    vec!["https://client.test/callback".into()],
                    vec!["openid".into()],
                    vec!["api".into()],
                    serde_json::json!({}),
                ),
                TrustedAuditContext::admin_control_plane(
                    db::ent::TrustedAdminActor::admin(&user),
                    db::ent::TrustedAuditRequest::from_http(
                        ulid::Ulid::generate().to_string(),
                        None,
                        None,
                        None,
                    ),
                ),
            )
            .await
            .unwrap();
            registry::register_session_client(&sid, &user, "app")
                .await
                .unwrap();
            let config = super::super::jwt::jwt_config();
            let claims = jwt::Claims::default()
                .subject(user.clone())
                .sub_id(user.clone())
                .sid(sid.clone());
            let native = config
                .generate_session_access_token(claims.clone())
                .unwrap();
            let mut oauth_claims = claims.clone().aud("api".into());
            oauth_claims.azp = Some("app".into());
            oauth_claims.auth_time = Some(now);
            let oauth = config.generate_oauth_access_token(oauth_claims).unwrap();
            for token in [&native, &oauth] {
                assert!(verify_bearer(Some(token.clone())).await.unwrap().is_some());
            }
            // Revoking one jti does not revoke the other token of this session.
            let native_claims = config.validate_session_access_token(&native).unwrap();
            // Warm verification never bypasses security-state failures.
            let guard = super::super::revocation::key(&native_claims).unwrap();
            store::memory::faults::fail_keys_ending_with([guard]);
            let error = verify_bearer(Some(native.clone()))
                .await
                .expect_err("store failure must close access");
            assert_eq!(error.code, crate::err::ErrorCode::AuthStateUnavailable);
            store::memory::faults::clear();
            super::super::revocation::revoke_claims(&native_claims)
                .await
                .unwrap();
            assert!(verify_bearer(Some(native)).await.unwrap().is_none());
            assert!(verify_bearer(Some(oauth.clone())).await.unwrap().is_some());
            let other = config
                .generate_session_access_token(claims.clone())
                .unwrap();
            let oauth_claims = config.validate_oauth_access_token(&oauth, None).unwrap();
            super::super::revocation::revoke_claims(&oauth_claims)
                .await
                .unwrap();
            assert!(verify_bearer(Some(oauth)).await.unwrap().is_none());
            assert!(verify_bearer(Some(other.clone())).await.unwrap().is_some());
            let mut successor = oauth_claims.clone();
            successor.jti = None;
            let linked = config.generate_oauth_access_token(successor).unwrap();
            assert!(verify_bearer(Some(linked.clone())).await.unwrap().is_some());
            registry::end_session(&user, &sid).await.unwrap();
            assert!(verify_bearer(Some(linked)).await.unwrap().is_none());
            assert!(verify_bearer(Some(other)).await.unwrap().is_none());
            let mut sessionless = claims;
            sessionless.sid = None;
            sessionless.sub_id = None;
            sessionless.sub = "app".into();
            sessionless.azp = Some("app".into());
            let token = config.generate_oauth_access_token(sessionless).unwrap();
            let decoded = config.validate_oauth_access_token(&token, None).unwrap();
            super::super::revocation::revoke_claims(&decoded)
                .await
                .unwrap();
            assert!(
                super::super::revocation::is_revoked(&decoded)
                    .await
                    .unwrap()
            );
        });
    }

    #[test]
    fn bearer_verification_keeps_native_and_oauth_outcomes() {
        const CHILD: &str = "STARGATE_BEARER_OUTCOMES_TEST";
        const SECRET: &str = "synthetic-bearer-outcomes-key-with-enough-bytes";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "iam::auth::verification::tests::bearer_verification_keeps_native_and_oauth_outcomes",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env("JWT_ALGORITHM", "HS256")
                        .env("JWT_SECRET", SECRET);
                },
            );
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            use crate::iam::auth::identity::AuthKind;
            use crate::iam::sess::registry::{self, NewSession};
            use db::ent::{OAuthClient, TrustedAuditContext};
            use jwt::{Algorithm, JwtConfig, KeyMaterial};

            crate::data::db::init().await.unwrap();
            let now = jiff::Timestamp::now().as_second() as usize;
            let sid = ulid::Ulid::generate().to_string();
            let user = ulid::Ulid::generate().to_string();
            registry::register_session(
                NewSession {
                    sid: &sid,
                    subject: Subject::new(user.clone(), SubjectType::User, None),
                    authenticated_at_unix: now as u64,
                    amr: vec!["pwd".into()],
                    login_generation: crate::iam::auth::login_generation::LoginGeneration::read(
                        &user,
                    )
                    .await
                    .unwrap(),
                },
                "refresh",
                60,
            )
            .await
            .unwrap();
            crate::data::db::create_oauth_client(
                OAuthClient::new(
                    "app".into(),
                    None,
                    "App".into(),
                    None,
                    "none".into(),
                    vec!["authorization_code".into()],
                    vec!["code".into()],
                    vec!["https://client.test/callback".into()],
                    vec!["openid".into()],
                    vec!["api".into()],
                    serde_json::json!({}),
                ),
                TrustedAuditContext::admin_control_plane(
                    db::ent::TrustedAdminActor::admin(&user),
                    db::ent::TrustedAuditRequest::from_http(
                        ulid::Ulid::generate().to_string(),
                        None,
                        None,
                        None,
                    ),
                ),
            )
            .await
            .unwrap();
            registry::register_session_client(&sid, &user, "app")
                .await
                .unwrap();

            let config = crate::iam::auth::jwt::jwt_config();
            let claims = jwt::Claims::default()
                .subject(user.clone())
                .sub_id(user.clone())
                .sid(sid.clone());
            let native = config
                .generate_session_access_token(claims.clone())
                .unwrap();
            let mut oauth_claims = claims.clone().aud("api".into());
            oauth_claims.azp = Some("app".into());
            oauth_claims.auth_time = Some(now);
            let oauth = config.generate_oauth_access_token(oauth_claims).unwrap();

            let native_identity = verify_bearer(Some(native.clone())).await.unwrap().unwrap();
            assert_eq!(native_identity.auth_kind(), AuthKind::Jwt);
            let oauth_identity = verify_bearer(Some(oauth.clone())).await.unwrap().unwrap();
            assert_eq!(oauth_identity.auth_kind(), AuthKind::OAuth);
            assert_eq!(oauth_identity.oauth_audience(), Some("api"));

            let native_claims = config.validate_session_access_token(&native).unwrap();
            let oauth_claims = config.validate_oauth_access_token(&oauth, None).unwrap();
            for expired in [
                config
                    .generate_token(&native_claims.clone().exp(1))
                    .unwrap(),
                config.generate_token(&oauth_claims.clone().exp(1)).unwrap(),
            ] {
                assert!(verify_bearer(Some(expired)).await.unwrap().is_none());
            }

            let unknown = JwtConfig::from_keyring(
                KeyMaterial::from_secret("unknown-kid", Algorithm::HS256, SECRET.as_bytes())
                    .unwrap(),
                Vec::new(),
                std::time::Duration::from_secs(3_600),
                std::time::Duration::from_secs(3_600),
            )
            .unwrap();
            for token in [
                unknown.generate_token(&native_claims).unwrap(),
                unknown.generate_token(&oauth_claims).unwrap(),
            ] {
                assert!(verify_bearer(Some(token)).await.unwrap().is_none());
            }

            let wrong_audience = config
                .generate_oauth_access_token(oauth_claims.aud("other".into()))
                .unwrap();
            assert!(verify_bearer(Some(wrong_audience)).await.unwrap().is_none());

            registry::end_session(&user, &sid).await.unwrap();
            for token in [native, oauth] {
                assert!(verify_bearer(Some(token)).await.unwrap().is_none());
            }
        });
    }

    #[test]
    fn native_token_requires_the_subject_owner() {
        const CHILD: &str = "STARGATE_NATIVE_OWNER_TEST";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "iam::auth::verification::tests::native_token_requires_the_subject_owner",
                |command| {
                    command.env(CHILD, "1");
                },
            );
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        crate::srv::tls::install_crypto_provider();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let sid = ulid::Ulid::generate().to_string();
            let key = store::keys::session::subject(&sid);
            let store = crate::data::store::use_store();
            let token = crate::iam::auth::jwt::jwt_config()
                .generate_session_access_token(
                    jwt::Claims::default()
                        .subject("token-user".into())
                        .sub_id("token-user".into())
                        .sid(sid),
                )
                .unwrap();
            let req = http::Request::builder()
                .header(http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(())
                .unwrap();
            for (id, accepted) in [("token-user", true), ("other-user", false)] {
                let subject = Subject::new(id.into(), SubjectType::User, None);
                store
                    .set(&key, &PublishedSubject::from(subject), Some(60))
                    .await
                    .unwrap();
                assert_eq!(
                    verify_bearer(req.get_token()).await.unwrap().is_some(),
                    accepted
                );
            }
        });
    }
}
