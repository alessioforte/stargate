#[test]
fn backlog_age_never_becomes_negative() {
    let sample = super::sample(db::ent::StoreCleanupBacklog {
        pending: 2,
        oldest_pending: Some(db::Timestamp::now() + jiff::SignedDuration::from_secs(60)),
    });
    assert_eq!(sample.pending, 2);
    assert_eq!(sample.oldest_pending_age_secs, 0.0);
}

#[cfg(all(feature = "memory", feature = "sqlite"))]
mod edge {
    use super::super::*;
    use crate::data::db::{with_test_database, with_test_service};
    use crate::iam::sess::{registry, test_support::seed_session};
    use ::db::{
        DbStore,
        ent::{
            CredentialType, Profile, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
        },
    };
    use store::{Store, memory::faults};

    fn context() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    #[tokio::test]
    async fn failed_revocation_is_durable_and_admin_retry_completes_it() {
        const CHILD: &str = "STARGATE_TEST_DURABLE_CLEANUP";
        if std::env::var_os(CHILD).is_none() {
            let output = crate::conf::child_test::run(
                "iam::cleanup::tests::edge::failed_revocation_is_durable_and_admin_retry_completes_it",
                |command| {
                    command.env(CHILD, "1");
                },
            );
            assert!(
                output.status.success(),
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        with_test_database(async {
            let db = service();
            let user = db
                .create_user(
                    Profile::new("cleanup@example.test".into(), "cleanup".into()),
                    CredentialType::Password,
                    "old-password",
                    None,
                    context(),
                )
                .await
                .unwrap();
            let sid = "durable-cleanup-session";
            seed_session(&user.id, sid, None).await;
            let key = db
                .create_user_api_key(
                    &user.id,
                    "synthetic-key-hash",
                    "cleanup",
                    None,
                    None,
                    context(),
                )
                .await
                .unwrap();
            crate::data::store::use_store()
                .set(
                    &store::keys::api_key::subject(&key.key_hash),
                    &true,
                    Some(3600),
                )
                .await
                .unwrap();
            faults::fail_keys_ending_with([
                store::keys::account::login_generation(&user.id),
                store::keys::api_key::subject(&key.key_hash),
            ]);
            db.delete_user(&user.id, context()).await.unwrap();
            assert!(db.get_user_by_id(&user.id).await.unwrap().is_none());
            assert!(retry_resource("user", &user.id).await.is_err());
            let pending = db.pending_store_cleanup(None, 100).await.unwrap();
            assert_eq!(pending.len(), 2);
            assert!(pending.iter().all(|row| row.attempts == 1));
            assert_eq!(status().pending, 2);
            assert!(status().available);
            super::assert_metrics(2).await;
            assert!(registry::load_active_session(sid).await.unwrap().is_some());
            crate::api::admin::store_cleanup::tests::exercise_pending_and_retry().await;
            faults::clear();
            // An explicit retry completes one row; the worker picks the
            // other row once its persisted backoff expires.
            assert!(retry(&pending[0].id).await.unwrap());
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while !step(&db).await {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            update_status(&db).await;
            assert!(registry::load_active_session(sid).await.unwrap().is_none());
            assert!(
                !crate::data::store::use_store()
                    .exists(&store::keys::api_key::subject(&key.key_hash))
                    .await
                    .unwrap()
            );
            assert_eq!(status().pending, 0);
            assert!(
                db.pending_store_cleanup(None, 100)
                    .await
                    .unwrap()
                    .is_empty()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn failed_password_cleanup_runs_from_the_worker_after_reopening_sql() {
        let path =
            std::env::temp_dir().join(format!("stargate-cleanup-{}.db", ulid::Ulid::generate()));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let db = ::db::service::init(&url).await.unwrap();
        db.migrate().await.unwrap();
        let user = db
            .create_user(
                Profile::new(
                    "password-cleanup@example.test".into(),
                    "password-cleanup".into(),
                ),
                CredentialType::Password,
                "old-password",
                None,
                context(),
            )
            .await
            .unwrap();
        let sid = ulid::Ulid::generate().to_string();
        seed_session(&user.id, &sid, None).await;
        db.change_password(
            &user.id,
            "new-password",
            TrustedAuditContext::application(
                ::db::ent::TrustedAuditActor::user(&user.id),
                TrustedAuditRequest::from_http(
                    ulid::Ulid::generate().to_string(),
                    None,
                    None,
                    None,
                ),
            ),
        )
        .await
        .unwrap();
        let id = db
            .store_cleanup_ids("user", &user.id)
            .await
            .unwrap()
            .pop()
            .unwrap();
        let claim = db.claim_store_cleanup(Some(&id)).await.unwrap().unwrap();
        finish_claim(
            claim,
            Err(store::StoreError::BackendUnavailable("unavailable".into()).into()),
        )
        .await
        .unwrap_err();
        // Reopening models the worker's new SQL connection after process loss;
        // the repository's process-exit test separately proves on-disk recovery.
        drop(db);
        let db = ::db::service::init(&url).await.unwrap();
        let claim = db.claim_store_cleanup(Some(&id)).await.unwrap().unwrap();
        with_test_service(db.clone(), run_claim(claim))
            .await
            .unwrap();
        assert!(registry::load_active_session(&sid).await.unwrap().is_none());
        assert!(
            db.store_cleanup_ids("user", &user.id)
                .await
                .unwrap()
                .is_empty()
        );
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(all(feature = "memory", feature = "sqlite"))]
async fn assert_metrics(pending: u64) {
    use opentelemetry_sdk::{
        error::OTelSdkResult,
        metrics::{
            SdkMeterProvider, Temporality,
            data::{AggregatedMetrics, MetricData, ResourceMetrics},
            exporter::PushMetricExporter,
        },
    };
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };
    #[derive(Debug, Clone, Default)]
    struct Capture(Arc<Mutex<Vec<(String, f64)>>>);
    impl PushMetricExporter for Capture {
        async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
            for scope in metrics.scope_metrics() {
                for metric in scope.metrics() {
                    let value = match metric.data() {
                        AggregatedMetrics::U64(MetricData::Gauge(data)) => {
                            data.data_points().next().map(|point| point.value() as f64)
                        }
                        AggregatedMetrics::F64(MetricData::Gauge(data)) => {
                            data.data_points().next().map(|point| point.value())
                        }
                        _ => None,
                    };
                    if let Some(value) = value {
                        self.0.lock().unwrap().push((metric.name().into(), value));
                    }
                }
            }
            Ok(())
        }
        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }
        fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
            Ok(())
        }
        fn temporality(&self) -> Temporality {
            Temporality::Cumulative
        }
    }
    let capture = Capture::default();
    let provider = SdkMeterProvider::builder()
        .with_periodic_exporter(capture.clone())
        .build();
    opentelemetry::global::set_meter_provider(provider.clone());
    crate::obs::telemetry::register_cleanup_observers();
    provider.force_flush().unwrap();
    let values = capture.0.lock().unwrap();
    assert!(values.iter().any(|(name, value)| name == "stargate.iam.cleanup.pending" && *value == pending as f64));
    assert!(
        values.iter().any(
            |(name, value)| name == "stargate.iam.cleanup.oldest_pending_age" && *value >= 0.0
        )
    );
    drop(values);
    provider.shutdown().unwrap();
}
