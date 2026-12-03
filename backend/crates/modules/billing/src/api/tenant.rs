//! Tenant-facing self-serve billing operations.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use config::AppConfig;
use kernel::{ApiError, Budget, Decision, RateLimiter, Scope};
use serde::Deserialize;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use utoipa::IntoParams;
use uuid::Uuid;

use crate::{
    application::{PaddleProvider, ProrationMode, ProviderError},
    model,
};

const PADDLE_ACTION_LIMIT: u32 = 10;
const PADDLE_ACTION_WINDOW: Duration = Duration::from_secs(60);

type PendingPlanRow = (Uuid, String, DateTime<Utc>, Option<DateTime<Utc>>);
type ChangeSubscriptionRow = (
    Uuid,
    String,
    String,
    Uuid,
    i32,
    Option<DateTime<Utc>>,
    Option<Uuid>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);
type TenantPaddleSubscriptionRow = (
    Uuid,
    String,
    String,
    Uuid,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<Uuid>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

async fn limit_paddle_action(limiter: &dyn RateLimiter, tenant_id: Uuid) -> Result<(), Response> {
    let key = format!("paddle-billing:{tenant_id}");
    match limiter
        .check(
            Scope::TenantGlobal,
            &key,
            Budget {
                max_requests: PADDLE_ACTION_LIMIT,
                window: PADDLE_ACTION_WINDOW,
            },
        )
        .await
    {
        Decision::Allowed { .. } => Ok(()),
        Decision::Degraded { local_decision } => match *local_decision {
            Decision::Refused { retry_after } => {
                Err(ApiError::rate_limited("Too many billing actions", retry_after).into_response())
            }
            _ => Ok(()),
        },
        Decision::Refused { retry_after } => {
            Err(ApiError::rate_limited("Too many billing actions", retry_after).into_response())
        }
        Decision::Unavailable { retry_after } => Err(ApiError::service_unavailable(
            "Billing actions are temporarily unavailable",
            retry_after,
        )
        .into_response()),
    }
}

fn provider_unavailable(error: ProviderError) -> Response {
    tracing::warn!(error = %error, "tenant billing provider request failed");
    ApiError::service_unavailable("Paddle is temporarily unavailable", Duration::from_secs(30))
        .into_response()
}

#[allow(clippy::result_large_err)]
fn configured_provider(
    provider: Option<Arc<dyn PaddleProvider>>,
    config: &AppConfig,
) -> Result<Arc<dyn PaddleProvider>, Response> {
    if config.outbound_http.paddle.checkout_base_url.is_none() {
        return Err(ApiError::service_unavailable(
            "Paddle billing is not configured",
            Duration::from_secs(30),
        )
        .into_response());
    }
    provider.ok_or_else(|| {
        ApiError::service_unavailable("Paddle billing is not configured", Duration::from_secs(30))
            .into_response()
    })
}

fn checkout_url_is_allowed(expected_origin: &str, checkout_url: &str) -> bool {
    let Ok(expected) = reqwest::Url::parse(expected_origin) else {
        return false;
    };
    let Ok(actual) = reqwest::Url::parse(checkout_url) else {
        return false;
    };
    matches!(actual.scheme(), "https" | "http")
        && actual.origin() == expected.origin()
        && actual.username().is_empty()
        && actual.password().is_none()
}

async fn record_action(
    conn: &mut sqlx::PgConnection,
    actor_id: Uuid,
    tenant_id: Uuid,
    action: &str,
    resource_type: &str,
    resource_id: &str,
    details: serde_json::Value,
) -> Result<(), sqlx::Error> {
    audit_log::record_in_tx(
        conn,
        action,
        Some(actor_id),
        Some(tenant_id),
        resource_type,
        Some(resource_id),
        &details,
    )
    .await
}

async fn expire_checkout_intent(
    pool: &PgPool,
    actor_id: Uuid,
    tenant_id: Uuid,
    checkout_id: Uuid,
    reason: &'static str,
) -> Result<bool, sqlx::Error> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let expired = sqlx::query_scalar::<_, Uuid>(
        "UPDATE billing_checkouts SET status='expired' \
         WHERE tenant_id=$1 AND id=$2 AND status='open' AND paddle_transaction_id IS NULL \
         RETURNING plan_id",
    )
    .bind(tenant_id)
    .bind(checkout_id)
    .fetch_optional(work.conn())
    .await?;
    let Some(plan_id) = expired else {
        work.commit().await?;
        return Ok(false);
    };
    record_action(
        work.conn(),
        actor_id,
        tenant_id,
        "billing_checkout.intent_expired",
        "billing_checkout",
        &checkout_id.to_string(),
        serde_json::json!({"plan_id":plan_id,"reason":reason}),
    )
    .await?;
    work.commit().await?;
    metrics::counter!("billing_checkout_intents_expired_total", "reason" => reason).increment(1);
    Ok(true)
}

enum RetireCheckoutError {
    LostReservation,
    LiveSubscription,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for RetireCheckoutError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

async fn retire_checkout_and_create_intent(
    pool: &PgPool,
    actor_id: Uuid,
    tenant_id: Uuid,
    old_checkout_id: Uuid,
    plan_id: Uuid,
    expires_at: DateTime<Utc>,
) -> Result<Uuid, RetireCheckoutError> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(tenant_id.to_string())
        .execute(work.conn())
        .await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tenant_subscriptions WHERE tenant_id=$1 AND source='paddle' AND paddle_status IS DISTINCT FROM 'canceled')",
    )
    .bind(tenant_id)
    .fetch_one(work.conn())
    .await?;
    if live {
        work.commit().await?;
        return Err(RetireCheckoutError::LiveSubscription);
    }
    let retired = sqlx::query("UPDATE billing_checkouts SET status='expired' WHERE tenant_id=$1 AND id=$2 AND status='open'")
        .bind(tenant_id).bind(old_checkout_id).execute(work.conn()).await?;
    if retired.rows_affected() != 1 {
        work.commit().await?;
        return Err(RetireCheckoutError::LostReservation);
    }
    record_action(
        work.conn(),
        actor_id,
        tenant_id,
        "billing_checkout.intent_expired",
        "billing_checkout",
        &old_checkout_id.to_string(),
        serde_json::json!({"reason":"provider_transaction_gone"}),
    )
    .await?;
    let checkout_id: Uuid = sqlx::query_scalar("INSERT INTO billing_checkouts(tenant_id,plan_id,status,expires_at) VALUES ($1,$2,'open',$3) RETURNING id")
        .bind(tenant_id).bind(plan_id).bind(expires_at).fetch_one(work.conn()).await?;
    record_action(
        work.conn(),
        actor_id,
        tenant_id,
        "billing_checkout.requested",
        "billing_checkout",
        &checkout_id.to_string(),
        serde_json::json!({"plan_id":plan_id,"recovered":true}),
    )
    .await?;
    work.commit().await?;
    Ok(checkout_id)
}

fn replacement_checkout_error(error: RetireCheckoutError) -> Response {
    match error {
        RetireCheckoutError::LiveSubscription => {
            ApiError::conflict("A live Paddle subscription already exists").into_response()
        }
        RetireCheckoutError::LostReservation => {
            ApiError::conflict("A checkout for this plan is already being created").into_response()
        }
        RetireCheckoutError::Database(error) => {
            ApiError::internal_error_from("Billing request failed", &error).into_response()
        }
    }
}

async fn expire_unmapped_checkout_intent(
    pool: &PgPool,
    actor_id: Uuid,
    tenant_id: Uuid,
    checkout_id: Uuid,
) {
    if let Err(error) = expire_checkout_intent(
        pool,
        actor_id,
        tenant_id,
        checkout_id,
        "transaction_mapping_failed",
    )
    .await
    {
        tracing::warn!(error=%error, checkout_id=%checkout_id, "failed to expire unmapped checkout intent");
    }
}

struct CheckoutIntentToCreate<'a> {
    actor_id: Uuid,
    tenant_id: Uuid,
    checkout_id: Uuid,
    price_id: &'a str,
    checkout_origin: &'a str,
    expires_at: DateTime<Utc>,
}

async fn create_checkout_for_intent(
    pool: &PgPool,
    provider: &dyn PaddleProvider,
    intent: CheckoutIntentToCreate<'_>,
) -> Response {
    let CheckoutIntentToCreate {
        actor_id,
        tenant_id,
        checkout_id,
        price_id,
        checkout_origin,
        expires_at,
    } = intent;
    let created = match provider.create_checkout(price_id).await {
        Ok(checkout) => checkout,
        Err(error) => {
            let _ =
                expire_checkout_intent(pool, actor_id, tenant_id, checkout_id, "provider_error")
                    .await;
            return provider_unavailable(error);
        }
    };
    let Some(url) = created.url else {
        let _ = expire_checkout_intent(
            pool,
            actor_id,
            tenant_id,
            checkout_id,
            "missing_checkout_url",
        )
        .await;
        return provider_unavailable(ProviderError::InvalidResponse);
    };
    if !checkout_url_is_allowed(checkout_origin, &url) {
        let _ = expire_checkout_intent(
            pool,
            actor_id,
            tenant_id,
            checkout_id,
            "invalid_checkout_origin",
        )
        .await;
        return ApiError::service_unavailable(
            "Paddle returned an invalid checkout link",
            Duration::from_secs(30),
        )
        .into_response();
    }
    let mut work = match db::UnitOfWork::begin_for_tenant(pool, tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            expire_unmapped_checkout_intent(pool, actor_id, tenant_id, checkout_id).await;
            return ApiError::internal_error_from("Billing mapping failed", &error).into_response();
        }
    };
    let mapped = sqlx::query("UPDATE billing_checkouts SET paddle_transaction_id=$3 WHERE tenant_id=$1 AND id=$2 AND status='open' AND paddle_transaction_id IS NULL")
        .bind(tenant_id).bind(checkout_id).bind(&created.transaction_id).execute(work.conn()).await;
    match mapped {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => {
            drop(work);
            expire_unmapped_checkout_intent(pool, actor_id, tenant_id, checkout_id).await;
            return ApiError::internal_error("Billing mapping failed").into_response();
        }
        Err(error) => {
            drop(work);
            expire_unmapped_checkout_intent(pool, actor_id, tenant_id, checkout_id).await;
            return ApiError::internal_error_from("Billing mapping failed", &error).into_response();
        }
    }
    if let Err(error) = record_action(
        work.conn(),
        actor_id,
        tenant_id,
        "billing_checkout.opened",
        "billing_checkout",
        &checkout_id.to_string(),
        serde_json::json!({"recovered":true}),
    )
    .await
    {
        drop(work);
        expire_unmapped_checkout_intent(pool, actor_id, tenant_id, checkout_id).await;
        return ApiError::internal_error_from("Billing audit failed", &error).into_response();
    }
    if let Err(error) = work.commit().await {
        expire_unmapped_checkout_intent(pool, actor_id, tenant_id, checkout_id).await;
        return ApiError::internal_error_from("Billing mapping failed", &error).into_response();
    }
    (
        StatusCode::CREATED,
        Json(model::CheckoutResponse {
            checkout_url: url,
            expires_at,
        }),
    )
        .into_response()
}

