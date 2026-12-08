use super::paging::{CursorResponse, SearchQuery};
use super::{
    authorization::{self, Permission},
    extract_json, extract_path, extract_query,
};
use crate::api::admin::take_admin_audit_context;
use crate::err::{ErrorCode, ErrorResponse};
use crate::web::messages::{MessageCode, MessageResponse};
use axum::Json;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use serde::{Deserialize, Serialize};

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceAccountSchema {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub org_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateServiceAccountRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub org_id: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateServiceAccountRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[utoipa::path(
    get,
    path = "/admin/service-accounts",
    tags = ["Admin", "Service Accounts"],
    params(SearchQuery),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "List of service accounts retrieved successfully", body = CursorResponse<ServiceAccountSchema>),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_service_accounts(req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::ServiceAccountsRead)?;
    let query: SearchQuery = extract_query(&req)?;
    let before = query.position()?;
    let rows = crate::data::db::page_service_accounts(&query.page(before.as_ref()))
        .await
        .map_err(ErrorResponse::internal)?;
    Ok(Json(CursorResponse::new(rows, query.limit(), |row| {
        db::ent::ListCursor {
            created_at: row.created_at,
            id: row.id.clone(),
        }
    }))
    .into_response())
}

#[utoipa::path(
    get,
    path = "/admin/service-accounts/{id}",
    tags = ["Admin", "Service Accounts"],
    params(("id" = String, Path, description = "Service Account ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Service account retrieved successfully", body = ServiceAccountSchema),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Service account not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn get_service_account(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::ServiceAccountsRead)?;

    let id: String = extract_path(&mut req).await?;

    let account = crate::data::db::get_service_account_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .ok_or_else(|| {
            ErrorResponse::new(ErrorCode::ServiceAccountNotFound).with_param("id", id.clone())
        })?;

    Ok(Json(account).into_response())
}

#[utoipa::path(
    post,
    path = "/admin/service-accounts",
    tags = ["Admin", "Service Accounts"],
    request_body = CreateServiceAccountRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 201, description = "Service account created successfully", body = ServiceAccountSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn create_service_account(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::ServiceAccountsCreate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let payload: CreateServiceAccountRequest = extract_json(req).await?;

    if payload.name.trim().is_empty() {
        return Err(ErrorResponse::new(ErrorCode::ServiceAccountNameRequired));
    }

    let account = crate::data::db::create_service_account(
        &payload.name,
        payload.description.as_deref(),
        payload.org_id.as_deref(),
        ctx,
    )
    .await
    .map_err(ErrorResponse::internal)?;

    Ok((StatusCode::CREATED, Json(account)).into_response())
}

#[utoipa::path(
    put,
    path = "/admin/service-accounts/{id}",
    tags = ["Admin", "Service Accounts"],
    params(("id" = String, Path, description = "Service Account ID")),
    request_body = UpdateServiceAccountRequest,
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Service account updated successfully", body = ServiceAccountSchema),
        (status = 400, description = "Bad request", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Service account not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn update_service_account(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::ServiceAccountsUpdate)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;
    let payload: UpdateServiceAccountRequest = extract_json(req).await?;

    if payload.name.trim().is_empty() {
        return Err(ErrorResponse::new(ErrorCode::ServiceAccountNameRequired));
    }

    if crate::data::db::get_service_account_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(
            ErrorResponse::new(ErrorCode::ServiceAccountNotFound).with_param("id", id.clone())
        );
    }

    let account = crate::data::db::update_service_account(
        &id,
        &payload.name,
        payload.description.as_deref(),
        ctx,
    )
    .await
    .map_err(ErrorResponse::internal)?;

    Ok(Json(account).into_response())
}

#[utoipa::path(
    delete,
    path = "/admin/service-accounts/{id}",
    tags = ["Admin", "Service Accounts"],
    params(("id" = String, Path, description = "Service Account ID")),
    responses(
        (status = 503, description = "Security state unavailable (`auth.state_unavailable`); retry after 10 seconds", body = ErrorResponse, headers(("Retry-After" = String, description = "10 seconds for auth.state_unavailable"))),
        (status = 200, description = "Service account deleted successfully", body = MessageResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Service account not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    )
)]
pub async fn delete_service_account(mut req: Request) -> Result<Response, ErrorResponse> {
    authorization::require(&req, Permission::ServiceAccountsDelete)?;

    let ctx = take_admin_audit_context(req.extensions_mut())?;
    let id: String = extract_path(&mut req).await?;

    if crate::data::db::get_service_account_by_id(&id)
        .await
        .map_err(ErrorResponse::internal)?
        .is_none()
    {
        return Err(
            ErrorResponse::new(ErrorCode::ServiceAccountNotFound).with_param("id", id.clone())
        );
    }

    crate::data::db::delete_service_account(&id, ctx)
        .await
        .map_err(ErrorResponse::internal)?;
    crate::iam::cleanup::retry_resource("service_account", &id).await?;

    Ok(Json(MessageResponse::new(MessageCode::ServiceAccountDeleted)).into_response())
}
