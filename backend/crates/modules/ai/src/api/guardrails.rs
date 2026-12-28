use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use identity::Principal;
use kernel::{ApiError, ApiJson, ErrorEnvelope};
use serde::Deserialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use tenancy::TenantContext;

use crate::domain::guardrail_settings::{
    validate_settings, AbuseAction, GuardrailSettings, SettingMode,
};
use crate::infrastructure::guardrail_settings as store;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuardrailSettingsPayload {
    pub output_personal_data: SettingMode,
    pub output_links: SettingMode,
    pub link_allowlist: Vec<String>,
    #[serde(default)]
    pub mask_provider_input: Option<bool>,
    #[serde(default)]
    #[schema(value_type = Option<AbuseAction>)]
    pub abuse_action: Option<String>,
    #[serde(default)]
    pub abuse_terms: Option<Vec<String>>,
    pub version: i32,
}

impl From<GuardrailSettingsPayload> for GuardrailSettings {
    fn from(value: GuardrailSettingsPayload) -> Self {
        Self {
            output_personal_data: value.output_personal_data,
            output_links: value.output_links,
            link_allowlist: value.link_allowlist,
            mask_provider_input: value.mask_provider_input.unwrap_or_default(),
            abuse_action: value
                .abuse_action
                .as_deref()
                .and_then(AbuseAction::parse)
                .unwrap_or_default(),
            abuse_terms: value.abuse_terms.unwrap_or_default(),
            version: value.version,
        }
    }
}

#[utoipa::path(
    get,
    path = "/tenant/ai/guardrails",
    tag = "tenant-ai",
    operation_id = "get_ai_guardrail_settings",
    summary = "Get AI guardrail settings",
    description = "Return tenant-specific AI guardrail settings, or safe defaults when no row exists. Requires permission: ai_agent.view",
    responses(
        (status = 200, description = "Guardrail settings.", body = GuardrailSettings),
        (status = 401, description = "Authentication required.", body = ErrorEnvelope),
        (status = 403, description = "Insufficient permissions.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn get_settings(State(pool): State<PgPool>, ctx: TenantContext) -> Response {
    match store::load(&pool, ctx.tenant_id).await {
        Ok(settings) => (StatusCode::OK, Json(settings)).into_response(),
        Err(error) => {
            tracing::error!(%error, "get AI guardrail settings failed");
            ApiError::internal_error("Failed to load AI guardrail settings")
                .with_request_id(&ctx.request_id)
                .into_response()
        }
    }
}

#[utoipa::path(
    put,
    path = "/tenant/ai/guardrails",
    tag = "tenant-ai",
    operation_id = "put_ai_guardrail_settings",
    summary = "Update AI guardrail settings",
    description = "Replace tenant AI guardrail settings using optimistic versioning. Requires permission: ai_agent.manage",
    request_body = GuardrailSettingsPayload,
    responses(
        (status = 200, description = "Guardrail settings updated.", body = GuardrailSettings),
        (status = 400, description = "Malformed request.", body = ErrorEnvelope),
        (status = 401, description = "Authentication required.", body = ErrorEnvelope),
        (status = 403, description = "Insufficient permissions.", body = ErrorEnvelope),
        (status = 409, description = "Version conflict.", body = ErrorEnvelope),
        (status = 422, description = "Settings are invalid.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn put_settings(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
    ApiJson(payload): ApiJson<GuardrailSettingsPayload>,
) -> Response {
    let requested_mask_provider_input = payload.mask_provider_input;
    let requested_abuse_action = match payload.abuse_action.as_deref() {
        Some(action) => match AbuseAction::parse(action) {
            Some(action) => Some(action),
            None => {
                return ApiError::unprocessable_entity(
                    "abuseAction must be off, safe_reply, or escalate",
                )
                .with_request_id(&ctx.request_id)
                .into_response();
            }
        },
        None => None,
    };
    let requested_abuse_terms = payload.abuse_terms.is_some();
    let mut settings = GuardrailSettings::from(payload);
    settings.normalize_allowlist();
    settings.normalize_abuse_terms();
    if let Err(message) = validate_settings(&settings) {
        return ApiError::unprocessable_entity(message)
            .with_request_id(&ctx.request_id)
            .into_response();
    }
    let mut tx = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(tx) => tx,
        Err(error) => {
            tracing::error!(%error, "begin guardrail settings update failed");
            return ApiError::internal_error("Failed to save AI guardrail settings")
                .with_request_id(&ctx.request_id)
                .into_response();
        }
    };
    let stored_mask_provider_input = match store::upsert(
        tx.conn(),
        ctx.tenant_id,
        &settings,
        requested_mask_provider_input,
        requested_abuse_action,
        requested_abuse_terms.then_some(settings.abuse_terms.as_slice()),
    )
    .await
    {
        Ok(mask_provider_input) => mask_provider_input,
        Err(error) => {
            tracing::error!(%error, "guardrail settings update failed");
            return ApiError::internal_error("Failed to save AI guardrail settings")
                .with_request_id(&ctx.request_id)
                .into_response();
        }
    };
    let Some((mask_provider_input, abuse_action, abuse_terms)) = stored_mask_provider_input else {
        return ApiError::conflict("Guardrail settings changed; reload and try again")
            .with_request_id(&ctx.request_id)
            .into_response();
    };
    settings.mask_provider_input = mask_provider_input;
    settings.abuse_action = AbuseAction::parse(&abuse_action).unwrap_or_default();
    settings.abuse_terms = abuse_terms;
    let detail = serde_json::json!({
        "output_personal_data": settings.output_personal_data,
        "output_links": settings.output_links,
        "link_allowlist_count": settings.link_allowlist.len(),
        "mask_provider_input": settings.mask_provider_input,
        "abuse_action": settings.abuse_action,
        "abuse_terms_count": settings.abuse_terms.len(),
    });
    if let Err(error) = audit_log::record_in_tx(
        &mut tx,
        "ai.guardrails.updated",
        Some(principal.user_id),
        Some(ctx.tenant_id),
        "ai_guardrail_settings",
        Some(&ctx.tenant_id.to_string()),
        &detail,
    )
    .await
    {
        tracing::error!(%error, "audit guardrail settings update failed");
        return ApiError::internal_error("Failed to save AI guardrail settings")
            .with_request_id(&ctx.request_id)
            .into_response();
    }
    if let Err(error) = tx.commit().await {
        tracing::error!(%error, "commit guardrail settings update failed");
        return ApiError::internal_error("Failed to save AI guardrail settings")
            .with_request_id(&ctx.request_id)
            .into_response();
    }
    (
        StatusCode::OK,
        Json(GuardrailSettings {
            version: settings.version + 1,
            ..settings
        }),
    )
        .into_response()
}
