use super::{
    authorization::{self, Permission},
    extract_path, extract_query,
    paging::validate_id,
};
use crate::err::{ErrorCode, ErrorResponse};
use axum::Json;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use db::ent::{OutboxEventFilter, OutboxEventRow};
use serde::{Deserialize, Serialize};

const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 100;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutboxEventStatus {
    Pending,
    Published,
}

impl OutboxEventStatus {
    fn filter_status(self) -> db::ent::OutboxStatus {
        match self {
            Self::Pending => db::ent::OutboxStatus::Pending,
            Self::Published => db::ent::OutboxStatus::Published,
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
            status: self.status.map(OutboxEventStatus::filter_status),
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
    pub published_at: Option<String>,
}

impl TryFrom<OutboxEventRow> for OutboxEventSchema {
    type Error = serde_json::Error;

    fn try_from(row: OutboxEventRow) -> Result<Self, Self::Error> {
        let payload = serde_json::from_str(&row.payload)?;
        let status = if row.published_at.is_some() {
            OutboxEventStatus::Published
        } else {
            OutboxEventStatus::Pending
        };

        Ok(Self {
            event_id: row.event_id,
            payload,
            seq: row.seq,
            operation_id: row.operation_id,
            status,
            created_at: row.created_at.to_string(),
            published_at: row.published_at.map(|value| value.to_string()),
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

    #[test]
    fn list_query_builds_trimmed_filter() {
        let query: ListOutboxEventsQuery = serde_json::from_value(serde_json::json!({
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
                status: Some(db::ent::OutboxStatus::Pending),
            }
        );
    }

    #[test]
    fn schema_exposes_payload_as_json_and_delivery_status() {
        let row = OutboxEventRow {
            event_id: "01JZ0000000000000000000001".to_string(),
            payload: r#"{"event_id":"01JZ0000000000000000000001"}"#.to_string(),
            seq: 42,
            operation_id: None,
            created_at: "2026-07-23T12:00:00Z".parse().expect("test timestamp"),
            published_at: None,
            ack_outcome: None,
            ack_reason: None,
            acked_at: None,
            publish_attempts: 0,
            next_publish_at: None,
        };

        let schema = OutboxEventSchema::try_from(row).expect("valid payload");
        let json = serde_json::to_value(schema).expect("schema must serialize");

        assert_eq!(json["payload"]["event_id"], "01JZ0000000000000000000001");
        assert_eq!(json["status"], "pending");
        assert_eq!(json["seq"], 42);
        assert!(json["publishedAt"].is_null());
    }
}
