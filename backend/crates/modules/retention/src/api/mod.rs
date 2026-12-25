//! Tenant retention HTTP handlers.

use authz::Permission;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use identity::Principal;
use kernel::{ApiError, ApiJson, ErrorEnvelope};
use serde::Deserialize;
use sqlx::PgPool;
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

#[utoipa::path(
    get, path = "/tenant/retention", tag = "retention",
    responses((status = 200, description = "Available tenant retention policies", body = PolicyResponse),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope)),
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
        .map_err(|error| {
            ApiError::internal_error_from("Retention policy read failed", error)
                .with_request_id(&ctx.request_id)
        })
}

#[utoipa::path(
    put, path = "/tenant/retention", tag = "retention", request_body = ReplacePolicyRequest,
    responses((status = 200, description = "Updated retention policy", body = PolicyResponse),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 422, description = "Invalid policy or unavailable category", body = ErrorEnvelope)),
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
                    "Only the conversations_messages category is currently available",
                ),
                ReplaceError::InvalidPeriod => ApiError::unprocessable_entity(
                    "Enabled retention periods must be between 30 and 3650 days",
                ),
                ReplaceError::Database(error) => {
                    ApiError::internal_error_from("Retention policy update failed", error)
                }
            }
            .with_request_id(&ctx.request_id)
        })
}

#[utoipa::path(
    delete, path = "/tenant/retention/pending/{changeId}", tag = "retention",
    params(("changeId" = Uuid, Path, description = "Pending retention change identifier")),
    responses((status = 204, description = "Pending change cancelled"),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 404, description = "Pending change not found", body = ErrorEnvelope),
              (status = 409, description = "Change already effective", body = ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn cancel_pending(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    axum::Extension(principal): axum::Extension<Principal>,
    Path(change_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    require_settings(&ctx)?;
    policy::cancel_pending(&pool, ctx.tenant_id, principal.user_id, change_id)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|error| {
            match error {
                CancelError::NotFound => ApiError::not_found("Pending retention change not found"),
                CancelError::Conflict => {
                    ApiError::conflict("Retention change is already effective")
                }
                CancelError::Database(error) => {
                    ApiError::internal_error_from("Retention cancellation failed", error)
                }
            }
            .with_request_id(&ctx.request_id)
        })
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
pub struct RunQuery {
    pub cursor: Option<Uuid>,
    pub limit: Option<i64>,
}

#[utoipa::path(
    get, path = "/tenant/retention/runs", tag = "retention", params(RunQuery),
    responses((status = 200, description = "Retention batch outcomes", body = RunPage),
              (status = 403, description = "Insufficient permissions", body = ErrorEnvelope),
              (status = 422, description = "Invalid page limit", body = ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn list_runs(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Query(query): Query<RunQuery>,
) -> Result<Json<RunPage>, ApiError> {
    require_settings(&ctx)?;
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
            let public = if matches!(error, sqlx::Error::RowNotFound) {
                ApiError::validation_failed("Invalid retention history cursor")
            } else {
                ApiError::internal_error_from("Retention history read failed", error)
            };
            public.with_request_id(&ctx.request_id)
        })
}
