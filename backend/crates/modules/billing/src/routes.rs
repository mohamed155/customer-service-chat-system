use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use chrono::Utc;
use config::AppConfig;
use kernel::ApiError;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit;
use crate::model;
use crate::queries;
use std::sync::Arc;

#[utoipa::path(
    get,
    path = "/tenant/billing/overview",
    tag = "billing",
    operation_id = "get_billing_overview",
    summary = "Tenant billing overview",
    responses(
        (status = 200, description = "Billing overview for the current period.", body = model::BillingOverviewDto),
        (status = 403, description = "Forbidden — missing billing.view permission."),
        (status = 500, description = "Internal server error."),
    ),
)]
pub async fn get_billing_overview(
    State(pool): State<PgPool>,
    ctx: tenancy::TenantContext,
    Extension(config): Extension<Arc<AppConfig>>,
    Extension(provider): Extension<Option<Arc<dyn crate::application::PaddleProvider>>>,
) -> Response {
    let now = Utc::now();
    let period = queries::current_period(now);
    match async {
        let subscription = queries::effective_plan(&pool, ctx.tenant_id).await?;
        let token_used = queries::token_usage(&pool, ctx.tenant_id, period.0, period.1).await?;
        let conv_used =
            queries::conversation_usage(&pool, ctx.tenant_id, period.0, period.1).await?;
        let lifecycle = queries::tenant_lifecycle(&pool, ctx.tenant_id).await?;
        Ok::<_, sqlx::Error>((subscription, token_used, conv_used, lifecycle))
    }
    .await
    {
        Ok((subscription, token_used, conv_used, lifecycle)) => {
            let tokens = model::metric_usage(token_used, subscription.plan.token_allowance);
            let conversations = model::metric_usage(
                conv_used,
                subscription.plan.conversation_allowance.map(|v| v as i64),
            );
            let pause = crate::domain::policy::subscription_pause(
                &subscription.status,
                subscription.past_due_since,
                subscription.cancel_scheduled_at,
                now,
            );
            let (ai_paused, ai_paused_reason) = if pause.paused {
                (true, pause.reason.map(str::to_owned))
            } else {
                match (tokens.state.as_str(), conversations.state.as_str()) {
                    ("exceeded", _) => (true, Some("token_limit".into())),
                    (_, "exceeded") => (true, Some("conversation_limit".into())),
                    _ => (false, None),
                }
            };
            (
                StatusCode::OK,
                Json(model::BillingOverviewDto {
                    plan: subscription.plan,
                    subscription_status: subscription.status,
                    subscription_source: subscription.source,
                    next_billed_at: lifecycle.next_billed_at,
                    cancel_scheduled_at: lifecycle.cancel_scheduled_at,
                    pending_change: lifecycle.pending_change,
                    plan_purchasable: provider.is_some()
                        && config.outbound_http.paddle.checkout_base_url.is_some()
                        && lifecycle.any_purchasable_plan,
                    pause_at: pause.pause_at,
                    period: model::PeriodDto {
                        start: period.0,
                        end: period.1,
                    },
                    usage: model::UsageDto {
                        tokens,
                        conversations,
                    },
                    ai_paused,
                    ai_paused_reason,
                }),
            )
                .into_response()
        }
        Err(e) => {
            tracing::error!(?e, "get_billing_overview");
            ApiError::internal_error("internal error").into_response()
        }
    }
}

// ── T042: Platform plan-catalog handlers ──────────────────────────────────

#[utoipa::path(
    get,
    path = "/platform/billing/plans",
    tag = "billing",
    operation_id = "list_billing_plans",
    summary = "List all billing plans",
    responses(
        (status = 200, description = "Plan list.", body = model::PlanListResponse),
        (status = 403, description = "Forbidden — missing platform.billing.view permission."),
        (status = 500, description = "Internal server error."),
    ),
)]
pub async fn list_plans(
    State(pool): State<PgPool>,
    Extension(_principal): Extension<identity::Principal>,
) -> Response {
    match queries::list_plans(&pool).await {
        Ok(plans) => (StatusCode::OK, Json(model::PlanListResponse { plans })).into_response(),
        Err(e) => {
            tracing::error!(?e, "list_plans");
            ApiError::internal_error("internal error").into_response()
        }
    }
}

