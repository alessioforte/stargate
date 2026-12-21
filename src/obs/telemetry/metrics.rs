mod labels;
#[cfg(all(feature = "postgres", feature = "redis"))]
pub(crate) use labels::AuditRelayOutcome;
pub(crate) use labels::{ConfigReloadOutcome, GatewayRejection};

use super::INSTRUMENTATION_NAME;
use crate::gate::limits::LimitPoint;
use db::ent::ConfigKind;
use gate::cfg::OnStoreError;
use once_cell::sync::Lazy;
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Histogram},
};
use std::time::Duration;

// OpenTelemetry HTTP semantic conventions v1.45.0, http.server.request.duration.
pub(super) const HTTP_DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];
const REQUEST_DURATION_BUCKETS: &[f64] = &[
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
];
const TRANSFER_DURATION_BUCKETS: &[f64] = &[
    0.01, 0.1, 0.5, 1.0, 5.0, 10.0, 30.0, 60.0, 300.0, 900.0, 3600.0,
];
const SIGNING_DURATION_BUCKETS: &[f64] = &[
    0.000001, 0.000005, 0.00001, 0.000025, 0.00005, 0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005,
    0.01, 0.025, 0.05, 0.1, 0.25, 1.0,
];
const QUEUE_DURATION_BUCKETS: &[f64] = &[
    0.00001, 0.00005, 0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 2.5, 5.0,
];
const COMMAND_COUNT_BUCKETS: &[f64] = &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 16.0, 32.0];

struct Metrics {
    http_server_duration: Histogram<f64>,
    gateway_requests: Counter<u64>,
    gateway_grpc_responses: Counter<u64>,
    gateway_duration: Histogram<f64>,
    gateway_transfer_duration: Histogram<f64>,
    gateway_upstream_requests: Counter<u64>,
    gateway_upstream_duration: Histogram<f64>,
    gateway_failovers: Counter<u64>,
    gateway_mirrors: Counter<u64>,
    gateway_response_disposals: Counter<u64>,
    gateway_response_disposal_bytes: Histogram<u64>,
    gateway_response_disposal_duration: Histogram<f64>,
    gateway_replay_bytes: Histogram<u64>,
    gateway_resources: opentelemetry::metrics::UpDownCounter<i64>,
    gateway_rejections: Counter<u64>,
    gateway_timeouts: Counter<u64>,
    gateway_policy_decisions: Counter<u64>,
    gateway_propagation_drafts: Counter<u64>,
    gateway_internal_context_issues: Counter<u64>,
    gateway_internal_context_signing_duration: Histogram<f64>,
    gateway_internal_context_queue_duration: Histogram<f64>,
    gateway_internal_context_token_size: Histogram<u64>,
    // The audit relay only runs in cluster deployments (postgres + redis).
    #[cfg(all(feature = "postgres", feature = "redis"))]
    audit_relay_records: Counter<u64>,
    #[cfg(all(feature = "postgres", feature = "redis"))]
    audit_relay_duration: Histogram<f64>,
    #[cfg(all(feature = "postgres", feature = "redis"))]
    audit_relay_errors: Counter<u64>,
    #[cfg(all(feature = "postgres", feature = "redis"))]
    audit_outbox_pruned: Counter<u64>,
    #[cfg(all(feature = "postgres", feature = "redis"))]
    audit_republished: Counter<u64>,
    #[cfg(all(feature = "postgres", feature = "redis"))]
    audit_acknowledgements: Counter<u64>,
    config_reloads: Counter<u64>,
    limit_store_errors: Counter<u64>,
    store_commands: Counter<u64>,
    store_commands_per_request: Histogram<u64>,
}