async fn expire_abandoned_checkout_intents(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    actor_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let expired: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "UPDATE billing_checkouts SET status='expired' \
         WHERE tenant_id=$1 AND status='open' AND paddle_transaction_id IS NULL \
           AND created_at <= now()-interval '2 minutes' \
         RETURNING id,plan_id",
    )
    .bind(tenant_id)
    .fetch_all(&mut *conn)
    .await?;
    for (checkout_id, plan_id) in &expired {
        record_action(
            conn,
            actor_id,
            tenant_id,
            "billing_checkout.intent_expired",
            "billing_checkout",
            &checkout_id.to_string(),
            serde_json::json!({"plan_id":plan_id,"reason":"abandoned_intent"}),
        )
        .await?;
    }
    if !expired.is_empty() {
        metrics::counter!("billing_checkout_intents_expired_total", "reason" => "abandoned_intent")
            .increment(expired.len() as u64);
    }
    Ok(expired.len() as u64)
}

#[utoipa::path(
    get,
    path = "/tenant/billing/plans",
    tag = "billing",
    operation_id = "list_tenant_billing_plans",
    summary = "List purchasable plans and the tenant's current plan",
    responses(
        (status = 200, description = "Purchasable tenant plans.", body = model::TenantPlansResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle billing is not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn list_tenant_plans(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
) -> Response {
    if let Err(response) = configured_provider(provider, &config) {
        return response;
    }
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Billing query failed", &error).into_response()
        }
    };
    let current_plan_id: Uuid =
        match sqlx::query_scalar("SELECT plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(ctx.tenant_id)
            .fetch_optional(work.conn())
            .await
        {
            Ok(Some(id)) => id,
            Ok(None) => match sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default")
                .fetch_one(work.conn())
                .await
            {
                Ok(id) => id,
                Err(error) => {
                    return ApiError::internal_error_from("Billing query failed", &error)
                        .into_response()
                }
            },
            Err(error) => {
                return ApiError::internal_error_from("Billing query failed", &error)
                    .into_response()
            }
        };
    let pending: Option<PendingPlanRow> = match sqlx::query_as(
        "SELECT s.pending_plan_id,p.name,s.pending_plan_effective_at,s.pending_plan_confirmed_at \
         FROM tenant_subscriptions s JOIN billing_plans p ON p.id=s.pending_plan_id \
         WHERE s.tenant_id=$1 AND s.pending_plan_id IS NOT NULL \
           AND s.pending_plan_effective_at > now()",
    )
    .bind(ctx.tenant_id)
    .fetch_optional(work.conn())
    .await
    {
        Ok(value) => value,
        Err(error) => {
            return ApiError::internal_error_from("Billing query failed", &error).into_response()
        }
    };
    let plans: Result<Vec<model::TenantPlanDto>, sqlx::Error> = sqlx::query_as(
        "SELECT p.id,p.name,p.monthly_price_cents,p.token_allowance,p.conversation_allowance, \
         p.id=$1 AS current, COALESCE(p.id=$2, false) AS pending \
         FROM billing_plans p WHERE (p.status='active' AND p.provider_price_id IS NOT NULL) \
           OR p.id=$1 OR p.id=$2 \
         ORDER BY p.monthly_price_cents,p.id",
    )
    .bind(current_plan_id)
    .bind(pending.as_ref().map(|change| change.0))
    .fetch_all(work.conn())
    .await;
    if let Err(error) = work.commit().await {
        return ApiError::internal_error_from("Billing query failed", &error).into_response();
    }
    let plans = match plans {
        Ok(plans) => plans,
        Err(error) => {
            return ApiError::internal_error_from("Billing query failed", &error).into_response()
        }
    };
    let pending_change =
        pending.map(
            |(plan_id, plan_name, effective_at, confirmed_at)| model::PendingPlanDto {
                plan_id,
                plan_name,
                effective_at,
                confirmed: confirmed_at.is_some(),
            },
        );
    (
        StatusCode::OK,
        Json(model::TenantPlansResponse {
            plans,
            current_plan_id,
            pending_change,
        }),
    )
        .into_response()
}

#[utoipa::path(
    post,
    path = "/tenant/billing/checkout",
    tag = "billing",
    operation_id = "create_tenant_billing_checkout",
    summary = "Create or resume a Paddle checkout",
    request_body = model::CheckoutRequest,
    responses(
        (status = 200, description = "Reused checkout URL.", body = model::CheckoutResponse),
        (status = 201, description = "Created checkout URL.", body = model::CheckoutResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 404, description = "Plan not found", body = kernel::ErrorEnvelope),
        (status = 409, description = "Plan unavailable, checkout already paid, a live Paddle subscription exists, or another request is creating a checkout", body = kernel::ErrorEnvelope),
        (status = 422, description = "Invalid checkout request", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn create_checkout(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
    kernel::ApiJson(request): kernel::ApiJson<model::CheckoutRequest>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    if let Err(response) = limit_paddle_action(limiter.as_ref(), ctx.tenant_id).await {
        return response;
    }
    let checkout_origin = config
        .outbound_http
        .paddle
        .checkout_base_url
        .as_deref()
        .unwrap_or_default();
    let expires_at = Utc::now() + ChronoDuration::hours(24);
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Billing request failed", &error).into_response()
        }
    };
    if let Err(error) = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(ctx.tenant_id.to_string())
        .execute(work.conn())
        .await
    {
        return ApiError::internal_error_from("Billing request failed", &error).into_response();
    }
    let plan: Option<String> = match sqlx::query_scalar(
        "SELECT name FROM billing_plans WHERE id=$1 AND status='active' AND provider_price_id IS NOT NULL",
    )
    .bind(request.plan_id)
    .fetch_optional(work.conn())
    .await
    {
        Ok(plan) => plan,
        Err(error) => return ApiError::internal_error_from("Billing query failed", &error).into_response(),
    };
    let Some(plan_name) = plan else {
        let exists: bool =
            match sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM billing_plans WHERE id=$1)")
                .bind(request.plan_id)
                .fetch_one(work.conn())
                .await
            {
                Ok(exists) => exists,
                Err(error) => {
                    return ApiError::internal_error_from("Billing query failed", &error)
                        .into_response()
                }
            };
        return if exists {
            ApiError::conflict("This plan is not available for purchase").into_response()
        } else {
            ApiError::not_found("Plan not found").into_response()
        };
    };
    let price_id: String =
        match sqlx::query_scalar("SELECT provider_price_id FROM billing_plans WHERE id=$1")
            .bind(request.plan_id)
            .fetch_one(work.conn())
            .await
        {
            Ok(price_id) => price_id,
            Err(error) => {
                return ApiError::internal_error_from("Billing query failed", &error)
                    .into_response()
            }
        };
    let live: bool = match sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tenant_subscriptions WHERE tenant_id=$1 AND source='paddle' AND paddle_status IS DISTINCT FROM 'canceled')",
    )
    .bind(ctx.tenant_id)
    .fetch_one(work.conn())
    .await
    {
        Ok(live) => live,
        Err(error) => return ApiError::internal_error_from("Billing query failed", &error).into_response(),
    };
    if live {
        return ApiError::conflict("A live Paddle subscription already exists").into_response();
    }
    if let Err(error) =
        expire_abandoned_checkout_intents(work.conn(), ctx.tenant_id, principal.user_id).await
    {
        return ApiError::internal_error_from("Billing request failed", &error).into_response();
    }
    if let Err(error) = sqlx::query(
        "UPDATE billing_checkouts SET status='expired' WHERE tenant_id=$1 AND status='open' AND expires_at<=now()",
    )
    .bind(ctx.tenant_id)
    .execute(work.conn())
    .await
    {
        return ApiError::internal_error_from("Billing request failed", &error).into_response();
    }
    let existing: Option<(Uuid, Option<String>, DateTime<Utc>)> = match sqlx::query_as(
        "SELECT id,paddle_transaction_id,expires_at FROM billing_checkouts \
         WHERE tenant_id=$1 AND plan_id=$2 AND status='open' AND created_at>now()-interval '24 hours' \
           AND expires_at>now() \
         ORDER BY created_at DESC,id DESC LIMIT 1 FOR UPDATE",
    )
    .bind(ctx.tenant_id)
    .bind(request.plan_id)
    .fetch_optional(work.conn())
    .await
    {
        Ok(row) => row,
        Err(error) => return ApiError::internal_error_from("Billing query failed", &error).into_response(),
    };
    let checkout_id = if let Some((checkout_id, transaction_id, existing_expires_at)) = existing {
        let Some(transaction_id) = transaction_id else {
            if let Err(error) = work.commit().await {
                return ApiError::internal_error_from("Billing request failed", &error)
                    .into_response();
            }
            return ApiError::conflict("A checkout for this plan is already being created")
                .into_response();
        };
        if let Err(error) = work.commit().await {
            return ApiError::internal_error_from("Billing request failed", &error).into_response();
        }
        let checkout = match provider.checkout(&transaction_id).await {
            Ok(checkout) if matches!(checkout.status.as_deref(), Some("paid" | "completed")) => {
                return ApiError::conflict("This checkout has already been paid").into_response();
            }
            Ok(checkout) if checkout.status.as_deref() == Some("canceled") => {
                match retire_checkout_and_create_intent(
                    &pool,
                    principal.user_id,
                    ctx.tenant_id,
                    checkout_id,
                    request.plan_id,
                    expires_at,
                )
                .await
                {
                    Ok(id) => {
                        return create_checkout_for_intent(
                            &pool,
                            provider.as_ref(),
                            CheckoutIntentToCreate {
                                actor_id: principal.user_id,
                                tenant_id: ctx.tenant_id,
                                checkout_id: id,
                                price_id: &price_id,
                                checkout_origin,
                                expires_at,
                            },
                        )
                        .await
                    }
                    Err(error) => return replacement_checkout_error(error),
                }
            }
            Ok(checkout) => checkout,
            Err(ProviderError::HttpStatus(404)) => {
                match retire_checkout_and_create_intent(
                    &pool,
                    principal.user_id,
                    ctx.tenant_id,
                    checkout_id,
                    request.plan_id,
                    expires_at,
                )
                .await
                {
                    Ok(id) => {
                        return create_checkout_for_intent(
                            &pool,
                            provider.as_ref(),
                            CheckoutIntentToCreate {
                                actor_id: principal.user_id,
                                tenant_id: ctx.tenant_id,
                                checkout_id: id,
                                price_id: &price_id,
                                checkout_origin,
                                expires_at,
                            },
                        )
                        .await
                    }
                    Err(error) => return replacement_checkout_error(error),
                }
            }
            Err(error) => return provider_unavailable(error),
        };
        let Some(checkout_url) = checkout.url else {
            return provider_unavailable(ProviderError::InvalidResponse);
        };
        if !checkout_url_is_allowed(checkout_origin, &checkout_url) {
            return ApiError::service_unavailable(
                "Paddle returned an invalid checkout link",
                Duration::from_secs(30),
            )
            .into_response();
        }
        let mut audit = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
            Ok(work) => work,
            Err(error) => {
                return ApiError::internal_error_from("Billing audit failed", &error)
                    .into_response()
            }
        };
        if let Err(error) = record_action(
            audit.conn(),
            principal.user_id,
            ctx.tenant_id,
            "billing_checkout.opened",
            "billing_checkout",
            &checkout_id.to_string(),
            serde_json::json!({"plan_id":request.plan_id,"reused":true}),
        )
        .await
        {
            return ApiError::internal_error_from("Billing audit failed", &error).into_response();
        }
        if let Err(error) = audit.commit().await {
            return ApiError::internal_error_from("Billing audit failed", &error).into_response();
        }
        return (
            StatusCode::OK,
            Json(model::CheckoutResponse {
                checkout_url,
                expires_at: existing_expires_at,
            }),
        )
            .into_response();
    } else {
        let checkout_id: Uuid = match sqlx::query_scalar(
            "INSERT INTO billing_checkouts(tenant_id,plan_id,status,expires_at) VALUES ($1,$2,'open',$3) RETURNING id",
        )
        .bind(ctx.tenant_id)
        .bind(request.plan_id)
        .bind(expires_at)
        .fetch_one(work.conn())
        .await
        {
            Ok(id) => id,
            Err(error) => return ApiError::internal_error_from("Billing request failed", &error).into_response(),
        };
        if let Err(error) = record_action(
            work.conn(),
            principal.user_id,
            ctx.tenant_id,
            "billing_checkout.requested",
            "billing_checkout",
            &checkout_id.to_string(),
            serde_json::json!({"plan_id":request.plan_id}),
        )
        .await
        {
            return ApiError::internal_error_from("Billing audit failed", &error).into_response();
        }
        if let Err(error) = work.commit().await {
            return ApiError::internal_error_from("Billing request failed", &error).into_response();
        }
        checkout_id
    };
    let created = match provider.create_checkout(&price_id).await {
        Ok(checkout) => checkout,
        Err(error) => {
            if let Err(cleanup_error) = expire_checkout_intent(
                &pool,
                principal.user_id,
                ctx.tenant_id,
                checkout_id,
                "provider_error",
            )
            .await
            {
                tracing::warn!(error=%cleanup_error, checkout_id=%checkout_id, "failed to expire checkout intent after Paddle error");
            }
            return provider_unavailable(error);
        }
    };
    let Some(created_url) = created.url else {
        if let Err(error) = expire_checkout_intent(
            &pool,
            principal.user_id,
            ctx.tenant_id,
            checkout_id,
            "missing_checkout_url",
        )
        .await
        {
            tracing::warn!(error=%error, checkout_id=%checkout_id, "failed to expire checkout intent after missing Paddle URL");
        }
        return provider_unavailable(ProviderError::InvalidResponse);
    };
    if !checkout_url_is_allowed(checkout_origin, &created_url) {
        if let Err(error) = expire_checkout_intent(
            &pool,
            principal.user_id,
            ctx.tenant_id,
            checkout_id,
            "invalid_checkout_origin",
        )
        .await
        {
            tracing::warn!(error=%error, checkout_id=%checkout_id, "failed to expire checkout intent after invalid Paddle link");
        }
        return ApiError::service_unavailable(
            "Paddle returned an invalid checkout link",
            Duration::from_secs(30),
        )
        .into_response();
    }
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            if let Err(cleanup_error) = expire_checkout_intent(
                &pool,
                principal.user_id,
                ctx.tenant_id,
                checkout_id,
                "transaction_mapping_failed",
            )
            .await
            {
                tracing::warn!(error=%cleanup_error, checkout_id=%checkout_id, "failed to expire checkout intent after mapping unit-of-work error");
            }
            return ApiError::internal_error_from("Billing mapping failed", &error).into_response();
        }
    };
    let update = sqlx::query(
        "UPDATE billing_checkouts SET paddle_transaction_id=$3 WHERE tenant_id=$1 AND id=$2 AND status='open' AND paddle_transaction_id IS NULL",
    )
    .bind(ctx.tenant_id)
    .bind(checkout_id)
    .bind(&created.transaction_id)
    .execute(work.conn())
    .await;
    let rows_affected = match update {
        Ok(result) => result.rows_affected(),
        Err(error) => {
            drop(work);
            if let Err(cleanup_error) = expire_checkout_intent(
                &pool,
                principal.user_id,
                ctx.tenant_id,
                checkout_id,
                "transaction_mapping_failed",
            )
            .await
            {
                tracing::warn!(error=%cleanup_error, checkout_id=%checkout_id, "failed to expire checkout intent after transaction mapping error");
            }
            return ApiError::internal_error_from("Billing mapping failed", &error).into_response();
        }
    };
    if rows_affected != 1 {
        drop(work);
        if let Err(cleanup_error) = expire_checkout_intent(
            &pool,
            principal.user_id,
            ctx.tenant_id,
            checkout_id,
            "transaction_mapping_failed",
        )
        .await
        {
            tracing::warn!(error=%cleanup_error, checkout_id=%checkout_id, "failed to expire checkout intent after missing transaction mapping");
        }
        return ApiError::internal_error("Billing mapping failed").into_response();
    }
    if let Err(error) = record_action(
        work.conn(),
        principal.user_id,
        ctx.tenant_id,
        "billing_checkout.opened",
        "billing_checkout",
        &checkout_id.to_string(),
        serde_json::json!({"plan_id":request.plan_id,"reused":false}),
    )
    .await
    {
        drop(work);
        if let Err(cleanup_error) = expire_checkout_intent(
            &pool,
            principal.user_id,
            ctx.tenant_id,
            checkout_id,
            "transaction_mapping_failed",
        )
        .await
        {
            tracing::warn!(error=%cleanup_error, checkout_id=%checkout_id, "failed to expire checkout intent after audit failure");
        }
        return ApiError::internal_error_from("Billing audit failed", &error).into_response();
    }
    if let Err(error) = work.commit().await {
        if let Err(cleanup_error) = expire_checkout_intent(
            &pool,
            principal.user_id,
            ctx.tenant_id,
            checkout_id,
            "transaction_mapping_failed",
        )
        .await
        {
            tracing::warn!(error=%cleanup_error, checkout_id=%checkout_id, "failed to expire checkout intent after mapping commit failure");
        }
        return ApiError::internal_error_from("Billing mapping failed", &error).into_response();
    }
    let _ = plan_name;
    (
        StatusCode::CREATED,
        Json(model::CheckoutResponse {
            checkout_url: created_url,
            expires_at,
        }),
    )
        .into_response()
}

