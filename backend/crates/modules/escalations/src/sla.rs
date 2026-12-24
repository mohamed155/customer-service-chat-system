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

use chrono::{NaiveDate, NaiveTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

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

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SlaBreachRate {
    pub handoffs: i64,
    pub breaches: i64,
    pub rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SlaBreachPeriod {
    pub date: NaiveDate,
    pub first_response: SlaBreachRate,
    pub resolution: SlaBreachRate,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SlaBreachAnalytics {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub periods: Vec<SlaBreachPeriod>,
    pub total: SlaBreachPeriodTotal,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SlaBreachPeriodTotal {
    pub first_response: SlaBreachRate,
    pub resolution: SlaBreachRate,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SlaBreachAnalyticsQuery {
    pub from: Option<String>,
    pub to: Option<String>,
}

type SlaBreachAnalyticsRow = (NaiveDate, i64, i64, i64, i64);

/// Aggregate SLA handoffs and breaches by the UTC date the handoff was created.
/// This is the escalations module's public read interface for tenant analytics.
pub async fn breach_rate_periods(
    pool: &PgPool,
    tenant_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> sqlx::Result<SlaBreachAnalytics> {
    let from_ts = from.and_time(NaiveTime::MIN).and_utc();
    let to_exclusive = to
        .succ_opt()
        .ok_or_else(|| sqlx::Error::Protocol("SLA analytics end date is out of range".into()))?;
    let to_ts = to_exclusive.and_time(NaiveTime::MIN).and_utc();
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let rows: sqlx::Result<Vec<SlaBreachAnalyticsRow>> = async {
        sqlx::query_as(
            r#"
            WITH days AS (
                SELECT generate_series($2::date, $3::date, interval '1 day')::date AS day
            ), daily AS (
                SELECT (e.created_at AT TIME ZONE 'UTC')::date AS day,
                       COUNT(*) FILTER (WHERE e.first_response_sla_enabled)::bigint AS first_handoffs,
                       COUNT(*) FILTER (WHERE e.first_response_sla_enabled AND EXISTS (
                           SELECT 1 FROM sla_breaches b
                           WHERE b.tenant_id = e.tenant_id AND b.escalation_id = e.id
                             AND b.kind = 'first_response'
                       ))::bigint AS first_breaches,
                       COUNT(*) FILTER (WHERE e.resolution_sla_enabled)::bigint AS resolution_handoffs,
                       COUNT(*) FILTER (WHERE e.resolution_sla_enabled AND EXISTS (
                           SELECT 1 FROM sla_breaches b
                           WHERE b.tenant_id = e.tenant_id AND b.escalation_id = e.id
                             AND b.kind = 'resolution'
                       ))::bigint AS resolution_breaches
                FROM escalations e
                WHERE e.tenant_id = $1 AND e.created_at >= $4 AND e.created_at < $5
                GROUP BY 1
            )
            SELECT days.day,
                   COALESCE(daily.first_handoffs, 0)::bigint,
                   COALESCE(daily.first_breaches, 0)::bigint,
                   COALESCE(daily.resolution_handoffs, 0)::bigint,
                   COALESCE(daily.resolution_breaches, 0)::bigint
            FROM days LEFT JOIN daily USING (day)
            ORDER BY days.day
            "#,
        )
        .bind(tenant_id)
        .bind(from)
        .bind(to)
        .bind(from_ts)
        .bind(to_ts)
        .fetch_all(uow.conn())
        .await
    }
    .await;
    if rows.is_ok() {
        uow.commit().await?;
    }
    let rows = rows?;
    let mut total_first_handoffs = 0;
    let mut total_first_breaches = 0;
    let mut total_resolution_handoffs = 0;
    let mut total_resolution_breaches = 0;
    let periods = rows
        .into_iter()
        .map(
            |(date, first_handoffs, first_breaches, resolution_handoffs, resolution_breaches)| {
                total_first_handoffs += first_handoffs;
                total_first_breaches += first_breaches;
                total_resolution_handoffs += resolution_handoffs;
                total_resolution_breaches += resolution_breaches;
                SlaBreachPeriod {
                    date,
                    first_response: breach_rate(first_handoffs, first_breaches),
                    resolution: breach_rate(resolution_handoffs, resolution_breaches),
                }
            },
        )
        .collect();
    Ok(SlaBreachAnalytics {
        from,
        to,
        periods,
        total: SlaBreachPeriodTotal {
            first_response: breach_rate(total_first_handoffs, total_first_breaches),
            resolution: breach_rate(total_resolution_handoffs, total_resolution_breaches),
        },
    })
}

fn breach_rate(handoffs: i64, breaches: i64) -> SlaBreachRate {
    SlaBreachRate {
        handoffs,
        breaches,
        rate: if handoffs == 0 {
            None
        } else {
            Some(breaches as f64 / handoffs as f64)
        },
    }
}

#[utoipa::path(
    get,
    path = "/tenant/analytics/sla-breaches",
    tag = "analytics",
    operation_id = "get_sla_breach_analytics",
    summary = "Tenant SLA breach rate by period",
    params(
        ("from" = Option<String>, Query, description = "Inclusive UTC start date YYYY-MM-DD"),
        ("to" = Option<String>, Query, description = "Inclusive UTC end date YYYY-MM-DD"),
    ),
    responses(
        (status = 200, description = "SLA breach rates by day and in total.", body = SlaBreachAnalytics),
        (status = 422, description = "Invalid query parameters."),
    ),
    security(("session_cookie" = [])),
)]
pub async fn get_breach_analytics(
    State(pool): State<PgPool>,
    ctx: TenantContext,
    axum::extract::Query(query): axum::extract::Query<SlaBreachAnalyticsQuery>,
) -> Response {
    let today = Utc::now().date_naive();
    let to = match query.to {
        Some(value) => match NaiveDate::parse_from_str(&value, "%Y-%m-%d") {
            Ok(date) => date,
            Err(_) => {
                return ApiError::unprocessable_entity("Invalid date format, expected YYYY-MM-DD")
                    .into_response()
            }
        },
        None => today,
    };
    let from = match query.from {
        Some(value) => match NaiveDate::parse_from_str(&value, "%Y-%m-%d") {
            Ok(date) => date,
            Err(_) => {
                return ApiError::unprocessable_entity("Invalid date format, expected YYYY-MM-DD")
                    .into_response()
            }
        },
        None => match to.checked_sub_signed(chrono::Duration::days(29)) {
            Some(date) => date,
            None => {
                return ApiError::unprocessable_entity("Invalid analytics date range")
                    .into_response()
            }
        },
    };
    if from > to || to.succ_opt().is_none() || (to - from).num_days() + 1 > 366 {
        return ApiError::unprocessable_entity("Invalid analytics date range").into_response();
    }
    match breach_rate_periods(&pool, ctx.tenant_id, from, to).await {
        Ok(report) => Json(report).into_response(),
        Err(error) => {
            tracing::error!(%error, "get SLA breach analytics failed");
            ApiError::internal_error("Failed to load SLA breach analytics")
                .with_request_id(&ctx.request_id)
                .into_response()
        }
    }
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
