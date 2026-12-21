use super::*;
use crate::{conf::child_test, iam::pwd::hash};
use opentelemetry_sdk::{
    error::OTelSdkResult,
    metrics::{
        SdkMeterProvider, Temporality,
        data::{AggregatedMetrics, MetricData, ResourceMetrics},
        exporter::PushMetricExporter,
    },
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

const COUNTERS: [&str; 6] = [
    "stargate.limits.store_errors",
    "stargate.config.reloads",
    "stargate.gateway.rejections",
    "stargate.iam.password_hashing.rejections",
    "stargate.audit.relay.errors",
    "stargate.audit.relay.acknowledgements",
];
type Attributes = BTreeMap<String, String>;
type Series = BTreeMap<(String, Attributes), u64>;

#[derive(Clone, Debug, Default)]
struct Capture(Arc<Mutex<Series>>);

impl PushMetricExporter for Capture {
    async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
        let mut series = Series::new();
        for scope in metrics.scope_metrics() {
            for metric in scope.metrics() {
                if !COUNTERS.contains(&metric.name()) {
                    continue;
                }
                let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                    panic!("expected a u64 counter: {}", metric.name());
                };
                assert!(sum.is_monotonic());
                assert_eq!(sum.temporality(), Temporality::Cumulative);
                for point in sum.data_points() {
                    let attributes = point
                        .attributes()
                        .map(|attribute| (attribute.key.to_string(), attribute.value.to_string()))
                        .collect();
                    assert!(
                        series
                            .insert((metric.name().to_owned(), attributes), point.value())
                            .is_none()
                    );
                }
            }
        }
        *self.0.lock().unwrap() = series;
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

fn expected_series(relay: bool, acknowledgements: bool) -> Series {
    let mut series = Series::new();
    let mut add = |name: &str, attributes: &[(&str, &str)]| {
        let attributes = attributes
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        assert!(series.insert((name.to_owned(), attributes), 0).is_none());
    };
    for point in [
        "gateway_ingress",
        "iam_ingress",
        "admin_principal",
        "rate_limit",
        "quota",
    ] {
        for outcome in ["allowed", "denied"] {
            add(
                COUNTERS[0],
                &[("stargate.point", point), ("stargate.outcome", outcome)],
            );
        }
    }
    for kind in ["gateway_config", "policies"] {
        for outcome in [
            "success",
            "error",
            "transport_error",
            "internal_context_error",
            "quota_activation_error",
        ] {
            add(
                COUNTERS[1],
                &[
                    ("stargate.config_kind", kind),
                    ("stargate.outcome", outcome),
                ],
            );
        }
    }
    for kind in ["primary", "replay_memory", "ingress", "signing"] {
        add(COUNTERS[2], &[("stargate.kind", kind)]);
    }
    for operation in ["verify", "hash", "history", "rehash_skipped"] {
        add(COUNTERS[3], &[("stargate.operation", operation)]);
    }
    if relay {
        add(COUNTERS[4], &[("stargate.outcome", "error")]);
        if acknowledgements {
            for outcome in [
                "updated",
                "already_final",
                "unknown_event",
                "unknown_version",
                "invalid",
                "sql_error",
                "deleted",
            ] {
                add(COUNTERS[5], &[("stargate.outcome", outcome)]);
            }
        }
    }
    series
}

#[test]
fn alert_counters_export_zero_before_the_first_increment() {
    const CHILD: &str = "STARGATE_TEST_ALERT_COUNTERS";
    let Ok(mode) = std::env::var(CHILD) else {
        for mode in [
            "disabled",
            "disabled_with_acknowledgements",
            "relay",
            "archive",
        ] {
            let output = child_test::run(
                "obs::telemetry::metrics::startup_tests::alert_counters_export_zero_before_the_first_increment",
                |command| {
                    command
                        .env(CHILD, mode)
                        .env(
                            "AUDIT_RELAY_ENABLED",
                            if mode.starts_with("disabled") {
                                "false"
                            } else {
                                "true"
                            },
                        )
                        .env("PASSWORD_HASH_CONCURRENCY", "1")
                        .env_remove("AUDIT_ACK_STREAM");
                    if matches!(mode, "disabled_with_acknowledgements" | "archive") {
                        command.env("AUDIT_ACK_STREAM", "audit.acks.stargate");
                    }
                },
            );
            assert!(
                output.status.success(),
                "{mode}:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };
    let capture = Capture::default();
    let provider = SdkMeterProvider::builder()
        .with_periodic_exporter(capture.clone())
        .build();
    global::set_meter_provider(provider.clone());
    initialize_alert_counters();
    hash::init();

    // Leave the relay task unpolled: startup metrics require no live SQL/Redis.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    crate::aud::spawn().unwrap();
    let relay = cfg!(all(feature = "postgres", feature = "redis")) && !mode.starts_with("disabled");
    let acknowledgements = mode == "archive";
    let mut expected = expected_series(relay, acknowledgements);
    for _ in 0..2 {
        provider.force_flush().unwrap();
        assert_eq!(*capture.0.lock().unwrap(), expected);
    }

    for &point in LimitPoint::ALL {
        for policy in [OnStoreError::Allow, OnStoreError::Deny] {
            record_limit_store_error(point, policy);
        }
    }
    for kind in [ConfigKind::Gateway, ConfigKind::Policies] {
        for outcome in ConfigReloadOutcome::ALL {
            record_config_reload(kind, outcome);
        }
    }
    for kind in GatewayRejection::ALL {
        record_gateway_rejection(kind);
    }
    #[cfg(all(feature = "postgres", feature = "redis"))]
    if relay {
        record_audit_relay_batch(AuditRelayOutcome::Error, 0, Duration::ZERO);
        if acknowledgements {
            for outcome in crate::aud::AcknowledgementOutcome::ALL {
                record_audit_acknowledgements(outcome, 1);
            }
        }
    }
    // Disabled-relay cases can drive asynchronous password admission failures.
    if !relay {
        runtime.block_on(hash::with_exhausted_budget(async {
            assert!(matches!(
                hash::check_password("password".into(), "hash".into()).await,
                Err(hash::HashError::Overloaded)
            ));
            assert!(matches!(
                hash::hash_password("password".into()).await,
                Err(hash::HashError::Overloaded)
            ));
            assert!(matches!(
                hash::matches_history("password".into(), vec![]).await,
                Err(hash::HashError::Overloaded)
            ));
            assert_eq!(
                hash::try_rehash_password("password".into()).await.unwrap(),
                None
            );
        }));
    }
    for ((name, _), value) in &mut expected {
        if name != COUNTERS[3] || !relay {
            *value = 1;
        }
    }
    provider.force_flush().unwrap();
    assert_eq!(*capture.0.lock().unwrap(), expected);
    provider.shutdown().unwrap();
}