#[derive(Clone)]
struct ChangeContext {
    subscription_id: Uuid,
    paddle_subscription_id: String,
    raw_status: String,
    plan_id: Uuid,
    plan_price: i32,
    next_billed_at: Option<DateTime<Utc>>,
    pending_plan_id: Option<Uuid>,
    pending_requested_at: Option<DateTime<Utc>>,
    pending_effective_at: Option<DateTime<Utc>>,
    pending_confirmed_at: Option<DateTime<Utc>>,
    pending_undo_requested_at: Option<DateTime<Utc>>,
}

async fn change_context(
    pool: &PgPool,
    tenant_id: Uuid,
    target_plan_id: Uuid,
) -> Result<(ChangeContext, (String, i32, String)), Response> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(|error| {
            ApiError::internal_error_from("Billing query failed", &error).into_response()
        })?;
    let current: Option<ChangeSubscriptionRow> = sqlx::query_as(
        "SELECT s.id,s.paddle_subscription_id,s.paddle_status,s.plan_id,p.monthly_price_cents, \
                s.next_billed_at,s.pending_plan_id,s.pending_plan_requested_at,s.pending_plan_effective_at, \
                s.pending_plan_confirmed_at,s.pending_plan_undo_requested_at \
         FROM tenant_subscriptions s JOIN billing_plans p ON p.id=s.plan_id \
         WHERE s.tenant_id=$1 AND s.source='paddle' AND s.paddle_subscription_id IS NOT NULL \
         FOR UPDATE OF s",
    )
    .bind(tenant_id)
    .fetch_optional(work.conn())
    .await
    .map_err(|error| {
        ApiError::internal_error_from("Billing query failed", &error).into_response()
    })?;
    let Some((
        subscription_id,
        paddle_subscription_id,
        raw_status,
        plan_id,
        plan_price,
        next_billed_at,
        pending_plan_id,
        pending_requested_at,
        pending_effective_at,
        pending_confirmed_at,
        pending_undo_requested_at,
    )) = current
    else {
        return Err(
            ApiError::conflict("A Paddle subscription is required for this action").into_response(),
        );
    };
    if raw_status == "canceled" {
        return Err(ApiError::conflict("The Paddle subscription is canceled").into_response());
    }
    let target: Option<(String, i32, String)> = sqlx::query_as(
        "SELECT name,monthly_price_cents,provider_price_id FROM billing_plans \
         WHERE id=$1 AND status='active' AND provider_price_id IS NOT NULL",
    )
    .bind(target_plan_id)
    .fetch_optional(work.conn())
    .await
    .map_err(|error| {
        ApiError::internal_error_from("Billing query failed", &error).into_response()
    })?;
    let Some(target) = target else {
        return Err(ApiError::conflict("This plan is not available for purchase").into_response());
    };
    work.commit().await.map_err(|error| {
        ApiError::internal_error_from("Billing query failed", &error).into_response()
    })?;
    Ok((
        ChangeContext {
            subscription_id,
            paddle_subscription_id,
            raw_status,
            plan_id,
            plan_price,
            next_billed_at,
            pending_plan_id,
            pending_requested_at,
            pending_effective_at,
            pending_confirmed_at,
            pending_undo_requested_at,
        },
        target,
    ))
}

