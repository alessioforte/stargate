use super::{authorization, extract_path, extract_query};
use crate::err::ErrorResponse;
use axum::{
    Json,
    extract::Request,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct CleanupQuery {
    /// Return IDs strictly after this cursor.
    after: Option<String>,
    limit: Option<i64>,
}

/// Payloads contain authentication cache hashes and are deliberately private.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CleanupIntent {
    id: String,
    resource_kind: String,
    resource_id: String,
    created_at: String,
    next_attempt_at: String,
    attempts: i64,
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPage {
    data: Vec<CleanupIntent>,
    next_cursor: Option<String>,
}

#[utoipa::path(
    get, path = "/admin/store-cleanup", tags = ["Admin"],
    summary = "List pending store cleanup intents",
    description = "Requires super_admin. Returns pending revocations in ascending ID order, without private payloads. A nextCursor means another page may exist.",
    params(CleanupQuery),
    responses(
        (status = 200, description = "Pending intents", body = CleanupPage),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "SQL unavailable", body = ErrorResponse),
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`)", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable")))
    )
)]
pub async fn list(req: Request) -> Result<Response, ErrorResponse> {
    authorization::require_super_admin(&req)?;
    let query: CleanupQuery = extract_query(&req)?;
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let rows = crate::data::db::service()
        .pending_store_cleanup(query.after.as_deref(), limit)
        .await
        .map_err(ErrorResponse::internal)?;
    let next_cursor = (rows.len() == limit as usize).then(|| rows.last().unwrap().id.clone());
    let data = rows
        .into_iter()
        .map(|row| CleanupIntent {
            id: row.id,
            resource_kind: row.resource_kind,
            resource_id: row.resource_id,
            created_at: row.created_at.to_rfc3339(),
            next_attempt_at: row.next_attempt_at.to_rfc3339(),
            attempts: row.attempts,
        })
        .collect();
    Ok(Json(CleanupPage { data, next_cursor }).into_response())
}

#[utoipa::path(
    post, path = "/admin/store-cleanup/{id}/retry", tags = ["Admin"],
    summary = "Retry a pending store cleanup intent immediately",
    description = "Requires super_admin. Bypasses backoff. Waits for an existing owner (up to 5 seconds for a PostgreSQL row lock), then returns 204 after successful execution or when the intent is absent or completed. A lock timeout returns 500. Store failures leave it pending with backoff.",
    params(("id" = String, Path, description = "Cleanup intent ID")),
    responses(
        (status = 204, description = "Cleanup completed or intent absent"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal error", body = ErrorResponse),
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`)", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable")))
    )
)]
pub async fn retry(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require_super_admin(&req)?;
    let id: String = extract_path(&mut req).await?;
    crate::iam::cleanup::retry(&id).await?;
    Ok(http::StatusCode::NO_CONTENT.into_response())
}

#[cfg(all(test, feature = "memory", feature = "sqlite"))]
pub(crate) mod tests {
    use super::*;
    use crate::api::admin::{
        AdminPrincipal,
        authorization::{AdminAuthorization, Permission},
    };
    use axum::{
        Router,
        body::Body,
        routing::{get, post},
    };
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn request(uri: &str, method: &str, super_admin: bool) -> Request {
        let mut req = Request::builder()
            .uri(uri)
            .method(method)
            .body(Body::empty())
            .unwrap();
        let mut authorization = AdminAuthorization::admin_key(
            AdminPrincipal::AdminKey {
                key_id: "synthetic-admin-key".into(),
            },
            Permission::ALL.iter().copied().collect(),
        );
        authorization.super_admin = super_admin;
        req.extensions_mut().insert(authorization);
        req
    }

    pub(crate) async fn exercise_pending_and_retry() {
        let app = Router::new()
            .route("/admin/store-cleanup", get(list))
            .route("/admin/store-cleanup/{id}/retry", post(retry));
        for (uri, method) in [
            ("/admin/store-cleanup", "GET"),
            ("/admin/store-cleanup/unknown/retry", "POST"),
        ] {
            assert_eq!(
                app.clone()
                    .oneshot(request(uri, method, false))
                    .await
                    .unwrap()
                    .status(),
                http::StatusCode::FORBIDDEN
            );
        }
        let response = app
            .clone()
            .oneshot(request("/admin/store-cleanup?limit=1", "GET", true))
            .await
            .unwrap();
        assert_eq!(response.status(), http::StatusCode::OK);
        let json: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let id = json["data"][0]["id"].as_str().unwrap();
        assert_eq!(json["data"].as_array().unwrap().len(), 1);
        assert_eq!(json["nextCursor"], id);
        assert!(json["data"][0].get("payload").is_none());
        let response = app
            .clone()
            .oneshot(request(
                &format!("/admin/store-cleanup/{id}/retry"),
                "POST",
                true,
            ))
            .await
            .unwrap();
        // The memory fault is still active; HTTP reports failure and SQL keeps
        // the intent, with another attempt recorded for the worker.
        assert_eq!(response.status(), http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "10");
        let response = app
            .oneshot(request(
                &format!("/admin/store-cleanup?after={id}"),
                "GET",
                true,
            ))
            .await
            .unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(json["data"].as_array().unwrap().len(), 1);
    }
}
