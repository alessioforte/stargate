use crate::authentication::Authentication;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use store::{Store, StoreResult};

const TOKEN_PREFIX: &str = "rt_";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RefreshTokenFamily {
    pub client_id: String,
    pub user_id: String,
    pub current_secret_hash: String,
    pub scope: String,
    pub audience: Option<String>,
    pub auth_time: Timestamp,
    pub nonce: Option<String>,
    pub expires_at: Timestamp,
    pub generation: u64,
    pub revoked_at: Option<Timestamp>,
    pub sid: Option<String>,
    pub authentication: Authentication,
}

pub fn family_key(family_id: &str) -> String {
    store::keys::oauth::refresh_family(family_id)
}

pub fn refresh_token(family_id: &str, secret: &str) -> String {
    format!("{TOKEN_PREFIX}{family_id}.{secret}")
}

pub fn parse_refresh_token(token: &str) -> Option<(&str, &str)> {
    let token = token.strip_prefix(TOKEN_PREFIX)?;
    let (family_id, secret) = token.split_once('.')?;
    if family_id.is_empty() || secret.is_empty() {
        return None;
    }
    // Family ids are ULIDs; rejecting anything else keeps an untrusted token
    // from steering the state key (and its hash tag).
    ulid::Ulid::from_string(family_id).ok()?;
    Some((family_id, secret))
}

fn ttl_until(expires_at: Timestamp) -> Option<u64> {
    let now = Timestamp::now();
    (expires_at > now).then_some(expires_at.duration_since(now).as_secs().max(1) as u64)
}

fn new_secret() -> String {
    pw::generate_api_key()
}

#[allow(clippy::too_many_arguments)] // distinct values needed to mint a token family
pub async fn issue<S: Store>(
    store: &S,
    client_id: String,
    user_id: String,
    sid: Option<String>,
    scope: String,
    audience: Option<String>,
    auth_time: Timestamp,
    nonce: Option<String>,
    authentication: Authentication,
    ttl_secs: u64,
) -> StoreResult<String> {
    let ttl_secs = ttl_secs.max(1);
    let family_id = ulid::Ulid::generate().to_string();
    let secret = new_secret();
    let expires_at = Timestamp::now()
        .saturating_add(SignedDuration::from_secs(
            ttl_secs.min(i64::MAX as u64) as i64
        ))
        .unwrap_or(Timestamp::MAX);
    let family = RefreshTokenFamily {
        client_id,
        user_id,
        sid,
        current_secret_hash: pw::hash_api_key(&secret),
        scope,
        audience,
        auth_time,
        nonce,
        expires_at,
        generation: 0,
        revoked_at: None,
        authentication,
    };

    store
        .set(&family_key(&family_id), &family, Some(ttl_secs))
        .await?;

    Ok(refresh_token(&family_id, &secret))
}

async fn revoke_family<S: Store>(
    store: &S,
    family_id: &str,
    current: &RefreshTokenFamily,
) -> StoreResult<()> {
    if current.revoked_at.is_some() {
        return Ok(());
    }

    let mut revoked = current.clone();
    revoked.revoked_at = Some(Timestamp::now());
    let ttl = ttl_until(revoked.expires_at).unwrap_or(1);
    let _ = store
        .compare_and_swap(&family_key(family_id), current, &revoked, Some(ttl))
        .await?;
    Ok(())
}

pub async fn rotate<S: Store>(
    store: &S,
    token: &str,
    client_id: &str,
) -> StoreResult<Option<(String, RefreshTokenFamily)>> {
    let Some((family_id, secret)) = parse_refresh_token(token.trim()) else {
        return Ok(None);
    };

    let key = family_key(family_id);
    let Some(current) = store.get::<RefreshTokenFamily>(&key).await? else {
        return Ok(None);
    };

    if current.revoked_at.is_some()
        || current.expires_at <= Timestamp::now()
        || current.client_id != client_id
    {
        return Ok(None);
    }

    let supplied_secret_hash = pw::hash_api_key(secret);
    if supplied_secret_hash != current.current_secret_hash {
        revoke_family(store, family_id, &current).await?;
        return Ok(None);
    }

    let next_secret = new_secret();
    let mut next = current.clone();
    next.current_secret_hash = pw::hash_api_key(&next_secret);
    next.generation = next.generation.saturating_add(1);
    let ttl = ttl_until(next.expires_at).unwrap_or(1);
    let swapped = store
        .compare_and_swap(&key, &current, &next, Some(ttl))
        .await?;

    if !swapped {
        if let Some(latest) = store.get::<RefreshTokenFamily>(&key).await?
            && latest.revoked_at.is_none()
            && latest.current_secret_hash != supplied_secret_hash
        {
            revoke_family(store, family_id, &latest).await?;
        }
        return Ok(None);
    }

    Ok(Some((refresh_token(family_id, &next_secret), next)))
}