#[utoipa::path(
    post,
    path = "/platform/billing/plans",
    tag = "billing",
    operation_id = "create_billing_plan",
    summary = "Create a billing plan",
    request_body = model::CreatePlanRequest,
    responses(
        (status = 201, description = "Plan created.", body = model::PlanDto),
        (status = 403, description = "Forbidden — missing platform.billing.manage permission."),
        (status = 409, description = "Duplicate plan name."),
        (status = 422, description = "Validation failed."),
        (status = 500, description = "Internal server error."),
    ),
)]
pub async fn create_plan(
    State(pool): State<PgPool>,
    Extension(principal): Extension<identity::Principal>,
    kernel::ApiJson(payload): kernel::ApiJson<model::CreatePlanRequest>,
) -> Response {
    use kernel::ErrorDetail;

    let mut details: Vec<ErrorDetail> = Vec::new();

    if payload.name.trim().is_empty() {
        details.push(ErrorDetail {
            field: "name".into(),
            code: "invalid_value".into(),
            message: "Name must not be empty".into(),
        });
    }
    if payload.monthly_price_cents < 0 {
        details.push(ErrorDetail {
            field: "monthly_price_cents".into(),
            code: "invalid_value".into(),
            message: "Monthly price must be non-negative".into(),
        });
    }
    if payload.token_allowance.is_some_and(|v| v < 0) {
        details.push(ErrorDetail {
            field: "token_allowance".into(),
            code: "invalid_value".into(),
            message: "Token allowance must be non-negative".into(),
        });
    }
    if payload.conversation_allowance.is_some_and(|v| v < 0) {
        details.push(ErrorDetail {
            field: "conversation_allowance".into(),
            code: "invalid_value".into(),
            message: "Conversation allowance must be non-negative".into(),
        });
    }
    if !details.is_empty() {
        return ApiError::unprocessable_entity("Validation failed")
            .with_details(details)
            .into_response();
    }

    let trimmed_name = payload.name.trim().to_string();
    let create_req = model::CreatePlanRequest {
        name: trimmed_name,
        monthly_price_cents: payload.monthly_price_cents,
        token_allowance: payload.token_allowance,
        conversation_allowance: payload.conversation_allowance,
    };

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            return ApiError::internal_error_from("Database transaction begin failed", &e)
                .into_response();
        }
    };

    let plan = match queries::create_plan(&mut tx, &create_req).await {
        Ok(plan) => plan,
        Err(sqlx::Error::Database(dbe)) if dbe.code().as_deref() == Some("23505") => {
            return ApiError::conflict("A plan with this name already exists").into_response();
        }
        Err(e) => {
            return ApiError::internal_error_from("Database insert failed", &e).into_response();
        }
    };

    if let Err(e) = audit::plan_created(&mut tx, principal.user_id, &plan).await {
        return ApiError::internal_error_from("Audit insert failed", &e).into_response();
    }

    if let Err(e) = tx.commit().await {
        return ApiError::internal_error_from("Transaction commit failed", &e).into_response();
    }

    (StatusCode::CREATED, Json(plan)).into_response()
}

#[utoipa::path(
    patch,
    path = "/platform/billing/plans/{plan_id}",
    tag = "billing",
    operation_id = "update_billing_plan",
    summary = "Update a billing plan's status",
    params(
        ("plan_id" = Uuid, Path, description = "Plan ID"),
    ),
    request_body = model::UpdatePlanRequest,
    responses(
        (status = 200, description = "Plan updated.", body = model::PlanDto),
        (status = 403, description = "Forbidden — missing platform.billing.manage permission."),
        (status = 404, description = "Plan not found."),
        (status = 409, description = "Cannot retire the default plan."),
        (status = 422, description = "Invalid status."),
        (status = 500, description = "Internal server error."),
    ),
)]
pub async fn update_plan(
    State(pool): State<PgPool>,
    Extension(principal): Extension<identity::Principal>,
    axum::extract::Path(plan_id): axum::extract::Path<Uuid>,
    kernel::ApiJson(payload): kernel::ApiJson<model::UpdatePlanRequest>,
) -> Response {
    let valid_statuses = ["active", "retired"];
    if !valid_statuses.contains(&payload.status.as_str()) {
        return ApiError::unprocessable_entity(format!(
            "Invalid status. Must be one of: {}",
            valid_statuses.join(", ")
        ))
        .into_response();
    }

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            return ApiError::internal_error_from("Database transaction begin failed", &e)
                .into_response();
        }
    };

    let before = match queries::plan_by_id_for_update(&mut tx, plan_id).await {
        Ok(Some(p)) => p,
        Ok(None) => {
            let _ = tx.rollback().await;
            return ApiError::not_found("Plan not found").into_response();
        }
        Err(e) => {
            return ApiError::internal_error_from("Database query failed", &e).into_response();
        }
    };

    if before.is_default && payload.status == "retired" {
        let _ = tx.rollback().await;
        return ApiError::conflict("Cannot retire the default plan").into_response();
    }

    let after = match queries::set_plan_status(&mut tx, plan_id, &payload.status).await {
        Ok(p) => p,
        Err(e) => {
            return ApiError::internal_error_from("Database update failed", &e).into_response();
        }
    };

    if let Err(e) = audit::plan_status_changed(
        &mut tx,
        principal.user_id,
        plan_id,
        &before.status,
        &payload.status,
    )
    .await
    {
        return ApiError::internal_error_from("Audit insert failed", &e).into_response();
    }

    if let Err(e) = tx.commit().await {
        return ApiError::internal_error_from("Transaction commit failed", &e).into_response();
    }

    (StatusCode::OK, Json(after)).into_response()
}