#[allow(clippy::result_large_err)]
fn validate_change_window(context: &ChangeContext, now: DateTime<Utc>) -> Result<(), Response> {
    if context.raw_status == "past_due" {
        return Err(ApiError::conflict("Plan changes are unavailable while payment is past due")
            .with_details(vec![kernel::ErrorDetail {
                field: "payment_method".into(),
                code: "update_payment_method".into(),
                message: "Use /tenant/billing/subscription/payment-method to update the payment method".into(),
            }])
            .into_response());
    }
    if !matches!(context.raw_status.as_str(), "active" | "trialing") {
        return Err(
            ApiError::conflict("Plan changes require an active Paddle subscription")
                .into_response(),
        );
    }
    if context
        .next_billed_at
        .is_some_and(|next| next <= now + ChronoDuration::minutes(30))
    {
        return Err(renewal_window_conflict());
    }
    if context.pending_plan_id.is_some()
        && !(context.pending_confirmed_at.is_none()
            && context.pending_undo_requested_at.is_none()
            && context
                .pending_effective_at
                .is_some_and(|effective_at| effective_at <= now)
            && context
                .pending_requested_at
                .is_some_and(|requested_at| requested_at < now - ChronoDuration::minutes(2)))
    {
        return Err(ApiError::conflict("A plan downgrade is already pending").into_response());
    }
    Ok(())
}

fn renewal_window_conflict() -> Response {
    ApiError::conflict("Plan changes are unavailable within 30 minutes of renewal")
        .with_details(vec![kernel::ErrorDetail {
            field: "payment_method".into(),
            code: "update_payment_method".into(),
            message: "Use /tenant/billing/subscription/payment-method to update the payment method"
                .into(),
        }])
        .into_response()
}

async fn preview_change(
    pool: &PgPool,
    tenant_id: Uuid,
    plan_id: Uuid,
    provider: &dyn PaddleProvider,
    limiter: &dyn RateLimiter,
) -> Result<(ChangeContext, String, model::PlanChangePreviewDto), Response> {
    limit_paddle_action(limiter, tenant_id).await?;
    let (context, (plan_name, target_price, target_price_id)) =
        change_context(pool, tenant_id, plan_id).await?;
    let now = Utc::now();
    validate_change_window(&context, now)?;
    if plan_id == context.plan_id {
        return Err(ApiError::conflict("The selected plan is already current").into_response());
    }
    let kind = if target_price < context.plan_price {
        model::PlanChangeKind::Downgrade
    } else {
        model::PlanChangeKind::Immediate
    };
    let mode = match kind {
        model::PlanChangeKind::Downgrade => ProrationMode::DoNotBill,
        model::PlanChangeKind::Immediate => ProrationMode::ProratedImmediately,
    };
    let preview = provider
        .preview_subscription_change(&context.paddle_subscription_id, &target_price_id, mode)
        .await
        .map_err(provider_unavailable)?;
    if preview.currency_code != "USD" || preview.amount_due_now_cents < 0 {
        return Err(ApiError::service_unavailable(
            "Paddle returned an invalid billing preview",
            Duration::from_secs(30),
        )
        .into_response());
    }
    let effective_at = match kind {
        model::PlanChangeKind::Downgrade => context.next_billed_at.ok_or_else(|| {
            ApiError::conflict("Paddle has not provided the next billing date").into_response()
        })?,
        model::PlanChangeKind::Immediate => now,
    };
    Ok((
        context,
        plan_name,
        model::PlanChangePreviewDto {
            change_kind: kind,
            amount_due_now_cents: preview.amount_due_now_cents,
            currency_code: preview.currency_code,
            effective_at,
            payment_method_update_path: "/tenant/billing/subscription/payment-method".into(),
        },
    ))
}

