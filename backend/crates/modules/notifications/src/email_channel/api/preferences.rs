//! Preference and tenant-default HTTP handlers.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use identity::Principal;
use kernel::{ApiError, ApiJson, ErrorEnvelope};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tenancy::TenantContext;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::email_channel::{
    application::preferences::{self, EffectiveChoice, PreferenceChange, PreferenceError},
    domain::{kind::EmailKind, preference::Source},
    infrastructure::preferences::PgPreferenceStore,
};

/// A single resolved preference included in an API response.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreferenceDto {
    /// The supported notification kind.
    pub kind: String,
    /// Whether email is enabled for this kind.
    pub enabled: bool,
    /// Whether delivery is immediate or through a digest.
    pub mode: String,
    /// The level supplying the effective value.
    pub source: String,
}

impl From<EffectiveChoice> for PreferenceDto {
    fn from(value: EffectiveChoice) -> Self {
        Self {
            kind: value.kind.as_str().to_owned(),
            enabled: value.choice.enabled,
            mode: value.choice.mode.as_str().to_owned(),
            source: match value.source {
                Source::Member => "member",
                Source::Tenant => "tenant",
                Source::Platform => "platform",
            }
            .to_owned(),
        }
    }
}

/// The caller's current address suppression state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailStatusDto {
    /// Whether the caller's current email address has an open suppression.
    pub suppressed: bool,
}

/// Data returned by member preference endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberPreferencesDto {
    /// Effective preference for every supported notification kind.
    pub preferences: Vec<PreferenceDto>,
    /// Email status for the caller.
    pub email_status: EmailStatusDto,
}

/// Envelope returned by member preference endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberPreferencesResponse {
    /// The endpoint data.
    pub data: MemberPreferencesDto,
}

/// Data returned by tenant default endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TenantDefaultsDto {
    /// Effective tenant default for every supported notification kind.
    pub defaults: Vec<PreferenceDto>,
}

/// Envelope returned by tenant default endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TenantDefaultsResponse {
    /// The endpoint data.
    pub data: TenantDefaultsDto,
}

/// One preference submitted by a member or tenant administrator.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreferenceChangeDto {
    /// The persisted notification kind string.
    pub kind: String,
    /// Whether email is enabled for this kind.
    pub enabled: bool,
    /// The persisted delivery mode string.
    pub mode: String,
}

impl From<PreferenceChangeDto> for PreferenceChange {
    fn from(value: PreferenceChangeDto) -> Self {
        Self {
            kind: value.kind,
            enabled: value.enabled,
            mode: value.mode,
        }
    }
}

/// Request body for replacing listed member preference kinds.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutMemberPreferences {
    /// Preferences to replace; omitted kinds remain unchanged.
    pub preferences: Vec<PreferenceChangeDto>,
}

/// Request body for replacing listed tenant default kinds.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutTenantDefaults {
    /// Defaults to replace; omitted kinds remain unchanged.
    pub defaults: Vec<PreferenceChangeDto>,
}

fn member_response(view: preferences::MemberPreferences) -> MemberPreferencesResponse {
    MemberPreferencesResponse {
        data: MemberPreferencesDto {
            preferences: view
                .preferences
                .into_iter()
                .map(PreferenceDto::from)
                .collect(),
            email_status: EmailStatusDto {
                suppressed: view.suppressed,
            },
        },
    }
}

fn tenant_response(view: preferences::TenantDefaults) -> TenantDefaultsResponse {
    TenantDefaultsResponse {
        data: TenantDefaultsDto {
            defaults: view.defaults.into_iter().map(PreferenceDto::from).collect(),
        },
    }
}

fn map_error(error: PreferenceError) -> Response {
    match error {
        PreferenceError::InvalidKind(value) => {
            ApiError::unprocessable_entity(format!("Unknown notification kind: {value}"))
                .into_response()
        }
        PreferenceError::InvalidMode(value) => {
            ApiError::unprocessable_entity(format!("Unknown notification mode: {value}"))
                .into_response()
        }
        PreferenceError::DuplicateKind(value) => {
            ApiError::unprocessable_entity(format!("Duplicate notification kind: {value}"))
                .into_response()
        }
        PreferenceError::TooManyChoices => {
            ApiError::unprocessable_entity("At most four preferences may be submitted")
                .into_response()
        }
        PreferenceError::Store(error) => {
            tracing::error!(%error, "notification email preference use case failed");
            ApiError::internal_error("Failed to process notification email preferences")
                .into_response()
        }
    }
}

