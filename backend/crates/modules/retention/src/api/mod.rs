//! Tenant retention HTTP handlers.

use authz::Permission;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use identity::Principal;
use kernel::{ApiError, ApiJson, ErrorEnvelope};
use serde::Deserialize;
use sqlx::PgPool;
use std::time::Duration;
use tenancy::TenantContext;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::application::policy::{
    self, CancelError, PolicyResponse, ReplaceError, ReplacePolicyRequest, RunPage,
};

fn require_settings(ctx: &TenantContext) -> Result<(), ApiError> {
    if ctx.permissions.contains(Permission::SettingsManage) {
        Ok(())
    } else {
        Err(ApiError::unauthorized("Insufficient permissions").with_request_id(&ctx.request_id))
    }
}

fn storage_unavailable(request_id: &str) -> ApiError {
    ApiError::service_unavailable(
        "Retention policy storage is temporarily unavailable",
        Duration::from_secs(30),
    )
    .with_request_id(request_id)
}

#[utoipa::path(
    get, path = "/tenant/retention", tag = "retention",
    responses((status = 200, description = "Available tenant retention policies", body = PolicyResponse),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 503, description = "Retention storage unavailable", body = ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn get_policy(
    State(pool): State<PgPool>,
    ctx: TenantContext,
) -> Result<Json<PolicyResponse>, ApiError> {
    require_settings(&ctx)?;
    policy::get_policy(&pool, ctx.tenant_id)
        .await
        .map(Json)
        .map_err(|_| storage_unavailable(&ctx.request_id))
}

#[utoipa::path(
    put, path = "/tenant/retention", tag = "retention", request_body = ReplacePolicyRequest,
    responses((status = 200, description = "Updated retention policy", body = PolicyResponse),
              (status = 401, description = "Fresh multi-factor authentication required", body = ErrorEnvelope),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 422, description = "Invalid policy or unavailable category", body = ErrorEnvelope),
              (status = 503, description = "Retention storage unavailable", body = ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn replace_policy(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    axum::Extension(principal): axum::Extension<Principal>,
    ApiJson(body): ApiJson<ReplacePolicyRequest>,
) -> Result<Json<PolicyResponse>, ApiError> {
    require_settings(&ctx)?;
    policy::replace_policy(&pool, ctx.tenant_id, principal.user_id, body)
        .await
        .map(Json)
        .map_err(|error| {
            match error {
                ReplaceError::UnavailableCategory => ApiError::unprocessable_entity(
                    "Only the currently available retention categories may be configured",
                ),
                ReplaceError::InvalidPeriod => ApiError::unprocessable_entity(
                    "Enabled retention periods must be between 30 and 3650 days",
                ),
                ReplaceError::Database(_) => storage_unavailable(&ctx.request_id),
            }
            .with_request_id(&ctx.request_id)
        })
}

#[utoipa::path(
    delete, path = "/tenant/retention/pending/{changeId}", tag = "retention",
    params(("changeId" = Uuid, Path, description = "Pending retention change identifier")),
    responses((status = 204, description = "Pending change cancelled"),
              (status = 400, description = "Invalid change identifier", body = ErrorEnvelope),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 404, description = "Pending change not found", body = ErrorEnvelope),
              (status = 409, description = "Change already effective", body = ErrorEnvelope),
              (status = 503, description = "Retention storage unavailable", body = ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn cancel_pending(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    axum::Extension(principal): axum::Extension<Principal>,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    require_settings(&ctx)?;
    let Path(change_id) = path.map_err(|_| {
        ApiError::validation_failed("Invalid retention change identifier")
            .with_request_id(&ctx.request_id)
    })?;
    policy::cancel_pending(&pool, ctx.tenant_id, principal.user_id, change_id)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|error| {
            match error {
                CancelError::NotFound => ApiError::not_found("Pending retention change not found"),
                CancelError::Conflict => {
                    ApiError::conflict("Retention change is already effective")
                }
                CancelError::Database(_) => storage_unavailable(&ctx.request_id),
            }
            .with_request_id(&ctx.request_id)
        })
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RunQuery {
    pub cursor: Option<Uuid>,
    pub limit: Option<i64>,
}

#[utoipa::path(
    get, path = "/tenant/retention/runs", tag = "retention", params(RunQuery),
    responses((status = 200, description = "Retention batch outcomes", body = RunPage),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 400, description = "Invalid cursor or query value", body = ErrorEnvelope),
              (status = 422, description = "Invalid page limit", body = ErrorEnvelope),
              (status = 503, description = "Retention storage unavailable", body = ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn list_runs(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    query: Result<Query<RunQuery>, QueryRejection>,
) -> Result<Json<RunPage>, ApiError> {
    require_settings(&ctx)?;
    let Query(query) = query.map_err(|_| {
        ApiError::validation_failed("Invalid retention history query")
            .with_request_id(&ctx.request_id)
    })?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(
            ApiError::unprocessable_entity("limit must be between 1 and 100")
                .with_request_id(&ctx.request_id),
        );
    }
    policy::list_runs(&pool, ctx.tenant_id, query.cursor, limit)
        .await
        .map(Json)
        .map_err(|error| {
            let public = match error {
                sqlx::Error::RowNotFound => {
                    ApiError::validation_failed("Invalid retention history cursor")
                }
                _ => storage_unavailable(&ctx.request_id),
            };
            public.with_request_id(&ctx.request_id)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[test]
    fn unavailable_policy_storage_is_a_retryable_503() {
        let response = storage_unavailable("request-1").into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("30")
        );
    }
}
