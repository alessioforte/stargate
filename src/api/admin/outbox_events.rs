use super::{
    authorization::{self, Permission},
    extract_path, extract_query,
    paging::validate_id,
};
use crate::err::{ErrorCode, ErrorResponse};
use axum::Json;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use db::ent::{ArchiveOutcome, OutboxEventFilter, OutboxEventRow, OutboxStatus};
use serde::{Deserialize, Serialize};

const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 100;

/// Delivery state derived from publication and the archive outcome.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutboxEventStatus {
    /// Not yet sent to the raw stream.
    Pending,
    /// Sent, awaiting an archive outcome.
    Published,
    /// Stored by the archive, or already present there.
    Archived,
    /// Rejected by the archive; never sent again automatically.
    DeadLettered,
}

impl From<OutboxEventStatus> for OutboxStatus {
    fn from(status: OutboxEventStatus) -> Self {
        match status {
            OutboxEventStatus::Pending => Self::Pending,
            OutboxEventStatus::Published => Self::Published,
            OutboxEventStatus::Archived => Self::Archived,
            OutboxEventStatus::DeadLettered => Self::DeadLettered,
        }
    }
}

impl From<OutboxStatus> for OutboxEventStatus {
    fn from(status: OutboxStatus) -> Self {
        match status {
            OutboxStatus::Pending => Self::Pending,
            OutboxStatus::Published => Self::Published,
            OutboxStatus::Archived => Self::Archived,
            OutboxStatus::DeadLettered => Self::DeadLettered,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutboxArchiveOutcome {
    Stored,
    Duplicate,
    DeadLettered,
}

impl From<ArchiveOutcome> for OutboxArchiveOutcome {
    fn from(outcome: ArchiveOutcome) -> Self {
        match outcome {
            ArchiveOutcome::Stored => Self::Stored,
            ArchiveOutcome::Duplicate => Self::Duplicate,
            ArchiveOutcome::DeadLettered => Self::DeadLettered,
        }
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ListOutboxEventsQuery {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub operation_id: Option<String>,
    #[serde(default)]
    pub status: Option<OutboxEventStatus>,
}

impl ListOutboxEventsQuery {
    fn into_filter(self) -> Result<OutboxEventFilter, ErrorResponse> {
        validate_id(self.event_id.as_deref(), "eventId")?;
        validate_id(self.operation_id.as_deref(), "operationId")?;
        Ok(OutboxEventFilter {
            event_id: self.event_id.map(|id| id.trim().to_owned()),
            operation_id: self.operation_id.map(|id| id.trim().to_owned()),
            status: self.status.map(OutboxStatus::from),
        })
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEventSchema {
    pub event_id: String,
    pub payload: serde_json::Value,
    pub seq: i64,
    pub operation_id: Option<String>,
    pub status: OutboxEventStatus,
    pub created_at: String,
    /// Latest send to the raw stream.
    pub published_at: Option<String>,
    /// Total sends, recorded only while archive acknowledgements are enabled;
    /// absent when none is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publish_attempts: Option<i32>,
    /// Earliest time the relay may send the event again without an archive outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_publish_at: Option<String>,
    /// Outcome reported by the archive; absent until it acknowledges the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_outcome: Option<OutboxArchiveOutcome>,
    /// Rejection code reported with `dead_lettered`, kept as received, including
    /// codes this version does not define.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_reason: Option<String>,
    /// Time the archive reported its outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acknowledged_at: Option<String>,
}

impl TryFrom<OutboxEventRow> for OutboxEventSchema {
    type Error = serde_json::Error;

    fn try_from(row: OutboxEventRow) -> Result<Self, Self::Error> {
        let payload = serde_json::from_str(&row.payload)?;
        let status = row.status().into();

        Ok(Self {
            event_id: row.event_id,
            payload,
            seq: row.seq,
            operation_id: row.operation_id,
            status,
            created_at: row.created_at.to_string(),
            published_at: row.published_at.map(|value| value.to_string()),
            publish_attempts: (row.publish_attempts > 0).then_some(row.publish_attempts),
            next_publish_at: row.next_publish_at.map(|value| value.to_string()),
            archive_outcome: row.ack_outcome.map(OutboxArchiveOutcome::from),
            archive_reason: row.ack_reason,
            acknowledged_at: row.acked_at.map(|value| value.to_string()),
        })
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PaginatedOutboxEventsResponse {
    pub data: Vec<OutboxEventSchema>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[utoipa::path(
    get,
    path = "/admin/outbox-events",
    tags = ["Admin", "Audit Outbox"],
    summary = "Query audit outbox events",
    description = "Returns audit outbox rows without claiming, locking, publishing, or otherwise changing them. Requires super_admin.",
    params(ListOutboxEventsQuery),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Outbox events retrieved successfully", body = PaginatedOutboxEventsResponse),
        (status = 400, description = "Invalid query. If `eventId` or `operationId` is empty or contains NUL, `request.invalid` names the parameter in `params.field`.", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_outbox_events(req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::AuditRead)?;

    let query: ListOutboxEventsQuery = extract_query(&req)?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);
    let filter = query.into_filter()?;

    let rows = crate::data::db::query_outbox_events(&filter, limit, offset)
        .await
        .map_err(ErrorResponse::internal)?;
    let total = crate::data::db::count_outbox_events(&filter)
        .await
        .map_err(ErrorResponse::internal)?;
    let data = rows
        .into_iter()
        .map(OutboxEventSchema::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(ErrorResponse::internal)?;

    Ok(Json(PaginatedOutboxEventsResponse {
        data,
        total,
        limit,
        offset,
    })
    .into_response())
}

#[utoipa::path(
    get,
    path = "/admin/outbox-events/{event_id}",
    tags = ["Admin", "Audit Outbox"],
    summary = "Get an audit outbox event",
    description = "Returns one audit outbox row without changing its delivery state. Requires super_admin.",
    params(("event_id" = String, Path, description = "Audit event ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Outbox event retrieved successfully", body = OutboxEventSchema),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Outbox event not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_outbox_event(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::AuditRead)?;

    let event_id: String = extract_path(&mut req).await?;
    let row = crate::data::db::get_outbox_event_by_id(&event_id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| {
            ErrorResponse::new(ErrorCode::OutboxEventNotFound).with_param("id", event_id.clone())
        })?;
    let response = OutboxEventSchema::try_from(row).map_err(ErrorResponse::internal)?;

    Ok(Json(response).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// The keys every row reported before archive acknowledgements existed.
    const UNACKNOWLEDGED_KEYS: [&str; 7] = [
        "createdAt",
        "eventId",
        "operationId",
        "payload",
        "publishedAt",
        "seq",
        "status",
    ];

    fn keys(json: &Value) -> Vec<&str> {
        let mut keys: Vec<_> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys
    }

    fn row(published: bool) -> OutboxEventRow {
        OutboxEventRow {
            event_id: "01JZ0000000000000000000001".to_string(),
            payload: r#"{"event_id":"01JZ0000000000000000000001"}"#.to_string(),
            seq: 42,
            operation_id: None,
            created_at: "2026-07-23T12:00:00Z".parse().expect("test timestamp"),
            published_at: published
                .then(|| "2026-07-23T12:00:01Z".parse().expect("test timestamp")),
            ack_outcome: None,
            ack_reason: None,
            acked_at: None,
            publish_attempts: 0,
            next_publish_at: None,
        }
    }

    fn schema(row: OutboxEventRow) -> Value {
        serde_json::to_value(OutboxEventSchema::try_from(row).expect("valid payload"))
            .expect("schema must serialize")
    }

    fn query(uri: &str) -> Result<ListOutboxEventsQuery, ErrorResponse> {
        extract_query(&Request::get(uri).body(axum::body::Body::empty()).unwrap())
    }

    #[test]
    fn list_query_builds_trimmed_filter() {
        let query: ListOutboxEventsQuery = serde_json::from_value(json!({
            "eventId": " 01JZ0000000000000000000001 ",
            "operationId": " operation ",
            "status": "pending"
        }))
        .expect("query must deserialize");

        assert_eq!(
            query.into_filter().unwrap(),
            OutboxEventFilter {
                event_id: Some("01JZ0000000000000000000001".to_string()),
                operation_id: Some("operation".to_string()),
                status: Some(OutboxStatus::Pending),
            }
        );
    }

    #[test]
    fn status_query_selects_each_state_and_rejects_other_values() {
        for (value, status) in [
            ("pending", OutboxStatus::Pending),
            ("published", OutboxStatus::Published),
            ("archived", OutboxStatus::Archived),
            ("dead_lettered", OutboxStatus::DeadLettered),
        ] {
            let filter = query(&format!("/admin/outbox-events?status={value}"))
                .unwrap()
                .into_filter()
                .unwrap();
            assert_eq!(filter.status, Some(status), "{value}");
        }
        for value in ["", "confirmed", "deadLettered", "Archived", "stored"] {
            let error = query(&format!("/admin/outbox-events?status={value}")).unwrap_err();
            assert_eq!(error.code, ErrorCode::RequestInvalidQuery, "{value}");
        }
    }

    #[test]
    fn rows_without_archive_data_keep_their_previous_shape() {
        for (published, status) in [(false, "pending"), (true, "published")] {
            let json = schema(row(published));
            assert_eq!(keys(&json), UNACKNOWLEDGED_KEYS, "{status}");
            assert_eq!(json["status"], status);
            assert_eq!(json["payload"]["event_id"], "01JZ0000000000000000000001");
            assert_eq!(json["seq"], 42);
            assert_eq!(json["operationId"], Value::Null);
            assert_eq!(json["publishedAt"].is_null(), !published);
        }
    }

    #[test]
    fn schema_reports_attempts_outcomes_and_unknown_reasons_verbatim() {
        let mut waiting = row(true);
        waiting.publish_attempts = 2;
        waiting.next_publish_at = Some("2026-07-23T12:30:01Z".parse().unwrap());
        let json = schema(waiting);
        assert_eq!(json["status"], "published");
        assert_eq!(json["publishAttempts"], 2);
        assert_eq!(json["nextPublishAt"], "2026-07-23T12:30:01Z");
        assert!(json.get("archiveOutcome").is_none());

        for (outcome, reason, status) in [
            (ArchiveOutcome::Stored, None, "archived"),
            (ArchiveOutcome::Duplicate, None, "archived"),
            (
                ArchiveOutcome::DeadLettered,
                Some("future_reason"),
                "dead_lettered",
            ),
        ] {
            let mut acknowledged = row(true);
            acknowledged.publish_attempts = 3;
            acknowledged.ack_outcome = Some(outcome);
            acknowledged.ack_reason = reason.map(str::to_owned);
            acknowledged.acked_at = Some("2026-07-23T12:00:05Z".parse().unwrap());
            let json = schema(acknowledged);
            assert_eq!(json["status"], status);
            assert_eq!(
                json["archiveOutcome"],
                serde_json::to_value(OutboxArchiveOutcome::from(outcome)).unwrap()
            );
            assert_eq!(json.get("archiveReason").and_then(Value::as_str), reason);
            assert_eq!(json["acknowledgedAt"], "2026-07-23T12:00:05Z");
            assert_eq!(json["publishAttempts"], 3);
            assert!(json.get("nextPublishAt").is_none());
        }
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn status_filter_lists_and_counts_each_state() {
        use axum::{Extension, Router, body::Body, routing::get};
        use db::ent::{
            ArchiveAcknowledgement, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
        };
        use http::StatusCode;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        crate::data::db::with_test_database(async {
            for name in ["North", "South", "East"] {
                crate::data::db::create_organization(
                    name,
                    None,
                    None,
                    TrustedAuditContext::admin_control_plane(
                        TrustedAdminActor::admin("01JZ000000000000000000000A"),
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
            }
            let ids: Vec<String> =
                crate::data::db::query_outbox_events(&OutboxEventFilter::default(), 100, 0)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.event_id)
                    .collect();
            let (archived, rejected) = (&ids[0], &ids[1]);
            let pending: Vec<&str> = ids[2..].iter().map(String::as_str).collect();
            let acknowledgement =
                |event_id: &str, outcome, reason: Option<&str>| ArchiveAcknowledgement {
                    event_id: event_id.to_owned(),
                    outcome,
                    reason: reason.map(str::to_owned),
                    acked_at: db::Timestamp::now(),
                };
            crate::data::db::service()
                .acknowledge_outbox_events(&[
                    acknowledgement(archived, ArchiveOutcome::Duplicate, None),
                    acknowledgement(
                        rejected,
                        ArchiveOutcome::DeadLettered,
                        Some("future_reason"),
                    ),
                ])
                .await
                .unwrap();

            let router = Router::new()
                .route("/admin/outbox-events", get(get_outbox_events))
                .route("/admin/outbox-events/{event_id}", get(get_outbox_event))
                .layer(Extension(
                    authorization::AdminAuthorization::super_admin_user(
                        "01JZ000000000000000000000A".to_string(),
                        super::super::AdminAuthenticationKind::OAuth,
                        Box::default(),
                    ),
                ));
            let fetch = async |uri: &str, expected: StatusCode| {
                let response = router
                    .clone()
                    .oneshot(http::Request::get(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                let status = response.status();
                let body: Value = serde_json::from_slice(
                    &response.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert_eq!(status, expected, "{uri}: {body}");
                body
            };

            for (status, expected) in [
                ("pending", pending.clone()),
                ("published", vec![]),
                ("archived", vec![archived.as_str()]),
                ("dead_lettered", vec![rejected.as_str()]),
            ] {
                let page = fetch(
                    &format!("/admin/outbox-events?status={status}"),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(page["total"], expected.len(), "{status}");
                let data = page["data"].as_array().unwrap();
                assert_eq!(
                    data.iter()
                        .map(|event| event["eventId"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    expected,
                    "{status}"
                );
                assert!(
                    data.iter().all(|event| event["status"] == status),
                    "{status}"
                );
            }
            let error = fetch(
                "/admin/outbox-events?status=confirmed",
                StatusCode::BAD_REQUEST,
            )
            .await;
            assert_eq!(error["code"], "request.invalid_query");

            let detail = fetch(
                &format!("/admin/outbox-events/{}", pending[0]),
                StatusCode::OK,
            )
            .await;
            assert_eq!(keys(&detail), UNACKNOWLEDGED_KEYS);
            let detail = fetch(&format!("/admin/outbox-events/{rejected}"), StatusCode::OK).await;
            assert_eq!(detail["archiveOutcome"], "dead_lettered");
            assert_eq!(detail["archiveReason"], "future_reason");
            fetch(
                &format!("/admin/outbox-events/{rejected}0"),
                StatusCode::NOT_FOUND,
            )
            .await;
        })
        .await;
    }
}