async fn caller_membership(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
) -> Result<Uuid, Response> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "begin notification preference membership lookup failed");
            ApiError::internal_error("Failed to resolve tenant membership").into_response()
        })?;
    match tenancy::directory::active_membership_id_of_user(uow.conn(), tenant_id, user_id).await {
        Ok(Some(membership_id)) => Ok(membership_id),
        Ok(None) => {
            Err(ApiError::validation_failed("No active membership in this tenant").into_response())
        }
        Err(error) => {
            tracing::error!(%error, "resolve notification preference membership failed");
            Err(ApiError::internal_error("Failed to resolve tenant membership").into_response())
        }
    }
}

async fn new_uow(pool: &PgPool, tenant_id: Uuid) -> Result<db::UnitOfWork, Response> {
    db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "begin notification email preference unit of work failed");
            ApiError::internal_error("Failed to process notification email preferences")
                .into_response()
        })
}

/// Re-enables email by lifting the authenticated member's own open address suppressions.
#[utoipa::path(
    post,
    path = "/notification-preferences/email/reenable",
    tag = "notifications",
    operation_id = "reenable_notification_email",
    responses(
        (status = 204, description = "Email re-enabled."),
        (status = 401, description = "Unauthenticated.", body = ErrorEnvelope),
        (status = 422, description = "The principal has no active membership.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
)]
pub async fn reenable_email(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
) -> Response {
    let membership_id = match caller_membership(&pool, ctx.tenant_id, principal.user_id).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let mut uow = match new_uow(&pool, ctx.tenant_id).await {
        Ok(uow) => uow,
        Err(response) => return response,
    };
    let lifted = match sqlx::query(
        "UPDATE notification_email_suppressions \
         SET lifted_at = now(), lifted_by_membership_id = $2 \
         WHERE tenant_id = $1 AND membership_id = $2 AND lifted_at IS NULL",
    )
    .bind(ctx.tenant_id)
    .bind(membership_id)
    .execute(uow.conn())
    .await
    {
        Ok(result) => result.rows_affected(),
        Err(error) => {
            tracing::error!(%error, "lift notification email suppression failed");
            return ApiError::internal_error("Failed to re-enable notification email")
                .into_response();
        }
    };
    if lifted > 0 {
        let details = serde_json::json!({ "count": lifted });
        let resource_id = membership_id.to_string();
        if let Err(error) = audit_log::record_in_tx(
            uow.conn(),
            "notification_email.reenabled",
            Some(principal.user_id),
            Some(ctx.tenant_id),
            "notification_email_suppression",
            Some(&resource_id),
            &details,
        )
        .await
        {
            tracing::error!(%error, "audit notification email re-enable failed");
            return ApiError::internal_error("Failed to audit notification email re-enable")
                .into_response();
        }
    }
    if let Err(error) = uow.commit().await {
        tracing::error!(%error, "commit notification email re-enable failed");
        return ApiError::internal_error("Failed to re-enable notification email").into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Returns effective preferences and suppression status for the authenticated member.
#[utoipa::path(
    get,
    path = "/notification-preferences",
    tag = "notifications",
    operation_id = "get_notification_email_preferences",
    responses(
        (status = 200, description = "Effective member preferences.", body = MemberPreferencesResponse),
        (status = 401, description = "Unauthenticated.", body = ErrorEnvelope),
        (status = 422, description = "The principal has no active membership.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
)]
pub async fn get_member_preferences(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
) -> Response {
    let membership_id = match caller_membership(&pool, ctx.tenant_id, principal.user_id).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let mut uow = match new_uow(&pool, ctx.tenant_id).await {
        Ok(uow) => uow,
        Err(response) => return response,
    };
    let result = {
        let mut store = PgPreferenceStore::new(uow.conn());
        preferences::effective_preferences(
            &mut store,
            ctx.tenant_id,
            membership_id,
            principal.user_id,
        )
        .await
    };
    match result {
        Ok(view) => {
            if let Err(error) = uow.commit().await {
                tracing::error!(%error, "commit notification preference read failed");
                return ApiError::internal_error("Failed to load notification preferences")
                    .into_response();
            }
            (StatusCode::OK, Json(member_response(view))).into_response()
        }
        Err(error) => map_error(error),
    }
}

/// Updates only the submitted kinds for the authenticated member.
#[utoipa::path(
    put,
    path = "/notification-preferences",
    tag = "notifications",
    operation_id = "put_notification_email_preferences",
    request_body = PutMemberPreferences,
    responses(
        (status = 200, description = "Effective member preferences after update.", body = MemberPreferencesResponse),
        (status = 401, description = "Unauthenticated.", body = ErrorEnvelope),
        (status = 422, description = "Invalid preference input.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
)]
pub async fn put_member_preferences(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
    ApiJson(body): ApiJson<PutMemberPreferences>,
) -> Response {
    let changes: Vec<PreferenceChange> = body.preferences.into_iter().map(Into::into).collect();
    if let Err(error) = preferences::validate_changes(&changes) {
        return map_error(error);
    }
    let membership_id = match caller_membership(&pool, ctx.tenant_id, principal.user_id).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let mut uow = match new_uow(&pool, ctx.tenant_id).await {
        Ok(uow) => uow,
        Err(response) => return response,
    };
    let result = {
        let mut store = PgPreferenceStore::new(uow.conn());
        preferences::update_member_preferences(
            &mut store,
            ctx.tenant_id,
            membership_id,
            principal.user_id,
            &changes,
        )
        .await
    };
    match result {
        Ok(view) => {
            if let Err(error) = uow.commit().await {
                tracing::error!(%error, "commit notification preference update failed");
                return ApiError::internal_error("Failed to update notification preferences")
                    .into_response();
            }
            (StatusCode::OK, Json(member_response(view))).into_response()
        }
        Err(error) => map_error(error),
    }
}

/// Returns effective tenant defaults for every supported kind.
#[utoipa::path(
    get,
    path = "/tenant/notification-defaults",
    tag = "notifications",
    operation_id = "get_tenant_notification_email_defaults",
    responses(
        (status = 200, description = "Effective tenant defaults.", body = TenantDefaultsResponse),
        (status = 401, description = "Unauthenticated.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
)]
pub async fn get_tenant_defaults(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
) -> Response {
    if let Err(response) = caller_membership(&pool, ctx.tenant_id, principal.user_id).await {
        return response;
    }
    let mut uow = match new_uow(&pool, ctx.tenant_id).await {
        Ok(uow) => uow,
        Err(response) => return response,
    };
    let result = {
        let mut store = PgPreferenceStore::new(uow.conn());
        preferences::effective_tenant_defaults(&mut store, ctx.tenant_id).await
    };
    match result {
        Ok(view) => {
            if let Err(error) = uow.commit().await {
                tracing::error!(%error, "commit tenant notification defaults read failed");
                return ApiError::internal_error("Failed to load notification defaults")
                    .into_response();
            }
            (StatusCode::OK, Json(tenant_response(view))).into_response()
        }
        Err(error) => map_error(error),
    }
}

/// Updates listed tenant defaults and audits their changed kinds.
#[utoipa::path(
    put,
    path = "/tenant/notification-defaults",
    tag = "notifications",
    operation_id = "put_tenant_notification_email_defaults",
    request_body = PutTenantDefaults,
    responses(
        (status = 200, description = "Effective tenant defaults after update.", body = TenantDefaultsResponse),
        (status = 401, description = "Unauthenticated.", body = ErrorEnvelope),
        (status = 403, description = "Missing settings.manage permission.", body = ErrorEnvelope),
        (status = 422, description = "Invalid defaults input.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
)]
pub async fn put_tenant_defaults(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
    ApiJson(body): ApiJson<PutTenantDefaults>,
) -> Response {
    let changes: Vec<PreferenceChange> = body.defaults.into_iter().map(Into::into).collect();
    if let Err(error) = preferences::validate_changes(&changes) {
        return map_error(error);
    }
    let membership_id = match caller_membership(&pool, ctx.tenant_id, principal.user_id).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let mut uow = match new_uow(&pool, ctx.tenant_id).await {
        Ok(uow) => uow,
        Err(response) => return response,
    };
    let result = {
        let mut store = PgPreferenceStore::new(uow.conn());
        preferences::update_tenant_defaults(&mut store, ctx.tenant_id, membership_id, &changes)
            .await
    };
    match result {
        Ok((view, changed)) => {
            if !changed.is_empty() {
                let changed_kinds: Vec<&str> = changed
                    .iter()
                    .map(|kind: &EmailKind| kind.as_str())
                    .collect();
                let details = serde_json::json!({ "kinds": changed_kinds });
                if let Err(error) = audit_log::record_in_tx(
                    &mut uow,
                    "notification_defaults.updated",
                    Some(principal.user_id),
                    Some(ctx.tenant_id),
                    "notification_defaults",
                    Some(&ctx.tenant_id.to_string()),
                    &details,
                )
                .await
                {
                    tracing::error!(%error, "audit notification defaults update failed");
                    return ApiError::internal_error(
                        "Failed to audit notification defaults update",
                    )
                    .into_response();
                }
            }
            if let Err(error) = uow.commit().await {
                tracing::error!(%error, "commit tenant notification defaults update failed");
                return ApiError::internal_error("Failed to update notification defaults")
                    .into_response();
            }
            (StatusCode::OK, Json(tenant_response(view))).into_response()
        }
        Err(error) => map_error(error),
    }
}