#[utoipa::path(
    post,
    path = "/tenant/billing/subscription/change/preview",
    tag = "billing",
    operation_id = "preview_tenant_billing_plan_change",
    summary = "Preview an immediate plan change or scheduled downgrade",
    request_body = model::PlanChangeRequest,
    responses(
        (status = 200, description = "Plan change preview.", body = model::PlanChangePreviewDto),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 409, description = "Plan change is not currently available", body = kernel::ErrorEnvelope),
        (status = 422, description = "Invalid plan", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn preview_plan_change(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
    kernel::ApiJson(request): kernel::ApiJson<model::PlanChangeRequest>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    match preview_change(
        &pool,
        ctx.tenant_id,
        request.plan_id,
        provider.as_ref(),
        limiter.as_ref(),
    )
    .await
    {
        Ok((_, _, preview)) => (StatusCode::OK, Json(preview)).into_response(),
        Err(response) => response,
    }
}

#[utoipa::path(
    post,
    path = "/tenant/billing/subscription/change",
    tag = "billing",
    operation_id = "change_tenant_billing_plan",
    summary = "Change a Paddle subscription plan",
    request_body = model::PlanChangeRequest,
    responses(
        (status = 202, description = "Plan change sent to Paddle.", body = model::PlanChangeResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 409, description = "Plan change is not currently available", body = kernel::ErrorEnvelope),
        (status = 422, description = "Invalid plan", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn change_plan(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
    kernel::ApiJson(request): kernel::ApiJson<model::PlanChangeRequest>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    let (context, plan_name, preview) = match preview_change(
        &pool,
        ctx.tenant_id,
        request.plan_id,
        provider.as_ref(),
        limiter.as_ref(),
    )
    .await
    {
        Ok(value) => value,
        Err(response) => return response,
    };
    let effective_at = preview.effective_at;
    let target_price_id = match load_target_price_id(&pool, ctx.tenant_id, request.plan_id).await {
        Ok(price_id) => price_id,
        Err(response) => return response,
    };
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Plan change request failed", &error)
                .into_response()
        }
    };
    if let Err(error) = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(ctx.tenant_id.to_string())
        .execute(work.conn())
        .await
    {
        return ApiError::internal_error_from("Plan change request failed", &error).into_response();
    }
    let locked_next_billed_at: Option<DateTime<Utc>> = match sqlx::query_scalar(
        "SELECT next_billed_at FROM tenant_subscriptions WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(ctx.tenant_id)
    .bind(context.subscription_id)
    .fetch_optional(work.conn())
    .await
    {
        Ok(Some(next_billed_at)) => next_billed_at,
        Ok(None) => {
            return ApiError::conflict("The subscription changed; reload billing and try again")
                .into_response()
        }
        Err(error) => {
            return ApiError::internal_error_from("Plan change request failed", &error)
                .into_response()
        }
    };
    if matches!(preview.change_kind, model::PlanChangeKind::Downgrade)
        && locked_next_billed_at != Some(effective_at)
    {
        return ApiError::conflict("The subscription changed; reload billing and try again")
            .into_response();
    }
    let saved: Result<Option<DateTime<Utc>>, sqlx::Error> = sqlx::query_scalar(
        "UPDATE tenant_subscriptions SET pending_plan_id=$3,pending_plan_requested_at=clock_timestamp(),
         pending_plan_effective_at=$4,pending_plan_confirmed_at=NULL
         WHERE tenant_id=$1 AND id=$2 AND plan_id=$5
           AND ($6::boolean=false OR next_billed_at IS NOT DISTINCT FROM $4)
           AND pending_plan_undo_requested_at IS NULL
           AND (pending_plan_id IS NULL OR (pending_plan_confirmed_at IS NULL
                AND pending_plan_effective_at <= clock_timestamp()
                AND pending_plan_requested_at < clock_timestamp()-interval '2 minutes'))
           AND paddle_status IN ('active','trialing')
           AND (next_billed_at IS NULL OR next_billed_at > clock_timestamp()+interval '30 minutes')
         RETURNING pending_plan_requested_at",
    )
    .bind(ctx.tenant_id)
    .bind(context.subscription_id)
    .bind(request.plan_id)
    .bind(effective_at)
    .bind(context.plan_id)
    .bind(matches!(preview.change_kind, model::PlanChangeKind::Downgrade))
    .fetch_optional(work.conn())
    .await;
    let intent_token = match saved {
        Ok(Some(token)) => token,
        Ok(None) => {
            return ApiError::conflict("A plan change is already in progress").into_response()
        }
        Err(error) => {
            return ApiError::internal_error_from("Plan change request failed", &error)
                .into_response()
        }
    };
    if let Err(error) = record_action(work.conn(), principal.user_id, ctx.tenant_id, "billing_plan.change_requested", "billing_subscription", &context.subscription_id.to_string(), serde_json::json!({"plan_id":request.plan_id,"change_kind":match preview.change_kind { model::PlanChangeKind::Immediate => "immediate", model::PlanChangeKind::Downgrade => "downgrade" },"effective_at":effective_at})).await {
        return ApiError::internal_error_from("Plan change audit failed", &error).into_response();
    }
    if let Err(error) = work.commit().await {
        return ApiError::internal_error_from("Plan change request failed", &error).into_response();
    }
    let mode = match preview.change_kind {
        model::PlanChangeKind::Immediate => ProrationMode::ProratedImmediately,
        model::PlanChangeKind::Downgrade => ProrationMode::DoNotBill,
    };
    let changed = match provider
        .change_subscription(&context.paddle_subscription_id, &target_price_id, mode)
        .await
    {
        Ok(changed) => changed,
        Err(error) => {
            if matches!(error, ProviderError::HttpStatus(400..=499)) {
                clear_pending_plan(&pool, ctx.tenant_id, context.subscription_id, intent_token)
                    .await;
            }
            return provider_unavailable(error);
        }
    };
    let confirmed = matches!(preview.change_kind, model::PlanChangeKind::Downgrade)
        && changed
            .price_ids
            .iter()
            .any(|price| price == &target_price_id);
    if confirmed {
        let mut confirmation = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
            Ok(work) => work,
            Err(error) => {
                return ApiError::internal_error_from("Plan change confirmation failed", &error)
                    .into_response()
            }
        };
        if let Err(error) = sqlx::query("UPDATE tenant_subscriptions SET pending_plan_confirmed_at=now() WHERE tenant_id=$1 AND id=$2 AND pending_plan_id=$3 AND pending_plan_requested_at=$4").bind(ctx.tenant_id).bind(context.subscription_id).bind(request.plan_id).bind(intent_token).execute(confirmation.conn()).await {
            return ApiError::internal_error_from("Plan change confirmation failed", &error).into_response();
        }
        if let Err(error) = confirmation.commit().await {
            return ApiError::internal_error_from("Plan change confirmation failed", &error)
                .into_response();
        }
    }
    let pending_change = model::PendingPlanDto {
        plan_id: request.plan_id,
        plan_name,
        effective_at,
        confirmed,
    };
    (
        StatusCode::ACCEPTED,
        Json(model::PlanChangeResponse {
            pending_change,
            amount_due_now_cents: preview.amount_due_now_cents,
            currency_code: preview.currency_code,
        }),
    )
        .into_response()
}

async fn load_target_price_id(
    pool: &PgPool,
    tenant_id: Uuid,
    plan_id: Uuid,
) -> Result<String, Response> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(|error| {
            ApiError::internal_error_from("Billing query failed", &error).into_response()
        })?;
    let id: Option<String> = sqlx::query_scalar(
        "SELECT provider_price_id FROM billing_plans WHERE id=$1 AND status='active'",
    )
    .bind(plan_id)
    .fetch_optional(work.conn())
    .await
    .map_err(|error| {
        ApiError::internal_error_from("Billing query failed", &error).into_response()
    })?;
    work.commit().await.map_err(|error| {
        ApiError::internal_error_from("Billing query failed", &error).into_response()
    })?;
    id.ok_or_else(|| ApiError::conflict("This plan is no longer available").into_response())
}

async fn clear_pending_plan(
    pool: &PgPool,
    tenant_id: Uuid,
    subscription_id: Uuid,
    token: DateTime<Utc>,
) {
    if let Ok(mut work) = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await {
        if let Err(error) = sqlx::query("UPDATE tenant_subscriptions SET pending_plan_id=NULL,pending_plan_requested_at=NULL,pending_plan_effective_at=NULL,pending_plan_confirmed_at=NULL WHERE tenant_id=$1 AND id=$2 AND pending_plan_requested_at=$3 AND pending_plan_undo_requested_at IS NULL").bind(tenant_id).bind(subscription_id).bind(token).execute(work.conn()).await {
            tracing::warn!(error=%error, "failed to clear rejected plan change intent");
        } else if let Err(error) = work.commit().await {
            tracing::warn!(error=%error, "failed to commit rejected plan change cleanup");
        }
    }
}

async fn record_plan_undo_failure(
    pool: &PgPool,
    tenant_id: Uuid,
    subscription_id: Uuid,
    token: DateTime<Utc>,
    uncertain: bool,
) {
    if let Ok(mut work) = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await {
        if let Err(error) = sqlx::query(
            "UPDATE tenant_subscriptions SET
               pending_plan_undo_requested_at=CASE WHEN $4 THEN pending_plan_undo_requested_at END,
               pending_plan_undo_recheck_at=CASE WHEN $4 THEN pending_plan_undo_recheck_at END,
               pending_plan_undo_uncertain_at=CASE WHEN $4 THEN clock_timestamp() END
             WHERE tenant_id=$1 AND id=$2 AND pending_plan_undo_requested_at=$3",
        )
        .bind(tenant_id)
        .bind(subscription_id)
        .bind(token)
        .bind(uncertain)
        .execute(work.conn())
        .await
        {
            tracing::warn!(tenant_id=%tenant_id, error=%error, "failed to record plan undo outcome");
        } else if let Err(error) = work.commit().await {
            tracing::warn!(tenant_id=%tenant_id, error=%error, "failed to commit plan undo outcome");
        }
    }
}

#[derive(Clone)]
struct PaddleSubscriptionContext {
    id: Uuid,
    provider_id: String,
    raw_status: String,
    plan_id: Uuid,
    price_id: String,
    next_billed_at: Option<DateTime<Utc>>,
    pending_plan_id: Option<Uuid>,
    pending_requested_at: Option<DateTime<Utc>>,
    cancel_scheduled_at: Option<DateTime<Utc>>,
    cancel_requested_at: Option<DateTime<Utc>>,
}

#[allow(clippy::result_large_err)]
fn cancellation_mode(
    context: &PaddleSubscriptionContext,
) -> Result<(bool, DateTime<Utc>), Response> {
    if context.raw_status == "canceled" {
        return Err(
            ApiError::conflict("The Paddle subscription is already canceled").into_response(),
        );
    }
    if context
        .cancel_requested_at
        .is_some_and(|at| at > Utc::now() - ChronoDuration::minutes(2))
    {
        return Err(
            ApiError::conflict("A cancellation request is already being processed").into_response(),
        );
    }
    if context
        .cancel_scheduled_at
        .is_some_and(|at| at > Utc::now())
    {
        return Err(ApiError::conflict("Cancellation is already scheduled").into_response());
    }
    let paused = context.raw_status == "paused";
    let effective_at = if paused {
        Utc::now()
    } else if let Some(next) = context.next_billed_at {
        next
    } else {
        return Err(
            ApiError::conflict("Paddle has not provided the next billing date").into_response(),
        );
    };
    Ok((paused, effective_at))
}

async fn reserve_cancel_request(
    pool: &PgPool,
    tenant_id: Uuid,
    actor_id: Uuid,
    context: &PaddleSubscriptionContext,
    effective_at: DateTime<Utc>,
    paused: bool,
) -> Result<Option<DateTime<Utc>>, Response> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(|error| {
            ApiError::internal_error_from("Cancellation request failed", &error).into_response()
        })?;
    let token = sqlx::query_scalar(
        "UPDATE tenant_subscriptions SET cancel_requested_at=clock_timestamp(),cancel_requested_effective_at=$3,cancel_undo_requested_at=NULL WHERE tenant_id=$1 AND id=$2 AND paddle_status=$4 AND paddle_subscription_id=$5 AND (cancel_requested_at IS NULL OR cancel_requested_at < clock_timestamp()-interval '2 minutes') AND (cancel_scheduled_at IS NULL OR cancel_scheduled_at <= clock_timestamp()) RETURNING cancel_requested_at",
    )
    .bind(tenant_id)
    .bind(context.id)
    .bind(effective_at)
    .bind(&context.raw_status)
    .bind(&context.provider_id)
    .fetch_optional(work.conn())
    .await
    .map_err(|error| {
        ApiError::internal_error_from("Cancellation request failed", &error).into_response()
    })?;
    let Some(token) = token else {
        return Ok(None);
    };
    record_action(
        work.conn(),
        actor_id,
        tenant_id,
        "billing_subscription.cancel_requested",
        "billing_subscription",
        &context.id.to_string(),
        serde_json::json!({"effective_at":effective_at,"immediate":paused}),
    )
    .await
    .map_err(|error| {
        ApiError::internal_error_from("Cancellation audit failed", &error).into_response()
    })?;
    work.commit().await.map_err(|error| {
        ApiError::internal_error_from("Cancellation request failed", &error).into_response()
    })?;
    Ok(Some(token))
}

