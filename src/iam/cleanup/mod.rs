//! Durable security cleanup after SQL mutations, in both deployment profiles.
use crate::data::db::service;
use crate::err::ErrorResponse;
use db::Timestamp;
use db::ent::{StoreCleanupAction, StoreCleanupBacklog};
use db::service::{Service, StoreCleanupClaim};
use serde::Serialize;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

static STOP: Notify = Notify::const_new();
static WORKER: OnceLock<tokio::sync::Mutex<Option<JoinHandle<()>>>> = OnceLock::new();
static STATUS: LazyLock<Mutex<CleanupStatus>> =
    LazyLock::new(|| Mutex::new(CleanupStatus::default()));

#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CleanupStatus {
    pub pending: u64,
    pub oldest_pending_age_secs: f64,
    pub updated_at: Option<String>,
    pub available: bool,
    #[serde(skip)]
    #[schema(ignore)]
    oldest_pending_at: Option<Timestamp>,
}

pub(crate) fn status() -> CleanupStatus {
    let mut status = STATUS.lock().unwrap().clone();
    status.oldest_pending_age_secs = age(status.oldest_pending_at);
    status
}

fn age(oldest: Option<Timestamp>) -> f64 {
    oldest
        .map(|date| (Timestamp::now() - date).as_millis().max(0) as f64 / 1000.0)
        .unwrap_or(0.0)
}

fn sample(backlog: StoreCleanupBacklog) -> CleanupStatus {
    let now = jiff::Timestamp::now();
    CleanupStatus {
        pending: backlog.pending.max(0) as u64,
        oldest_pending_age_secs: age(backlog.oldest_pending),
        oldest_pending_at: backlog.oldest_pending,
        updated_at: Some(now.to_string()),
        available: true,
    }
}

async fn update_status(db: &Service) {
    match db.store_cleanup_backlog().await {
        Ok(backlog) => *STATUS.lock().unwrap() = sample(backlog),
        Err(error) => {
            STATUS.lock().unwrap().available = false;
            tracing::warn!(%error, "Cannot sample durable store cleanup backlog");
        }
    }
}

/// How long the marker of a deleted user outlives the longest authentication
/// that may still be in flight: a passwordless or login-MFA challenge, or a
/// social callback's state. The margin covers the request that completes it.
pub(crate) fn deleted_user_generation_ttl_secs() -> u64 {
    const MARGIN_SECS: u64 = 300;
    crate::iam::otp::util::email_otp_config()
        .ttl_seconds
        .max(crate::iam::fed::state::TTL_SECS)
        .saturating_add(MARGIN_SECS)
}

async fn execute(
    action: &StoreCleanupAction,
    claim: &mut StoreCleanupClaim,
) -> Result<(), ErrorResponse> {
    match action {
        StoreCleanupAction::UserSessions { user_id } => {
            // A deletion commits its SQL row before this cleanup runs, so an
            // absent user means no later login can restore the marker: let it
            // expire after every in-flight authentication has ended. Read the
            // row on the claim's own transaction: the claim holds a pool
            // connection for its lifetime.
            let user_exists = claim
                .user_exists(user_id)
                .await
                .map_err(ErrorResponse::internal)?;
            let ttl = (!user_exists).then(deleted_user_generation_ttl_secs);
            super::sess::registry::revoke_all_sessions_with_generation_ttl(user_id, ttl)
                .await
                .map(drop)
                .map_err(Into::into)
        }
        StoreCleanupAction::OrganizationSessions { user_id, org_id } => {
            super::sess::registry::revoke_org_sessions(user_id, org_id)
                .await
                .map(drop)
                .map_err(Into::into)
        }
        StoreCleanupAction::ApiKeys { hashes } => {
            super::auth::verification::purge_revoked_api_keys(hashes)
                .await
                .map_err(Into::into)
        }
    }
}

async fn run_claim(mut claim: StoreCleanupClaim) -> Result<(), ErrorResponse> {
    let result = match serde_json::from_str::<StoreCleanupAction>(&claim.row.payload) {
        Ok(action) => execute(&action, &mut claim).await,
        Err(error) => Err(ErrorResponse::internal(error)),
    };
    finish_claim(claim, result).await
}

async fn finish_claim(
    claim: StoreCleanupClaim,
    result: Result<(), ErrorResponse>,
) -> Result<(), ErrorResponse> {
    if let Err(error) = &result {
        tracing::warn!(intent_id = %claim.row.id, %error, "Store cleanup remains pending");
    }
    claim
        .finish(result.is_ok())
        .await
        .map_err(ErrorResponse::internal)?;
    result
}

/// The HTTP path bypasses backoff for its resource, using the worker's same
/// ownership protocol. Failures remain durable even when the response is lost.
pub(crate) async fn retry_resource(kind: &str, id: &str) -> Result<(), ErrorResponse> {
    let db = service();
    let ids = db
        .store_cleanup_ids(kind, id)
        .await
        .map_err(ErrorResponse::internal)?;
    let mut result = Ok(());
    for id in ids {
        if let Some(claim) = db
            .claim_store_cleanup(Some(&id))
            .await
            .map_err(ErrorResponse::internal)?
            && let Err(error) = run_claim(claim).await
        {
            result = Err(error);
        }
    }
    update_status(&db).await;
    result
}

pub(crate) async fn retry(id: &str) -> Result<bool, ErrorResponse> {
    let db = service();
    let Some(claim) = db
        .claim_store_cleanup(Some(id))
        .await
        .map_err(ErrorResponse::internal)?
    else {
        return Ok(false);
    };
    let result = run_claim(claim).await;
    update_status(&db).await;
    result.map(|()| true)
}

async fn step(db: &Service) -> bool {
    match db.claim_store_cleanup(None).await {
        Ok(Some(claim)) => {
            if let Err(error) = run_claim(claim).await {
                tracing::warn!(%error, "Store cleanup attempt failed");
            }
            true
        }
        Ok(None) => false,
        Err(error) => {
            tracing::warn!(%error, "Cannot claim store cleanup");
            false
        }
    }
}

pub(crate) fn spawn() {
    crate::obs::telemetry::register_cleanup_observers();
    let db = service();
    let handle = tokio::spawn(async move {
        let mut last_prune = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = STOP.notified() => break,
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            update_status(&db).await;
            let mut sampled_at = tokio::time::Instant::now();
            // Bound a turn so status, retention and shutdown are not starved
            // by a backlog. Each row has its own persisted backoff.
            for _ in 0..100 {
                if !tokio::select! { _ = STOP.notified() => return, more = step(&db) => more } {
                    break;
                }
                if sampled_at.elapsed() >= Duration::from_secs(1) {
                    update_status(&db).await;
                    sampled_at = tokio::time::Instant::now();
                }
            }
            update_status(&db).await;
            if last_prune.elapsed() >= Duration::from_secs(60) {
                last_prune = tokio::time::Instant::now();
                if let Err(error) = db
                    .prune_store_cleanup(
                        Timestamp::now() - jiff::SignedDuration::from_hours(30 * 24),
                    )
                    .await
                {
                    tracing::warn!(%error, "Cannot prune completed store cleanup");
                }
            }
        }
    });
    WORKER
        .set(tokio::sync::Mutex::new(Some(handle)))
        .expect("store cleanup worker already started");
}

pub(crate) async fn shutdown() {
    STOP.notify_one();
    if let Some(worker) = WORKER.get()
        && let Some(mut handle) = worker.lock().await.take()
        && tokio::time::timeout(Duration::from_secs(5), &mut handle)
            .await
            .is_err()
    {
        handle.abort();
        let _ = handle.await;
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "redis"))]
mod redis_tests;
