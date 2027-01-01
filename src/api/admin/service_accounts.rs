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
use serde_json::Value;

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceAccountSchema {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub attrs: Value,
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
    #[serde(default)]
    pub attrs: Option<Value>,
    pub org_id: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateServiceAccountRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub attrs: Option<Value>,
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
    let runtime = super::limit_attrs::runtime(&req)?;
    let payload: CreateServiceAccountRequest = extract_json(req).await?;
    if let Some(attrs) = &payload.attrs {
        super::limit_attrs::validate(&runtime.core.limiter, attrs, false)?;
    }

    if payload.name.trim().is_empty() {
        return Err(ErrorResponse::new(ErrorCode::ServiceAccountNameRequired));
    }

    let account = crate::data::db::create_service_account(
        &payload.name,
        payload.description.as_deref(),
        payload.org_id.as_deref(),
        payload.attrs.as_ref(),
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
    let runtime = super::limit_attrs::runtime(&req)?;
    let id: String = extract_path(&mut req).await?;
    let payload: UpdateServiceAccountRequest = extract_json(req).await?;
    if let Some(attrs) = &payload.attrs {
        super::limit_attrs::validate(&runtime.core.limiter, attrs, false)?;
    }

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
        payload.attrs.as_ref(),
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

#[cfg(all(test, feature = "sqlite", feature = "memory"))]
mod tests {
    use super::*;
    use crate::api::admin::authorization::{AdminAuthorization, Permission};
    use crate::api::admin::{AdminAuthenticationKind, AdminPrincipal};
    use crate::data::db::with_test_database;
    use axum::Router;
    use axum::body::Body;
    use axum::routing::get;
    use db::DbStore;
    use db::ent::{TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest};
    use http::Method;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use std::collections::HashSet;
    use tower::ServiceExt;

    const ADMIN_ID: &str = "01JZ000000000000000000000A";

    fn audit_context() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin(ADMIN_ID),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    fn router() -> Router {
        Router::new()
            .route(
                "/admin/service-accounts",
                get(get_service_accounts).post(create_service_account),
            )
            .route(
                "/admin/service-accounts/{id}",
                get(get_service_account).put(update_service_account),
            )
    }

    fn super_admin() -> AdminAuthorization {
        AdminAuthorization::super_admin_user(
            ADMIN_ID.to_string(),
            AdminAuthenticationKind::Session,
            Box::default(),
        )
    }

    fn request(
        authorization: AdminAuthorization,
        method: Method,
        uri: &str,
        body: Value,
    ) -> Request {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        request.extensions_mut().insert(authorization);
        request.extensions_mut().insert(audit_context());
        request
            .extensions_mut()
            .insert(std::sync::Arc::new(crate::gate::test_support::gate(
                gate::cfg::Config::default(),
            )));
        request
    }

    async fn send(method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let response = router()
            .oneshot(request(super_admin(), method, uri, body))
            .await
            .unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn service_account_attrs_are_validated_returned_and_preserved_when_omitted() {
        with_test_database(async {
            for (attrs, field) in [
                (json!({ "rate_limit": "missing" }), "attrs.rate_limit"),
                (json!({ "quota": "missing" }), "attrs.quota"),
                (json!({ "rate_limit": false }), "attrs.rate_limit"),
                (json!({ "quota": 5 }), "attrs.quota"),
            ] {
                let (status, response) = send(
                    Method::POST,
                    "/admin/service-accounts",
                    json!({ "name": "Rejected", "attrs": attrs }),
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
                assert_eq!(response["code"], "request.invalid", "{response}");
                assert_eq!(response["params"]["field"], field, "{response}");
            }
            assert_eq!(
                crate::data::db::page_service_accounts(&db::ent::SearchPage {
                    limit: 100,
                    ..Default::default()
                })
                .await
                .unwrap()
                .len(),
                0,
                "rejected creates must not persist"
            );

            let attrs = json!({ "rate_limit": "default", "marker": "keep" });
            let (status, created) = send(
                Method::POST,
                "/admin/service-accounts",
                json!({ "name": "Catalog Publisher", "attrs": attrs }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["attrs"], attrs);
            let id = created["id"].as_str().unwrap().to_string();

            let (status, fetched) = send(
                Method::GET,
                &format!("/admin/service-accounts/{id}"),
                Value::Null,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{fetched}");
            assert_eq!(fetched["attrs"], attrs);

            let (status, listed) = send(Method::GET, "/admin/service-accounts", Value::Null).await;
            assert_eq!(status, StatusCode::OK, "{listed}");
            assert_eq!(listed["data"][0]["attrs"], attrs);

            let (status, renamed) = send(
                Method::PUT,
                &format!("/admin/service-accounts/{id}"),
                json!({ "name": "Renamed", "description": "changed" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{renamed}");
            assert_eq!(renamed["name"], "Renamed");
            assert_eq!(renamed["attrs"], attrs);

            let (status, invalid) = send(
                Method::PUT,
                &format!("/admin/service-accounts/{id}"),
                json!({ "name": "Renamed", "attrs": { "quota": "missing" } }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
            assert_eq!(invalid["code"], "request.invalid");
            assert_eq!(invalid["params"]["field"], "attrs.quota");
            let (_, still) = send(
                Method::GET,
                &format!("/admin/service-accounts/{id}"),
                Value::Null,
            )
            .await;
            assert_eq!(still["attrs"], attrs);

            let changed = json!({ "rate_limit": "default", "marker": "changed" });
            let (status, updated) = send(
                Method::PUT,
                &format!("/admin/service-accounts/{id}"),
                json!({ "name": "Renamed", "attrs": changed }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{updated}");
            assert_eq!(updated["attrs"], changed);

            let (status, cleared) = send(
                Method::PUT,
                &format!("/admin/service-accounts/{id}"),
                json!({ "name": "Renamed", "attrs": {} }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{cleared}");
            assert_eq!(cleared["attrs"], json!({}));
        })
        .await;
    }

    #[tokio::test]
    async fn service_account_attrs_stay_out_of_key_subjects_and_policy_evaluation() {
        with_test_database(async {
            let service = crate::data::db::service();
            let sa = service
                .create_service_account(
                    "worker",
                    None,
                    None,
                    Some(&json!({
                        "quota": "service-plan",
                        "rate_limit": "service-rate",
                        "role": "admin"
                    })),
                    audit_context(),
                )
                .await
                .unwrap();
            let key_attrs = json!({ "tier": "key-plan" });
            service
                .create_service_account_api_key(
                    &sa.id,
                    "service-account-subject-hash",
                    "worker-key",
                    Some(key_attrs.clone()),
                    audit_context(),
                )
                .await
                .unwrap();

            let auth = service
                .get_api_key_auth_by_hash("service-account-subject-hash")
                .await
                .unwrap()
                .expect("service account key");
            let subject = crate::iam::auth::subject::Subject::from(auth);
            assert_eq!(subject.attrs, key_attrs);

            let mut engine = ace::PolicyEngine::new();
            engine
                .parse_file(
                    r#"
ALLOW api_key FOR "service-quota" WHEN api_key.quota == "service-plan";
ALLOW api_key FOR "service-role" WHEN api_key.role == "admin";
ALLOW api_key FOR "service-rate" WHEN api_key.rate_limit == "service-rate";
ALLOW api_key FOR "key-tier" WHEN api_key.tier == "key-plan";
"#,
                )
                .unwrap();
            let env = crate::iam::authz::evaluation::Env::default();
            let allowed = |resource: &str| {
                crate::iam::authz::evaluation::access_control(
                    &engine,
                    "service-account-attrs",
                    &subject,
                    &env,
                    resource,
                )
            };
            assert!(!allowed("service-quota"));
            assert!(!allowed("service-role"));
            assert!(!allowed("service-rate"));
            assert!(allowed("key-tier"));
        })
        .await;
    }

    #[tokio::test]
    async fn service_account_attrs_keep_the_existing_service_account_permissions() {
        with_test_database(async {
            let read_only = AdminAuthorization::admin_key(
                AdminPrincipal::AdminKey {
                    key_id: "key-1".to_string(),
                },
                HashSet::from([Permission::ServiceAccountsRead]),
            );
            let body = json!({ "name": "Denied", "attrs": { "rate_limit": "default" } });
            let response = router()
                .oneshot(request(
                    read_only.clone(),
                    Method::POST,
                    "/admin/service-accounts",
                    body,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let created = crate::data::db::create_service_account(
                "Existing",
                None,
                None,
                Some(&json!({ "marker": "keep" })),
                audit_context(),
            )
            .await
            .unwrap();
            let response = router()
                .oneshot(request(
                    read_only.clone(),
                    Method::PUT,
                    &format!("/admin/service-accounts/{}", created.id),
                    json!({ "name": "Changed", "attrs": {} }),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let (_, fetched) = send(
                Method::GET,
                &format!("/admin/service-accounts/{}", created.id),
                Value::Null,
            )
            .await;
            assert_eq!(fetched["name"], "Existing");
            assert_eq!(fetched["attrs"], json!({ "marker": "keep" }));
            let response = router()
                .oneshot(request(
                    read_only,
                    Method::GET,
                    "/admin/service-accounts",
                    Value::Null,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        })
        .await;
    }
}
