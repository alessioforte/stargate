use super::*;
use crate::Timestamp;
use crate::db::DbStore;
use crate::ent::{
    CredentialType, Profile, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
};

fn context() -> TrustedAuditContext {
    TrustedAuditContext::admin_control_plane(
        TrustedAdminActor::admin("01JZ000000000000000000000A"),
        TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
    )
}

async fn service() -> super::super::Service {
    #[cfg(feature = "sqlite")]
    let url = "sqlite::memory:".to_string();
    #[cfg(feature = "postgres")]
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let service = super::super::init(&url).await.unwrap();
    service.migrate().await.unwrap();
    service
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires PostgreSQL")]
async fn mutation_and_cleanup_commit_together_and_claims_are_exclusive() {
    let db = service().await;
    let unique = ulid::Ulid::generate().to_string();
    let user = db
        .create_user(
            Profile::new(format!("{unique}@example.test"), unique),
            CredentialType::Password,
            "hash",
            None,
            context(),
        )
        .await
        .unwrap();
    db.delete_user(&user.id, context()).await.unwrap();
    assert!(db.get_user_by_id(&user.id).await.unwrap().is_none());
    let ids = db.store_cleanup_ids("user", &user.id).await.unwrap();
    assert_eq!(ids.len(), 2);
    for (id, succeeded) in ids.iter().zip([true, false]) {
        let claim = db.claim_store_cleanup(Some(id)).await.unwrap().unwrap();
        #[cfg(feature = "postgres")]
        if let Some(worker) = db.claim_store_cleanup(None).await.unwrap() {
            assert_ne!(
                worker.row.id, *id,
                "background claims must skip the held row"
            );
            drop(worker);
        }
        let competitor = db.clone();
        let waiting_id = id.clone();
        let mut waiting = tokio::spawn(async move {
            competitor
                .claim_store_cleanup(Some(&waiting_id))
                .await
                .unwrap()
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut waiting)
                .await
                .is_err()
        );
        claim.finish(succeeded).await.unwrap();
        let result = waiting.await.unwrap();
        if succeeded {
            assert!(result.is_none());
        } else {
            let retry =
                result.expect("a failed intent must be claimed after its owner releases it");
            assert_eq!(retry.row.id, *id);
            assert_eq!(retry.row.attempts, 1);
            assert!(retry.row.next_attempt_at > retry.row.created_at);
            retry.finish(true).await.unwrap();
        }
        assert!(db.claim_store_cleanup(Some(id)).await.unwrap().is_none());
    }
    assert!(
        db.store_cleanup_ids("user", &user.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn explicit_cleanup_claim_lock_timeout_is_an_error() {
    let db = service().await;
    let resource = ulid::Ulid::generate().to_string();
    let mut tx = db.pool.begin().await.unwrap();
    enqueue(
        &mut tx,
        "user",
        &resource,
        StoreCleanupAction::UserSessions {
            user_id: resource.clone(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let id = db
        .store_cleanup_ids("user", &resource)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let claim = db.claim_store_cleanup(Some(&id)).await.unwrap().unwrap();
    let error = db
        .claim_store_cleanup(Some(&id))
        .await
        .err()
        .expect("lock timeout must not report a successful claim");
    let error = error.downcast_ref::<sqlx::Error>().unwrap();
    assert!(
        matches!(error, sqlx::Error::Database(database) if database.code().as_deref() == Some("55P03"))
    );
    claim.finish(true).await.unwrap();
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires PostgreSQL")]
async fn rollback_and_retention_preserve_pending_intents() {
    let db = service().await;
    let resource = ulid::Ulid::generate().to_string();
    let mut tx = db.pool.begin().await.unwrap();
    enqueue(
        &mut tx,
        "user",
        &resource,
        StoreCleanupAction::UserSessions {
            user_id: resource.clone(),
        },
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert!(
        db.store_cleanup_ids("user", &resource)
            .await
            .unwrap()
            .is_empty()
    );
    let mut tx = db.pool.begin().await.unwrap();
    for _ in 0..2 {
        enqueue(
            &mut tx,
            "user",
            &resource,
            StoreCleanupAction::UserSessions {
                user_id: resource.clone(),
            },
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let ids = db.store_cleanup_ids("user", &resource).await.unwrap();
    db.claim_store_cleanup(Some(&ids[0]))
        .await
        .unwrap()
        .unwrap()
        .finish(true)
        .await
        .unwrap();
    let before = Timestamp::now() - jiff::SignedDuration::from_hours(31 * 24);
    sqlx::query("UPDATE store_cleanup SET created_at = $1, completed_at = CASE WHEN completed_at IS NOT NULL THEN $1 ELSE NULL END WHERE resource_id = $2")
        .bind(before).bind(&resource).execute(&db.pool).await.unwrap();
    db.prune_store_cleanup(Timestamp::now() - jiff::SignedDuration::from_hours(30 * 24))
        .await
        .unwrap();
    assert_eq!(
        db.store_cleanup_ids("user", &resource).await.unwrap(),
        vec![ids[1].clone()]
    );
    // Dropping an in-flight owner is a crash: the next owner can still claim it.
    let claim = db
        .claim_store_cleanup(Some(&ids[1]))
        .await
        .unwrap()
        .unwrap();
    drop(claim);
    db.claim_store_cleanup(Some(&ids[1]))
        .await
        .unwrap()
        .unwrap()
        .finish(true)
        .await
        .unwrap();
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn pending_intent_survives_a_process_exit() {
    const CHILD: &str = "STARGATE_TEST_CLEANUP_DATABASE";
    if let Ok(url) = std::env::var(CHILD) {
        let db = super::super::init(&url).await.unwrap();
        db.migrate().await.unwrap();
        let user = db
            .create_user(
                Profile::new("restart@example.test".into(), "restart".into()),
                CredentialType::Password,
                "hash",
                None,
                context(),
            )
            .await
            .unwrap();
        db.delete_user(&user.id, context()).await.unwrap();
        return;
    }
    let directory =
        std::env::temp_dir().join(format!("stargate-cleanup-{}", ulid::Ulid::generate()));
    std::fs::create_dir(&directory).unwrap();
    let url = format!("sqlite://{}/state.db?mode=rwc", directory.display());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "service::cleanup::tests::pending_intent_survives_a_process_exit",
            "--nocapture",
        ])
        .env(CHILD, &url)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let db = super::super::init(&url).await.unwrap();
    assert!(
        db.get_user_by_email("restart@example.test")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(db.store_cleanup_backlog().await.unwrap().pending, 2);
    while let Some(claim) = db.claim_store_cleanup(None).await.unwrap() {
        claim.finish(true).await.unwrap();
    }
    assert_eq!(db.store_cleanup_backlog().await.unwrap().pending, 0);
    db.pool.close().await;
    std::fs::remove_dir_all(directory).unwrap();
}