async fn paddle_subscription_context(
    pool: &PgPool,
    tenant_id: Uuid,
) -> Result<PaddleSubscriptionContext, Response> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(|error| {
            ApiError::internal_error_from("Billing query failed", &error).into_response()
        })?;
    let row: Option<TenantPaddleSubscriptionRow> = sqlx::query_as(
        "SELECT s.id,s.paddle_subscription_id,s.paddle_status,s.plan_id,p.provider_price_id, \
                s.next_billed_at,s.pending_plan_id,s.pending_plan_requested_at,s.cancel_scheduled_at,s.cancel_requested_at \
         FROM tenant_subscriptions s JOIN billing_plans p ON p.id=s.plan_id \
         WHERE s.tenant_id=$1 AND s.source='paddle' AND s.paddle_subscription_id IS NOT NULL",
    )
    .bind(tenant_id)
    .fetch_optional(work.conn())
    .await
    .map_err(|error| ApiError::internal_error_from("Billing query failed", &error).into_response())?;
    let Some((
        id,
        provider_id,
        raw_status,
        plan_id,
        Some(price_id),
        next_billed_at,
        pending_plan_id,
        pending_requested_at,
        cancel_scheduled_at,
        cancel_requested_at,
    )) = row
    else {
        return Err(
            ApiError::conflict("A Paddle subscription is required for this action").into_response(),
        );
    };
    work.commit().await.map_err(|error| {
        ApiError::internal_error_from("Billing query failed", &error).into_response()
    })?;
    Ok(PaddleSubscriptionContext {
        id,
        provider_id,
        raw_status,
        plan_id,
        price_id,
        next_billed_at,
        pending_plan_id,
        pending_requested_at,
        cancel_scheduled_at,
        cancel_requested_at,
    })
}

#[derive(sqlx::FromRow)]
struct LockedPendingPlanUndo {
    next_billed_at: Option<DateTime<Utc>>,
    pending_plan_effective_at: DateTime<Utc>,
    pending_plan_undo_requested_at: Option<DateTime<Utc>>,
    pending_plan_undo_uncertain_at: Option<DateTime<Utc>>,
}