#[utoipa::path(
    get,
    path = "/platform/billing/subscriptions",
    tag = "billing",
    operation_id = "list_tenant_subscriptions",
    summary = "List all tenant subscriptions",
    responses(
        (status = 200, description = "Subscription list.", body = model::SubscriptionListResponse),
        (status = 403, description = "Forbidden — missing platform.billing.view permission."),
        (status = 500, description = "Internal server error."),
    ),
)]
pub async fn list_subscriptions(
    State(pool): State<PgPool>,
    Extension(_principal): Extension<identity::Principal>,
) -> Response {
    match queries::list_subscriptions(&pool).await {
        Ok(subscriptions) => (
            StatusCode::OK,
            Json(model::SubscriptionListResponse { subscriptions }),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(?e, "list_subscriptions");
            ApiError::internal_error("internal error").into_response()
        }
    }
}

#[utoipa::path(
    put,
    path = "/platform/billing/tenants/{tenant_id}/subscription",
    tag = "billing",
    operation_id = "put_tenant_subscription",
    summary = "Set a tenant's subscription plan and status",
    params(
        ("tenant_id" = Uuid, Path, description = "Tenant ID"),
    ),
    request_body = model::PutSubscriptionRequest,
    responses(
        (status = 200, description = "Subscription updated.", body = model::SubscriptionDto),
        (status = 403, description = "Forbidden — missing platform.billing.manage permission."),
        (status = 404, description = "Tenant or plan not found."),
        (status = 409, description = "Plan is retired or subscription is provider-managed.", body = kernel::ErrorEnvelope),
        (status = 422, description = "Invalid status."),
        (status = 500, description = "Internal server error."),
    ),
)]
pub async fn put_subscription(
    State(pool): State<PgPool>,
    Extension(principal): Extension<identity::Principal>,
    axum::extract::Path(tenant_id): axum::extract::Path<Uuid>,
    kernel::ApiJson(payload): kernel::ApiJson<model::PutSubscriptionRequest>,
) -> Response {
    let valid_statuses = ["active", "past_due", "canceled"];
    if !valid_statuses.contains(&payload.status.as_str()) {
        return ApiError::unprocessable_entity(format!(
            "Invalid status. Must be one of: {}",
            valid_statuses.join(", ")
        ))
        .into_response();
    }

    let tenant_exists = match tenancy::directory::tenant_exists(&pool, tenant_id).await {
        Ok(exists) => exists,
        Err(e) => {
            return ApiError::internal_error_from("Database query failed", &e).into_response();
        }
    };
    if !tenant_exists {
        return ApiError::not_found("Tenant not found").into_response();
    }

    // A platform principal assigns a plan to any tenant, so the change goes through the audited
    // function `xtenant.platform_subscription_set`: it locks the plan, applies the retired-plan
    // rule, upserts the subscription and writes the `billing_subscription.changed` audit row in
    // one transaction.
    let row = match sqlx::query_as::<_, (String, Option<Uuid>, Option<Uuid>, Option<String>)>(
        "SELECT outcome, subscription_id, plan_id, status \
         FROM xtenant.platform_subscription_set($1, $2, $3, $4)",
    )
    .bind(principal.user_id)
    .bind(tenant_id)
    .bind(payload.plan_id)
    .bind(&payload.status)
    .fetch_one(&pool)
    .await
    {
        Ok(row) => row,
        Err(e) => {
            tracing::error!(%e, "put_subscription: platform_subscription_set failed");
            return ApiError::internal_error("Failed to update the subscription").into_response();
        }
    };

    let after = match row {
        (outcome, _, Some(plan_id), Some(status)) if outcome == "ok" => model::SubscriptionDto {
            tenant_id,
            plan_id,
            status,
        },
        (outcome, ..) if outcome == "plan_not_found" => {
            return ApiError::not_found("Plan not found").into_response();
        }
        (outcome, ..) if outcome == "retired_plan" => {
            return ApiError::conflict("Cannot assign a retired plan to a tenant").into_response();
        }
        (outcome, ..) if outcome == "provider_managed" => {
            return ApiError::conflict("A live Paddle subscription cannot be changed manually")
                .into_response();
        }
        (outcome, ..) => {
            tracing::error!(%outcome, "put_subscription: unexpected outcome");
            return ApiError::internal_error("Failed to update the subscription").into_response();
        }
    };

    (StatusCode::OK, Json(after)).into_response()
}
