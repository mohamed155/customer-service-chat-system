//! Tenant SLA settings and deadline lifecycle.
use axum::{
    extract::State,
    response::{IntoResponse, Json, Response},
    Extension,
};
use identity::Principal;
use kernel::{ApiError, ApiJson, ErrorDetail, ErrorEnvelope};
use serde::{Deserialize, Serialize};
use tenancy::TenantContext;
use utoipa::ToSchema;

#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow, ToSchema)]
pub struct SlaSettings {
    #[serde(deserialize_with = "required_nullable")]
    #[schema(required = true)]
    pub first_response_target_seconds: Option<i32>,
    #[serde(deserialize_with = "required_nullable")]
    #[schema(required = true)]
    pub resolution_target_seconds: Option<i32>,
    pub pause_while_waiting_on_customer: bool,
}

fn required_nullable<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i32>, D::Error> {
    Option::<i32>::deserialize(deserializer)
}

async fn read(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: uuid::Uuid,
) -> sqlx::Result<SlaSettings> {
    Ok(sqlx::query_as::<_, SlaSettings>("SELECT first_response_target_seconds, resolution_target_seconds, pause_while_waiting_on_customer FROM sla_settings WHERE tenant_id = $1")
        .bind(tenant_id).fetch_optional(&mut **tx).await?.unwrap_or_default())
}

#[utoipa::path(get, path = "/tenant/sla", tag = "escalations", operation_id = "get_sla_settings", responses((status = 200, body = SlaSettings), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 500, body = ErrorEnvelope)), security(("session_cookie" = [])))]
pub async fn get(State(pool): State<sqlx::PgPool>, ctx: TenantContext) -> Response {
    let result = async {
        let mut tx = db::UnitOfWork::begin(&pool, &ctx).await?;
        let settings = read(&mut tx, ctx.tenant_id).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(settings)
    }
    .await;
    match result {
        Ok(settings) => Json(settings).into_response(),
        Err(error) => {
            tracing::error!(%error, "get SLA settings failed");
            ApiError::internal_error("Failed to fetch SLA settings")
                .with_request_id(&ctx.request_id)
                .into_response()
        }
    }
}

#[utoipa::path(put, path = "/tenant/sla", tag = "escalations", operation_id = "put_sla_settings", request_body = SlaSettings, responses((status = 200, body = SlaSettings), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 422, body = ErrorEnvelope), (status = 500, body = ErrorEnvelope)), security(("session_cookie" = [])))]
pub async fn put(
    State(pool): State<sqlx::PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
    ApiJson(settings): ApiJson<SlaSettings>,
) -> Response {
    for (field, value) in [
        (
            "first_response_target_seconds",
            settings.first_response_target_seconds,
        ),
        (
            "resolution_target_seconds",
            settings.resolution_target_seconds,
        ),
    ] {
        if value.is_some_and(|n| !(60..=2_592_000).contains(&n)) {
            return ApiError::unprocessable_entity("Validation failed")
                .with_details(vec![ErrorDetail {
                    field: field.into(),
                    code: "invalid_range".into(),
                    message: "Target must be between 60 and 2592000 seconds".into(),
                }])
                .with_request_id(&ctx.request_id)
                .into_response();
        }
    }
    let result = async {
        let mut tx = db::UnitOfWork::begin(&pool, &ctx).await?;
        crate::queries::take_tenant_routing_lock_in_tx(&mut tx, ctx.tenant_id).await?;
        let old = read(&mut tx, ctx.tenant_id).await?;
        sqlx::query("INSERT INTO sla_settings (tenant_id, first_response_target_seconds, resolution_target_seconds, pause_while_waiting_on_customer) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id) DO UPDATE SET first_response_target_seconds = EXCLUDED.first_response_target_seconds, resolution_target_seconds = EXCLUDED.resolution_target_seconds, pause_while_waiting_on_customer = EXCLUDED.pause_while_waiting_on_customer")
            .bind(ctx.tenant_id).bind(settings.first_response_target_seconds).bind(settings.resolution_target_seconds).bind(settings.pause_while_waiting_on_customer).execute(tx.conn()).await?;
        audit_log::record_in_tx(&mut tx, "sla.settings_changed", Some(principal.user_id), Some(ctx.tenant_id), "sla_settings", Some(&ctx.tenant_id.to_string()), &serde_json::json!({"old": old, "new": settings})).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(())
    }.await;
    match result {
        Ok(()) => Json(settings).into_response(),
        Err(error) => {
            tracing::error!(%error, "put SLA settings failed");
            ApiError::internal_error("Failed to update SLA settings")
                .with_request_id(&ctx.request_id)
                .into_response()
        }
    }
}