async fn reserve_plan_undo(
    pool: &PgPool,
    tenant_id: Uuid,
    actor_id: Uuid,
    context: &PaddleSubscriptionContext,
) -> Result<(DateTime<Utc>, DateTime<Utc>, bool), Response> {
    let Some(pending_plan_id) = context.pending_plan_id else {
        return Err(ApiError::conflict("There is no pending plan change to undo").into_response());
    };
    let failed =
        |error| ApiError::internal_error_from("Plan change undo failed", &error).into_response();
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .map_err(failed)?;
    let locked: Option<LockedPendingPlanUndo> = sqlx::query_as(
        "SELECT next_billed_at,pending_plan_effective_at,pending_plan_undo_requested_at,
                pending_plan_undo_uncertain_at
         FROM tenant_subscriptions WHERE tenant_id=$1 AND id=$2 AND pending_plan_id=$3
           AND pending_plan_requested_at=$4 AND paddle_subscription_id=$5 AND plan_id=$6
           AND paddle_status IN ('active','trialing') AND pending_plan_id IS DISTINCT FROM plan_id
         FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(context.id)
    .bind(pending_plan_id)
    .bind(context.pending_requested_at)
    .bind(&context.provider_id)
    .bind(context.plan_id)
    .fetch_optional(work.conn())
    .await
    .map_err(failed)?;
    let Some(locked) = locked else {
        return Err(
            ApiError::conflict("The pending plan change is no longer available").into_response(),
        );
    };
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(work.conn())
        .await
        .map_err(failed)?;
    let effective_at = locked.pending_plan_effective_at;
    if effective_at <= now {
        return Err(
            ApiError::conflict("The pending plan change is already effective").into_response(),
        );
    }
    if locked
        .next_billed_at
        .is_some_and(|next| next <= now + ChronoDuration::minutes(30))
    {
        return Err(renewal_window_conflict());
    }
    if locked.pending_plan_undo_uncertain_at.is_none()
        && locked
            .pending_plan_undo_requested_at
            .is_some_and(|at| at > now - ChronoDuration::minutes(2))
    {
        return Err(ApiError::conflict("An undo is already in progress").into_response());
    }
    let undo_token: Option<DateTime<Utc>> = sqlx::query_scalar(
        "UPDATE tenant_subscriptions
         SET pending_plan_undo_requested_at=$3,pending_plan_undo_uncertain_at=NULL,
             pending_plan_undo_recheck_at=$3::timestamptz+interval '2 minutes'
         WHERE tenant_id=$1 AND id=$2
           AND (next_billed_at IS NULL OR next_billed_at > clock_timestamp()+interval '30 minutes')
         RETURNING pending_plan_undo_requested_at",
    )
    .bind(tenant_id)
    .bind(context.id)
    .bind(now)
    .fetch_optional(work.conn())
    .await
    .map_err(failed)?;
    let Some(undo_token) = undo_token else {
        return Err(renewal_window_conflict());
    };
    record_action(
        work.conn(), actor_id, tenant_id, "billing_plan.change_undo_requested",
        "billing_subscription", &context.id.to_string(),
        serde_json::json!({"reverted_plan_id":context.plan_id,"pending_plan_id":pending_plan_id,"effective_at":effective_at}),
    )
    .await
    .map_err(|error| ApiError::internal_error_from("Plan change audit failed", &error).into_response())?;
    work.commit().await.map_err(failed)?;
    Ok((
        undo_token,
        effective_at,
        locked.pending_plan_undo_requested_at.is_some(),
    ))
}

#[utoipa::path(
    delete,
    path = "/tenant/billing/subscription/pending-change",
    tag = "billing",
    operation_id = "undo_tenant_billing_pending_change",
    summary = "Undo a scheduled plan downgrade",
    responses(
        (status = 200, description = "Pending plan change undone.", body = model::BillingActionResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 409, description = "No pending downgrade to undo", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn undo_pending_change(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    if let Err(response) = limit_paddle_action(limiter.as_ref(), ctx.tenant_id).await {
        return response;
    }
    let context = match paddle_subscription_context(&pool, ctx.tenant_id).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    if !matches!(context.raw_status.as_str(), "active" | "trialing") {
        return ApiError::conflict(
            "A pending plan change can only be undone on an active subscription",
        )
        .into_response();
    }
    let (undo_token, effective_at, retrying_uncertain_undo) =
        match reserve_plan_undo(&pool, ctx.tenant_id, principal.user_id, &context).await {
            Ok(reservation) => reservation,
            Err(response) => return response,
        };
    // Keep the provider call shorter than the two-minute recovery delay.
    let changed = tokio::time::timeout(
        Duration::from_secs(60),
        provider.change_subscription(
            &context.provider_id,
            &context.price_id,
            ProrationMode::DoNotBill,
        ),
    )
    .await
    .unwrap_or(Err(ProviderError::Request));
    match changed {
        Ok(changed)
            if changed.id == context.provider_id
                && changed.price_ids.as_slice() == std::slice::from_ref(&context.price_id) =>
        {
            let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
                Ok(work) => work,
                Err(error) => {
                    return ApiError::internal_error_from("Plan change undo failed", &error)
                        .into_response()
                }
            };
            let completed = sqlx::query(
                "UPDATE tenant_subscriptions SET
                   pending_plan_id=NULL,pending_plan_requested_at=NULL,pending_plan_effective_at=NULL,
                   pending_plan_confirmed_at=NULL,pending_plan_undo_requested_at=NULL,
                   pending_plan_undo_uncertain_at=NULL,pending_plan_undo_recheck_at=NULL,
                   pending_plan_undone_at=GREATEST(pending_plan_undone_at,clock_timestamp())
                 WHERE tenant_id=$1 AND id=$2 AND pending_plan_undo_requested_at=$3",
            ).bind(ctx.tenant_id).bind(context.id).bind(undo_token).execute(work.conn()).await;
            match completed {
                Ok(result) if result.rows_affected() == 0 => {
                    return ApiError::conflict(
                        "The pending plan change was reconciled; reload billing",
                    )
                    .into_response();
                }
                Err(error) => {
                    return ApiError::internal_error_from("Plan change undo failed", &error)
                        .into_response()
                }
                Ok(_) => {}
            }
            if let Err(error) = record_action(
                work.conn(),
                principal.user_id,
                ctx.tenant_id,
                "billing_plan.change_undone",
                "billing_subscription",
                &context.id.to_string(),
                serde_json::json!({"plan_id":context.plan_id}),
            )
            .await
            {
                return ApiError::internal_error_from("Plan change audit failed", &error)
                    .into_response();
            }
            if let Err(error) = work.commit().await {
                return ApiError::internal_error_from("Plan change undo failed", &error)
                    .into_response();
            }
            (
                StatusCode::OK,
                Json(model::BillingActionResponse {
                    status: "undone".into(),
                    effective_at: Some(effective_at),
                }),
            )
                .into_response()
        }
        Ok(_) => {
            record_plan_undo_failure(&pool, ctx.tenant_id, context.id, undo_token, true).await;
            ApiError::service_unavailable(
                "Paddle did not confirm the restored subscription plan",
                Duration::from_secs(30),
            )
            .into_response()
        }
        Err(error) => {
            let uncertain =
                retrying_uncertain_undo || !matches!(error, ProviderError::HttpStatus(400..=499));
            record_plan_undo_failure(&pool, ctx.tenant_id, context.id, undo_token, uncertain).await;
            provider_unavailable(error)
        }
    }
}

#[utoipa::path(
    post,
    path = "/tenant/billing/subscription/cancel",
    tag = "billing",
    operation_id = "schedule_tenant_billing_cancellation",
    summary = "Cancel a Paddle subscription at its next renewal",
    responses(
        (status = 202, description = "Cancellation scheduled.", body = model::BillingActionResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 409, description = "Subscription cannot be canceled", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn cancel_subscription(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    if let Err(response) = limit_paddle_action(limiter.as_ref(), ctx.tenant_id).await {
        return response;
    }
    let mut context = match paddle_subscription_context(&pool, ctx.tenant_id).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let mut reservation = None;
    for attempt in 0..2 {
        let (paused, effective_at) = match cancellation_mode(&context) {
            Ok(mode) => mode,
            Err(response) => return response,
        };
        match reserve_cancel_request(
            &pool,
            ctx.tenant_id,
            principal.user_id,
            &context,
            effective_at,
            paused,
        )
        .await
        {
            Ok(Some(token)) => {
                reservation = Some((token, paused, effective_at));
                break;
            }
            Ok(None) if attempt == 0 => {
                context = match paddle_subscription_context(&pool, ctx.tenant_id).await {
                    Ok(context) => context,
                    Err(response) => return response,
                };
            }
            Ok(None) => {
                return ApiError::conflict("The subscription changed; try again").into_response()
            }
            Err(response) => return response,
        }
    }
    let Some((cancel_token, paused, effective_at)) = reservation else {
        return ApiError::conflict("The subscription changed; try again").into_response();
    };
    match provider
        .cancel_at_period_end(
            &context.provider_id,
            if paused {
                "immediately"
            } else {
                "next_billing_period"
            },
        )
        .await
    {
        Ok(provider_effective_at) => {
            let final_date = provider_effective_at.unwrap_or(effective_at);
            let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
                Ok(work) => work,
                Err(error) => {
                    return ApiError::internal_error_from("Cancellation schedule failed", &error)
                        .into_response()
                }
            };
            if let Err(error) = sqlx::query("UPDATE tenant_subscriptions SET cancel_scheduled_at=CASE WHEN $3 THEN NULL WHEN $4 IS NOT NULL THEN $4 ELSE cancel_scheduled_at END,cancel_requested_at=NULL,cancel_requested_effective_at=NULL,cancel_undo_requested_at=NULL WHERE tenant_id=$1 AND id=$2 AND cancel_requested_at=$5")
                .bind(ctx.tenant_id).bind(context.id).bind(paused).bind(provider_effective_at).bind(cancel_token).execute(work.conn()).await {
                return ApiError::internal_error_from("Cancellation schedule failed", &error).into_response();
            }
            if let Err(error) = work.commit().await {
                return ApiError::internal_error_from("Cancellation schedule failed", &error)
                    .into_response();
            }
            (
                StatusCode::ACCEPTED,
                Json(model::BillingActionResponse {
                    status: if paused {
                        "canceling"
                    } else if provider_effective_at.is_some() {
                        "scheduled"
                    } else {
                        "requested"
                    }
                    .into(),
                    effective_at: if paused || provider_effective_at.is_some() {
                        Some(final_date)
                    } else {
                        None
                    },
                }),
            )
                .into_response()
        }
        Err(error) => {
            if let Ok(mut work) = db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
                if let Err(db_error) = sqlx::query("UPDATE tenant_subscriptions SET cancel_requested_at=NULL,cancel_requested_effective_at=NULL WHERE tenant_id=$1 AND id=$2 AND cancel_requested_at=$3").bind(ctx.tenant_id).bind(context.id).bind(cancel_token).execute(work.conn()).await {
                        tracing::warn!(error=%db_error, "failed to clear rejected cancellation intent");
                    } else if let Err(db_error) = work.commit().await {
                        tracing::warn!(error=%db_error, "failed to commit cancellation intent cleanup");
                    }
            }
            provider_unavailable(error)
        }
    }
}

#[utoipa::path(
    delete,
    path = "/tenant/billing/subscription/cancel",
    tag = "billing",
    operation_id = "undo_tenant_billing_cancellation",
    summary = "Undo a scheduled Paddle subscription cancellation",
    responses(
        (status = 200, description = "Cancellation undone.", body = model::BillingActionResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 409, description = "No scheduled cancellation to undo", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn undo_cancellation(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    if let Err(response) = limit_paddle_action(limiter.as_ref(), ctx.tenant_id).await {
        return response;
    }
    let context = match paddle_subscription_context(&pool, ctx.tenant_id).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    if context.cancel_requested_at.is_some() {
        return ApiError::conflict("A cancellation request is already being processed")
            .into_response();
    }
    let Some(effective_at) = context.cancel_scheduled_at.filter(|at| *at > Utc::now()) else {
        return ApiError::conflict("There is no scheduled cancellation to undo").into_response();
    };
    if context.raw_status == "canceled" {
        return ApiError::conflict("The subscription has already been canceled").into_response();
    }
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Cancellation undo failed", &error)
                .into_response()
        }
    };
    let undo_token: DateTime<Utc> = match sqlx::query_scalar(
        "UPDATE tenant_subscriptions SET cancel_undo_requested_at=clock_timestamp() WHERE tenant_id=$1 AND id=$2 AND cancel_requested_at IS NULL AND cancel_scheduled_at=$3 AND (cancel_undo_requested_at IS NULL OR cancel_undo_requested_at < now()-interval '2 minutes') RETURNING cancel_undo_requested_at",
    ).bind(ctx.tenant_id).bind(context.id).bind(effective_at).fetch_optional(work.conn()).await {
        Ok(Some(token)) => token,
        Ok(None) => return ApiError::conflict("The cancellation changed; reload and retry").into_response(),
        Err(error) => return ApiError::internal_error_from("Cancellation undo failed", &error).into_response(),
    };
    if let Err(error) = record_action(
        work.conn(),
        principal.user_id,
        ctx.tenant_id,
        "billing_subscription.cancel_undo_requested",
        "billing_subscription",
        &context.id.to_string(),
        serde_json::json!({"effective_at":effective_at}),
    )
    .await
    {
        return ApiError::internal_error_from("Cancellation audit failed", &error).into_response();
    }
    if let Err(error) = work.commit().await {
        return ApiError::internal_error_from("Cancellation undo failed", &error).into_response();
    }
    match provider.undo_scheduled_cancel(&context.provider_id).await {
        Ok(_) => {
            let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
                Ok(work) => work,
                Err(error) => {
                    return ApiError::internal_error_from("Cancellation undo failed", &error)
                        .into_response()
                }
            };
            if let Err(error) = sqlx::query("UPDATE tenant_subscriptions SET cancel_scheduled_at=NULL,cancel_undo_requested_at=NULL WHERE tenant_id=$1 AND id=$2 AND cancel_undo_requested_at=$3").bind(ctx.tenant_id).bind(context.id).bind(undo_token).execute(work.conn()).await {
                return ApiError::internal_error_from("Cancellation undo failed", &error).into_response();
            }
            if let Err(error) = record_action(
                work.conn(),
                principal.user_id,
                ctx.tenant_id,
                "billing_subscription.cancel_undone",
                "billing_subscription",
                &context.id.to_string(),
                serde_json::json!({}),
            )
            .await
            {
                return ApiError::internal_error_from("Cancellation audit failed", &error)
                    .into_response();
            }
            if let Err(error) = work.commit().await {
                return ApiError::internal_error_from("Cancellation undo failed", &error)
                    .into_response();
            }
            (
                StatusCode::OK,
                Json(model::BillingActionResponse {
                    status: "active".into(),
                    effective_at: None,
                }),
            )
                .into_response()
        }
        Err(error) => {
            if let Ok(mut work) = db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
                if let Err(db_error) = sqlx::query("UPDATE tenant_subscriptions SET cancel_undo_requested_at=NULL WHERE tenant_id=$1 AND id=$2 AND cancel_undo_requested_at=$3")
                        .bind(ctx.tenant_id)
                        .bind(context.id)
                        .bind(undo_token)
                        .execute(work.conn())
                        .await
                    {
                        tracing::warn!(error=%db_error, "failed to clear rejected cancellation undo intent");
                    } else if let Err(db_error) = work.commit().await {
                        tracing::warn!(error=%db_error, "failed to commit cancellation undo cleanup");
                    }
            }
            provider_unavailable(error)
        }
    }
}