static METRICS: Lazy<Metrics> = Lazy::new(|| {
    let meter = global::meter(INSTRUMENTATION_NAME);
    Metrics {
        http_server_duration: meter
            .f64_histogram("http.server.request.duration")
            .with_description("Inbound HTTP request duration")
            .with_unit("s")
            .with_boundaries(HTTP_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_requests: meter
            .u64_counter("stargate.gateway.requests")
            .with_description("Requests handled by the gateway fallback")
            .build(),
        gateway_grpc_responses: meter
            .u64_counter("stargate.gateway.grpc.responses")
            .with_description("Completed gRPC responses by router, service, and gRPC status")
            .build(),
        gateway_duration: meter
            .f64_histogram("stargate.gateway.duration")
            .with_description("Gateway request duration through response headers")
            .with_unit("s")
            .with_boundaries(REQUEST_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_transfer_duration: meter
            .f64_histogram("stargate.gateway.transfer.duration")
            .with_description("Gateway upload, downstream body, or WebSocket lifetime")
            .with_unit("s")
            .with_boundaries(TRANSFER_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_upstream_requests: meter
            .u64_counter("stargate.gateway.upstream.requests")
            .with_description("Gateway upstream or direct-response attempts")
            .build(),
        gateway_upstream_duration: meter
            .f64_histogram("stargate.gateway.upstream.duration")
            .with_description(
                "Gateway upstream or direct-response attempt through response headers",
            )
            .with_unit("s")
            .with_boundaries(REQUEST_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_failovers: meter
            .u64_counter("stargate.gateway.failovers")
            .with_description("Gateway failover attempts")
            .build(),
        gateway_mirrors: meter
            .u64_counter("stargate.gateway.mirrors")
            .with_description("Gateway mirror dispatches and completed outcomes")
            .build(),
        gateway_response_disposals: meter
            .u64_counter("stargate.gateway.response.disposals")
            .with_description("Discarded gateway response body outcomes")
            .build(),
        gateway_response_disposal_bytes: meter
            .u64_histogram("stargate.gateway.response.disposal.bytes")
            .with_description("Response data bytes observed during bounded disposal")
            .with_unit("By")
            .build(),
        gateway_response_disposal_duration: meter
            .f64_histogram("stargate.gateway.response.disposal.duration")
            .with_description("Discarded response body disposal duration")
            .with_unit("s")
            .with_boundaries(REQUEST_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_resources: meter
            .i64_up_down_counter("stargate.gateway.resources.active")
            .with_description(
                "Active primary requests, mirror tasks, and reserved replay bytes (kind)",
            )
            .build(),
        gateway_rejections: meter.u64_counter("stargate.gateway.rejections").build(),
        gateway_timeouts: meter.u64_counter("stargate.gateway.timeouts").build(),
        gateway_replay_bytes: meter
            .u64_histogram("stargate.gateway.replay.bytes")
            .with_description("Gateway replay-buffered request body size")
            .with_unit("By")
            .build(),
        gateway_policy_decisions: meter
            .u64_counter("stargate.gateway.policy.decisions")
            .with_description("Gateway policy decisions")
            .build(),
        gateway_propagation_drafts: meter
            .u64_counter("stargate.gateway.propagation.drafts")
            .with_description("Trusted internal-context draft construction outcomes")
            .build(),
        gateway_internal_context_issues: meter
            .u64_counter("stargate.gateway.internal_context.issues")
            .with_description("Internal-context issuance outcomes")
            .build(),
        gateway_internal_context_signing_duration: meter
            .f64_histogram("stargate.gateway.internal_context.signing.duration")
            .with_description("Internal-context RS256 signing duration")
            .with_unit("s")
            .with_boundaries(SIGNING_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_internal_context_queue_duration: meter
            .f64_histogram("stargate.gateway.internal_context.queue.duration")
            .with_description("Internal-context signing queue wait")
            .with_unit("s")
            .with_boundaries(QUEUE_DURATION_BUCKETS.to_vec())
            .build(),
        gateway_internal_context_token_size: meter
            .u64_histogram("stargate.gateway.internal_context.token.size")
            .with_description("Issued compact internal-context token size")
            .with_unit("By")
            .build(),
        #[cfg(all(feature = "postgres", feature = "redis"))]
        audit_relay_records: meter
            .u64_counter("stargate.audit.relay.records")
            .with_description("Audit outbox records relayed")
            .build(),
        #[cfg(all(feature = "postgres", feature = "redis"))]
        audit_relay_duration: meter
            .f64_histogram("stargate.audit.relay.duration")
            .with_description("Audit relay batch duration")
            .with_unit("s")
            .with_boundaries(REQUEST_DURATION_BUCKETS.to_vec())
            .build(),
        #[cfg(all(feature = "postgres", feature = "redis"))]
        audit_relay_errors: meter
            .u64_counter("stargate.audit.relay.errors")
            .with_description("Audit relay batch failures")
            .build(),
        #[cfg(all(feature = "postgres", feature = "redis"))]
        audit_outbox_pruned: meter
            .u64_counter("stargate.audit.outbox.pruned")
            .with_description("Published audit outbox rows removed by retention")
            .build(),
        #[cfg(all(feature = "postgres", feature = "redis"))]
        audit_republished: meter
            .u64_counter("stargate.audit.relay.republished")
            .with_description("Audit outbox records automatically republished after SQL commit")
            .build(),
        #[cfg(all(feature = "postgres", feature = "redis"))]
        audit_acknowledgements: meter
            .u64_counter("stargate.audit.relay.acknowledgements")
            .with_description("Archive acknowledgements read, including redeliveries")
            .build(),
        limit_store_errors: meter
            .u64_counter("stargate.limits.store_errors")
            .with_description("Traffic limit store errors by application point and outcome")
            .build(),
        config_reloads: meter
            .u64_counter("stargate.config.reloads")
            .with_description("Gateway config or policy reload outcomes")
            .build(),
        store_commands: meter
            .u64_counter("stargate.store.redis.commands")
            .with_description("Redis commands issued while handling gateway requests, by path")
            .build(),
        store_commands_per_request: meter
            .u64_histogram("stargate.store.redis.commands_per_request")
            .with_description("Redis commands issued by one gateway request, by path")
            .with_boundaries(COMMAND_COUNT_BUCKETS.to_vec())
            .build(),
    }
});

pub(super) fn initialize_alert_counters() {
    for &point in LimitPoint::ALL {
        for policy in [OnStoreError::Allow, OnStoreError::Deny] {
            METRICS
                .limit_store_errors
                .add(0, &limit_store_error_attributes(point, policy));
        }
    }
    for kind in [ConfigKind::Gateway, ConfigKind::Policies] {
        for outcome in ConfigReloadOutcome::ALL {
            METRICS
                .config_reloads
                .add(0, &config_reload_attributes(kind, outcome));
        }
    }
    for kind in GatewayRejection::ALL {
        METRICS
            .gateway_rejections
            .add(0, &[KeyValue::new("stargate.kind", kind.as_str())]);
    }
}

/// Called only when the relay starts, after its configuration is validated.
#[cfg(all(feature = "postgres", feature = "redis"))]
pub(crate) fn initialize_audit_counters(acknowledgements: bool) {
    METRICS.audit_relay_errors.add(
        0,
        &[KeyValue::new(
            "stargate.outcome",
            AuditRelayOutcome::Error.as_str(),
        )],
    );
    if acknowledgements {
        for outcome in crate::aud::AcknowledgementOutcome::ALL {
            record_audit_acknowledgements(outcome, 0);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum HttpRequestKind {
    Iam,
    Gateway,
}

impl HttpRequestKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Iam => "iam",
            Self::Gateway => "gateway",
        }
    }
}

/// In-process response marker; never serialized or sent as an HTTP header.
#[derive(Clone, Copy)]
pub(crate) struct GatewayResponse;

pub fn record_http_server_request(
    kind: HttpRequestKind,
    request: &super::HttpRequestTelemetry,
    status: u16,
    scheme: &'static str,
    elapsed: Duration,
) {
    METRICS.http_server_duration.record(
        elapsed.as_secs_f64(),
        &request.metric_attributes(kind, status, scheme),
    );
}

pub fn record_gateway_request(router: &str, service: &str, status: u16, elapsed: Duration) {
    let attrs = [
        KeyValue::new("stargate.router", router.to_string()),
        KeyValue::new("stargate.service", service.to_string()),
        KeyValue::new("http.response.status_code", i64::from(status)),
    ];
    METRICS.gateway_requests.add(1, &attrs);
    METRICS
        .gateway_duration
        .record(elapsed.as_secs_f64(), &attrs);
}

// Stable gRPC semantic conventions v1.45.0: rpc.status_code is the
// canonical string representation, rather than the wire-format numeric code.
fn grpc_status_name(status: u8) -> &'static str {
    match status {
        0 => "OK",
        1 => "CANCELLED",
        2 => "UNKNOWN",
        3 => "INVALID_ARGUMENT",
        4 => "DEADLINE_EXCEEDED",
        5 => "NOT_FOUND",
        6 => "ALREADY_EXISTS",
        7 => "PERMISSION_DENIED",
        8 => "RESOURCE_EXHAUSTED",
        9 => "FAILED_PRECONDITION",
        10 => "ABORTED",
        11 => "OUT_OF_RANGE",
        12 => "UNIMPLEMENTED",
        13 => "INTERNAL",
        14 => "UNAVAILABLE",
        15 => "DATA_LOSS",
        16 => "UNAUTHENTICATED",
        _ => "UNKNOWN",
    }
}

pub fn record_gateway_grpc_response(router: &str, service: &str, status: u8) {
    METRICS.gateway_grpc_responses.add(
        1,
        &[
            KeyValue::new("stargate.router", router.to_string()),
            KeyValue::new("stargate.service", service.to_string()),
            KeyValue::new("rpc.status_code", grpc_status_name(status)),
        ],
    );
}

pub fn record_gateway_upstream_attempt(
    service: &str,
    target_kind: &str,
    protocol: &str,
    status: Option<u16>,
    outcome: &str,
    elapsed: Duration,
) {
    let attrs = [
        KeyValue::new("stargate.service", service.to_string()),
        KeyValue::new("stargate.target_kind", target_kind.to_string()),
        KeyValue::new("network.protocol.name", protocol.to_string()),
        KeyValue::new(
            "http.response.status_code",
            status.map(i64::from).unwrap_or(0),
        ),
        KeyValue::new("stargate.outcome", outcome.to_string()),
    ];
    METRICS.gateway_upstream_requests.add(1, &attrs);
    METRICS
        .gateway_upstream_duration
        .record(elapsed.as_secs_f64(), &attrs);
}

pub fn record_gateway_failover(reason: &str, status: Option<u16>) {
    METRICS.gateway_failovers.add(
        1,
        &[
            KeyValue::new("stargate.reason", reason.to_string()),
            KeyValue::new(
                "http.response.status_code",
                status.map(i64::from).unwrap_or(0),
            ),
        ],
    );
}

pub fn record_gateway_mirror(outcome: &str) {
    METRICS
        .gateway_mirrors
        .add(1, &[KeyValue::new("stargate.outcome", outcome.to_string())]);
}

pub fn record_gateway_response_disposal(
    kind: &'static str,
    outcome: &'static str,
    bytes: usize,
    elapsed: Duration,
) {
    let attrs = [
        KeyValue::new("stargate.disposal.kind", kind),
        KeyValue::new("stargate.outcome", outcome),
    ];
    METRICS.gateway_response_disposals.add(1, &attrs);
    METRICS
        .gateway_response_disposal_bytes
        .record(bytes as u64, &attrs);
    METRICS
        .gateway_response_disposal_duration
        .record(elapsed.as_secs_f64(), &attrs);
}

pub fn record_gateway_replay_bytes(bytes: usize) {
    METRICS.gateway_replay_bytes.record(bytes as u64, &[]);
}

pub fn record_gateway_policy(kind: &str, outcome: &str) {
    METRICS.gateway_policy_decisions.add(
        1,
        &[
            KeyValue::new("stargate.policy_kind", kind.to_string()),
            KeyValue::new("stargate.outcome", outcome.to_string()),
        ],
    );
}

pub fn record_propagation_draft(outcome: &'static str, kind: &'static str) {
    METRICS.gateway_propagation_drafts.add(
        1,
        &[
            KeyValue::new("stargate.outcome", outcome),
            KeyValue::new("stargate.kind", kind),
        ],
    );
}

pub fn record_internal_context_queue(
    service: &str,
    dispatch_kind: &'static str,
    elapsed: Duration,
) {
    METRICS.gateway_internal_context_queue_duration.record(
        elapsed.as_secs_f64(),
        &[
            KeyValue::new("stargate.service", service.to_owned()),
            KeyValue::new("stargate.dispatch.kind", dispatch_kind),
        ],
    );
}

pub fn record_internal_context_issue(
    service: &str,
    dispatch_kind: &'static str,
    outcome: &'static str,
    reason: &'static str,
    signing_elapsed: Option<Duration>,
    token_bytes: Option<usize>,
) {
    let attrs = [
        KeyValue::new("stargate.service", service.to_owned()),
        KeyValue::new("stargate.dispatch.kind", dispatch_kind),
        KeyValue::new("stargate.outcome", outcome),
        KeyValue::new("stargate.reason", reason),
    ];
    METRICS.gateway_internal_context_issues.add(1, &attrs);
    if let Some(elapsed) = signing_elapsed {
        METRICS
            .gateway_internal_context_signing_duration
            .record(elapsed.as_secs_f64(), &attrs);
    }
    if let Some(bytes) = token_bytes {
        METRICS
            .gateway_internal_context_token_size
            .record(bytes as u64, &attrs);
    }
}

#[cfg(all(feature = "postgres", feature = "redis"))]
pub fn record_audit_relay_batch(outcome: AuditRelayOutcome, records: usize, elapsed: Duration) {
    let attrs = [KeyValue::new("stargate.outcome", outcome.as_str())];
    METRICS.audit_relay_records.add(records as u64, &attrs);
    METRICS
        .audit_relay_duration
        .record(elapsed.as_secs_f64(), &attrs);
    if matches!(outcome, AuditRelayOutcome::Error) {
        METRICS.audit_relay_errors.add(1, &attrs);
    }
}

fn config_reload_attributes(kind: ConfigKind, outcome: ConfigReloadOutcome) -> [KeyValue; 2] {
    let kind = match kind {
        ConfigKind::Gateway => "gateway_config",
        ConfigKind::Policies => "policies",
    };
    [
        KeyValue::new("stargate.config_kind", kind),
        KeyValue::new("stargate.outcome", outcome.as_str()),
    ]
}

pub fn record_config_reload(kind: ConfigKind, outcome: ConfigReloadOutcome) {
    METRICS
        .config_reloads
        .add(1, &config_reload_attributes(kind, outcome));
}

pub fn record_gateway_resource(kind: &'static str, delta: i64) {
    METRICS
        .gateway_resources
        .add(delta, &[KeyValue::new("stargate.kind", kind)]);
}
pub fn record_gateway_rejection(kind: GatewayRejection) {
    METRICS
        .gateway_rejections
        .add(1, &[KeyValue::new("stargate.kind", kind.as_str())]);
}
pub fn record_gateway_timeout(phase: &'static str) {
    METRICS
        .gateway_timeouts
        .add(1, &[KeyValue::new("stargate.phase", phase)]);
}

pub fn record_gateway_transfer(phase: &'static str, outcome: &'static str, elapsed: Duration) {
    METRICS.gateway_transfer_duration.record(
        elapsed.as_secs_f64(),
        &[
            KeyValue::new("stargate.phase", phase),
            KeyValue::new("stargate.outcome", outcome),
        ],
    );
}

pub(crate) fn limit_store_error_outcome(policy: OnStoreError) -> &'static str {
    match policy {
        OnStoreError::Allow => "allowed",
        OnStoreError::Deny => "denied",
    }
}

fn limit_store_error_attributes(point: LimitPoint, policy: OnStoreError) -> [KeyValue; 2] {
    [
        KeyValue::new("stargate.point", point.name()),
        KeyValue::new("stargate.outcome", limit_store_error_outcome(policy)),
    ]
}

pub fn record_limit_store_error(point: LimitPoint, policy: OnStoreError) {
    METRICS
        .limit_store_errors
        .add(1, &limit_store_error_attributes(point, policy));
}

/// The pipeline path a gateway request's backend work belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorePath {
    Anonymous,
    ApiKey,
    Session,
    Oauth,
    RateLimit,
    Quota,
}

impl StorePath {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Anonymous => "anonymous",
            Self::ApiKey => "api_key",
            Self::Session => "session",
            Self::Oauth => "oauth",
            Self::RateLimit => "rate_limit",
            Self::Quota => "quota",
        }
    }
}

/// Report the Redis commands one gateway request issued on `path`.
pub fn record_store_commands(path: StorePath, commands: u32) {
    let attrs = [KeyValue::new("stargate.path", path.as_str())];
    METRICS.store_commands.add(u64::from(commands), &attrs);
    METRICS
        .store_commands_per_request
        .record(u64::from(commands), &attrs);
}

#[cfg(all(feature = "postgres", feature = "redis"))]
pub fn register_audit_observers() {
    let meter = global::meter(INSTRUMENTATION_NAME);
    meter
        .u64_observable_gauge("stargate.audit.outbox.pending")
        .with_callback(|observer| {
            observer.observe(crate::aud::status().pending_events, &[]);
        })
        .build();
    meter
        .f64_observable_gauge("stargate.audit.outbox.oldest_pending_age")
        .with_unit("s")
        .with_callback(|observer| {
            observer.observe(crate::aud::status().oldest_pending_age_secs, &[]);
        })
        .build();
    meter
        .u64_observable_gauge("stargate.audit.outbox.unarchived")
        .with_callback(|observer| {
            if let Some(value) = crate::aud::status().unarchived_events {
                observer.observe(value, &[]);
            }
        })
        .build();
    meter
        .u64_observable_gauge("stargate.audit.outbox.dead_lettered")
        .with_callback(|observer| {
            if let Some(value) = crate::aud::status().dead_lettered_events {
                observer.observe(value, &[]);
            }
        })
        .build();
    meter
        .u64_observable_gauge("stargate.audit.outbox.attempts_exhausted")
        .with_callback(|observer| {
            if let Some(value) = crate::aud::status().exhausted_events {
                observer.observe(value, &[]);
            }
        })
        .build();
    meter
        .f64_observable_gauge("stargate.audit.outbox.oldest_unarchived_age")
        .with_unit("s")
        .with_callback(|observer| {
            if let Some(value) = crate::aud::status().oldest_unarchived_age_secs {
                observer.observe(value, &[]);
            }
        })
        .build();
    meter
        .u64_observable_gauge("stargate.audit.stream.length")
        .with_callback(|observer| {
            if let Some(length) = crate::aud::status().stream_length {
                observer.observe(length, &[]);
            }
        })
        .build();
    meter
        .f64_observable_gauge("stargate.audit.stream.oldest_unconfirmed_age")
        .with_unit("s")
        .with_callback(|observer| {
            if let Some(age) = crate::aud::status().oldest_unconfirmed_age_secs {
                observer.observe(age, &[]);
            }
        })
        .build();
    meter
        .u64_observable_gauge("stargate.audit.relay.paused")
        .with_callback(|observer| {
            let status = crate::aud::status();
            // Publish zeros for both bounded reasons so old series clear on recovery.
            for reason in ["consumer_backlog", "group_missing"] {
                observer.observe(
                    u64::from(
                        status.relay == "paused"
                            && status
                                .pause_reason
                                .is_some_and(|current| current.as_str() == reason),
                    ),
                    &[KeyValue::new("stargate.reason", reason)],
                );
            }
        })
        .build();
}

#[cfg(all(feature = "postgres", feature = "redis"))]
pub fn record_audit_outbox_pruned(count: u64) {
    METRICS.audit_outbox_pruned.add(count, &[]);
}

#[cfg(all(feature = "postgres", feature = "redis"))]
pub fn record_audit_republished(count: usize) {
    METRICS.audit_republished.add(count as u64, &[]);
}

/// The caller supplies only the exhaustive archive-reader classifications.
#[cfg(all(feature = "postgres", feature = "redis"))]
pub fn record_audit_acknowledgements(outcome: crate::aud::AcknowledgementOutcome, count: u64) {
    METRICS.audit_acknowledgements.add(
        count,
        &[KeyValue::new("stargate.outcome", outcome.as_str())],
    );
}

/// Cached SQL diagnostics keep exporter callbacks free of I/O.
pub(crate) fn register_cleanup_observers() {
    let meter = global::meter(INSTRUMENTATION_NAME);
    meter
        .u64_observable_gauge("stargate.iam.cleanup.pending")
        .with_callback(|observer| {
            let sample = crate::iam::cleanup::status();
            if sample.available {
                observer.observe(sample.pending, &[]);
            }
        })
        .build();
    meter
        .f64_observable_gauge("stargate.iam.cleanup.oldest_pending_age")
        .with_unit("s")
        .with_callback(|observer| {
            let sample = crate::iam::cleanup::status();
            if sample.available {
                observer.observe(sample.oldest_pending_age_secs, &[]);
            }
        })
        .build();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_command_paths_keep_the_documented_bounded_labels() {
        for (path, label) in [
            (StorePath::Anonymous, "anonymous"),
            (StorePath::ApiKey, "api_key"),
            (StorePath::Session, "session"),
            (StorePath::Oauth, "oauth"),
            (StorePath::RateLimit, "rate_limit"),
            (StorePath::Quota, "quota"),
        ] {
            assert_eq!(path.as_str(), label);
        }
    }
}

#[cfg(test)]
mod startup_tests;