#[cfg(all(test, feature = "memory"))]
mod tests {
    use super::*;
    use store::MemoryStore;

    #[test]
    fn refresh_tokens_require_a_ulid_family_id() {
        assert!(parse_refresh_token("rt_}x.secret").is_none());
        assert!(parse_refresh_token("rt_{x}.secret").is_none());
        assert!(parse_refresh_token("rt_01ARZ3NDEKTSV4RRFFQ69G5FAV.secret").is_some());
    }

    #[tokio::test]
    async fn refresh_token_rotates_once_and_replay_revokes_family() {
        let store = MemoryStore::new();
        let token = issue(
            &store,
            "client-1".to_string(),
            "user-1".to_string(),
            Some("session-1".to_string()),
            "openid offline_access".to_string(),
            Some("gateway".to_string()),
            Timestamp::now(),
            Some("nonce-1".to_string()),
            Authentication {
                amr: vec!["pwd".to_string(), "otp".to_string(), "mfa".to_string()],
                acr: crate::authentication::ACR_MULTI_FACTOR.to_string(),
            },
            60,
        )
        .await
        .unwrap();

        let rotated = rotate(&store, &token, "client-1").await.unwrap();
        // Refreshed tokens report the original authentication.
        assert_eq!(
            rotated.as_ref().unwrap().1.authentication.acr,
            crate::authentication::ACR_MULTI_FACTOR
        );
        assert_eq!(
            rotated.as_ref().unwrap().1.nonce.as_deref(),
            Some("nonce-1")
        );

        let replay = rotate(&store, &token, "client-1").await.unwrap();
        assert!(replay.is_none());

        let (next_token, _) = rotated.unwrap();
        let after_replay = rotate(&store, &next_token, "client-1").await.unwrap();
        assert!(after_replay.is_none());
    }

    #[test]
    fn reads_the_timestamps_chrono_wrote() {
        let family = RefreshTokenFamily {
            client_id: "client-1".to_string(),
            user_id: "user-1".to_string(),
            current_secret_hash: "hash".to_string(),
            scope: "openid offline_access".to_string(),
            audience: Some("gateway".to_string()),
            auth_time: Timestamp::from_second(1).unwrap(),
            nonce: Some("nonce-1".to_string()),
            expires_at: Timestamp::from_second(2).unwrap(),
            generation: 0,
            revoked_at: Some(Timestamp::from_second(3).unwrap()),
            sid: Some("session-1".to_string()),
            authentication: Authentication {
                amr: vec!["pwd".to_string()],
                acr: crate::authentication::ACR_SINGLE_FACTOR.to_string(),
            },
        };
        let mut value = serde_json::to_value(family).unwrap();
        // chrono's serde impl writes RFC 3339, with `Z` or a numeric offset.
        value["auth_time"] = serde_json::json!("2026-12-06T09:00:23.769601Z");
        value["expires_at"] = serde_json::json!("2026-12-06T10:00:23+00:00");
        value["revoked_at"] = serde_json::json!("2026-12-06T10:00:23.5+00:00");

        let family: RefreshTokenFamily = serde_json::from_value(value).unwrap();

        assert_eq!(family.auth_time.as_second(), 1_796_547_623);
        assert_eq!(family.expires_at.as_second(), 1_796_551_223);
        assert_eq!(family.revoked_at.unwrap().as_second(), 1_796_551_223);
    }
}