#[utoipa::path(
    post,
    path = "/tenant/billing/subscription/payment-method",
    tag = "billing",
    operation_id = "create_tenant_billing_payment_method_link",
    summary = "Get a Paddle payment method update link",
    responses(
        (status = 200, description = "Payment-method link for an active or past-due automatically collected subscription.", body = model::ProviderLinkResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 409, description = "Subscription cannot update its payment method", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn payment_method_link(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
) -> Response {
    let provider = match configured_provider(provider, &config) {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    if let Err(response) = limit_paddle_action(limiter.as_ref(), ctx.tenant_id).await {
        return response;
    }
    let context = match paddle_subscription_context(&pool, ctx.tenant_id).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    if !matches!(context.raw_status.as_str(), "active" | "past_due") {
        return ApiError::conflict("The Paddle subscription cannot update its payment method")
            .into_response();
    }
    let link = match provider.payment_method_link(&context.provider_id).await {
        Ok(link) => link,
        Err(error) => return provider_unavailable(error),
    };
    let origin = config
        .outbound_http
        .paddle
        .checkout_base_url
        .as_deref()
        .unwrap_or_default();
    if !checkout_url_is_allowed(origin, &link.url) {
        return ApiError::service_unavailable(
            "Paddle returned an invalid payment method link",
            Duration::from_secs(30),
        )
        .into_response();
    }
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Payment method audit failed", &error)
                .into_response()
        }
    };
    if let Err(error) = record_action(
        work.conn(),
        principal.user_id,
        ctx.tenant_id,
        "billing_payment_method.link_issued",
        "billing_subscription",
        &context.id.to_string(),
        serde_json::json!({}),
    )
    .await
    {
        return ApiError::internal_error_from("Payment method audit failed", &error)
            .into_response();
    }
    if let Err(error) = work.commit().await {
        return ApiError::internal_error_from("Payment method audit failed", &error)
            .into_response();
    }
    (
        StatusCode::OK,
        Json(model::ProviderLinkResponse { url: link.url }),
    )
        .into_response()
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct InvoiceQuery {
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(sqlx::FromRow)]
struct InvoiceRow {
    id: Uuid,
    paid_at: DateTime<Utc>,
    total_amount_cents: i64,
    tax_amount_cents: i64,
    currency_code: String,
}

fn make_invoice_cursor(paid_at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}.{}", paid_at.timestamp_micros(), id)
}

fn parse_invoice_cursor(cursor: &str) -> Result<(DateTime<Utc>, Uuid), ()> {
    let (micros, id) = cursor.split_once('.').ok_or(())?;
    let micros = micros.parse::<i64>().map_err(|_| ())?;
    let timestamp = DateTime::from_timestamp(
        micros.div_euclid(1_000_000),
        micros.rem_euclid(1_000_000).checked_mul(1_000).ok_or(())? as u32,
    )
    .ok_or(())?;
    Ok((timestamp, Uuid::parse_str(id).map_err(|_| ())?))
}

#[utoipa::path(
    get,
    path = "/tenant/billing/invoices",
    tag = "billing",
    operation_id = "list_tenant_billing_invoices",
    summary = "List completed billing transactions",
    params(InvoiceQuery),
    responses(
        (status = 200, description = "Invoices newest first.", body = model::InvoiceListResponse),
        (status = 400, description = "Invalid cursor", body = kernel::ErrorEnvelope),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn list_invoices(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Query(query): Query<InvoiceQuery>,
) -> Response {
    let cursor = match query
        .cursor
        .as_deref()
        .map(parse_invoice_cursor)
        .transpose()
    {
        Ok(cursor) => cursor,
        Err(()) => return ApiError::validation_failed("Invalid invoice cursor").into_response(),
    };
    let limit = query.limit.unwrap_or(25).clamp(1, 100) as usize;
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Invoice query failed", &error).into_response()
        }
    };
    let query_result = if let Some((paid_at, id)) = cursor {
        sqlx::query_as::<_, InvoiceRow>(
            "SELECT id,paid_at,total_amount_cents,tax_amount_cents,currency_code \
             FROM billing_transactions WHERE tenant_id=$1 AND (paid_at,id)<($2,$3) \
             ORDER BY paid_at DESC,id DESC LIMIT $4",
        )
        .bind(ctx.tenant_id)
        .bind(paid_at)
        .bind(id)
        .bind(limit as i64 + 1)
        .fetch_all(work.conn())
        .await
    } else {
        sqlx::query_as::<_, InvoiceRow>(
            "SELECT id,paid_at,total_amount_cents,tax_amount_cents,currency_code \
             FROM billing_transactions WHERE tenant_id=$1 \
             ORDER BY paid_at DESC,id DESC LIMIT $2",
        )
        .bind(ctx.tenant_id)
        .bind(limit as i64 + 1)
        .fetch_all(work.conn())
        .await
    };
    let mut rows = match query_result {
        Ok(rows) => rows,
        Err(error) => {
            return ApiError::internal_error_from("Invoice query failed", &error).into_response()
        }
    };
    if let Err(error) = work.commit().await {
        return ApiError::internal_error_from("Invoice query failed", &error).into_response();
    }
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = has_more
        .then(|| {
            rows.last()
                .map(|row| make_invoice_cursor(row.paid_at, row.id))
        })
        .flatten();
    let items = rows
        .into_iter()
        .map(|row| model::InvoiceDto {
            id: row.id,
            paid_at: row.paid_at,
            total_amount_cents: row.total_amount_cents,
            tax_amount_cents: row.tax_amount_cents,
            currency_code: row.currency_code,
            downloadable: row.total_amount_cents > 0,
        })
        .collect();
    (
        StatusCode::OK,
        Json(model::InvoiceListResponse { items, next_cursor }),
    )
        .into_response()
}

#[utoipa::path(
    post,
    path = "/tenant/billing/invoices/{id}/download",
    tag = "billing",
    operation_id = "download_tenant_billing_invoice",
    summary = "Issue a short-lived invoice download link",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Short-lived PDF URL.", body = model::ProviderLinkResponse),
        (status = 401, description = "Unauthenticated", body = kernel::ErrorEnvelope),
        (status = 403, description = "Forbidden", body = kernel::ErrorEnvelope),
        (status = 404, description = "Invoice not found", body = kernel::ErrorEnvelope),
        (status = 429, description = "Billing action rate limit exceeded", body = kernel::ErrorEnvelope),
        (status = 500, description = "Internal server error", body = kernel::ErrorEnvelope),
        (status = 503, description = "Paddle is unavailable or not configured", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn download_invoice(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(principal): Extension<identity::Principal>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Extension(limiter): Extension<Arc<dyn RateLimiter>>,
    Path(id): Path<Uuid>,
) -> Response {
    let provider = match provider {
        Some(provider) => provider,
        None => {
            return ApiError::service_unavailable(
                "Paddle billing is not configured",
                Duration::from_secs(30),
            )
            .into_response()
        }
    };
    if let Err(response) = limit_paddle_action(limiter.as_ref(), ctx.tenant_id).await {
        return response;
    }
    let mut work = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Invoice lookup failed", &error).into_response()
        }
    };
    let transaction: Option<(String, i64)> = match sqlx::query_as(
        "SELECT paddle_transaction_id,total_amount_cents FROM billing_transactions WHERE tenant_id=$1 AND id=$2",
    )
    .bind(ctx.tenant_id)
    .bind(id)
    .fetch_optional(work.conn())
    .await {
        Ok(value) => value,
        Err(error) => return ApiError::internal_error_from("Invoice lookup failed", &error).into_response(),
    };
    let Some((transaction_id, total_amount_cents)) = transaction else {
        return ApiError::not_found("Invoice not found").into_response();
    };
    if total_amount_cents == 0 {
        return ApiError::not_found("Invoice not found").into_response();
    }
    if let Err(error) = work.commit().await {
        return ApiError::internal_error_from("Invoice lookup failed", &error).into_response();
    }
    let link = match provider.invoice_link(&transaction_id).await {
        Ok(link) => link,
        Err(error) => return provider_unavailable(error),
    };
    let mut audit = match db::UnitOfWork::begin_for_tenant(&pool, ctx.tenant_id).await {
        Ok(work) => work,
        Err(error) => {
            return ApiError::internal_error_from("Invoice audit failed", &error).into_response()
        }
    };
    if let Err(error) = record_action(
        audit.conn(),
        principal.user_id,
        ctx.tenant_id,
        "billing_invoice.download_link_issued",
        "billing_transaction",
        &id.to_string(),
        serde_json::json!({}),
    )
    .await
    {
        return ApiError::internal_error_from("Invoice audit failed", &error).into_response();
    }
    if let Err(error) = audit.commit().await {
        return ApiError::internal_error_from("Invoice audit failed", &error).into_response();
    }
    (
        StatusCode::OK,
        Json(model::ProviderLinkResponse { url: link.url }),
    )
        .into_response()
}

/// Keep the provider error mapping exhaustive at the API boundary.
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::SubsecRound;

    #[test]
    fn checkout_and_provider_links_must_match_the_configured_origin() {
        let origin = "https://billing.example.test";
        assert!(checkout_url_is_allowed(
            origin,
            "https://billing.example.test/checkout/txn_123"
        ));
        assert!(!checkout_url_is_allowed(
            origin,
            "https://evil.example.test/checkout"
        ));
        assert!(!checkout_url_is_allowed(
            origin,
            "https://billing.example.test.evil.test/checkout"
        ));
        assert!(!checkout_url_is_allowed(
            origin,
            "https://user@billing.example.test/checkout"
        ));
        assert!(!checkout_url_is_allowed(origin, "javascript:alert(1)"));
    }

    #[test]
    fn invoice_cursor_round_trips_and_rejects_malformed_values() {
        let paid_at = Utc::now().round_subsecs(6);
        let id = Uuid::new_v4();
        let cursor = make_invoice_cursor(paid_at, id);
        let (decoded_time, decoded_id) = parse_invoice_cursor(&cursor).expect("valid cursor");
        assert_eq!(decoded_time, paid_at);
        assert_eq!(decoded_id, id);
        assert!(parse_invoice_cursor("garbage").is_err());
        assert!(parse_invoice_cursor("1.not-a-uuid").is_err());
        assert!(parse_invoice_cursor(
            "999999999999999999999999.00000000-0000-0000-0000-000000000000"
        )
        .is_err());
    }
}
