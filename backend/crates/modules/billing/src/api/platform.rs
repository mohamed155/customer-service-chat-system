//! Restricted platform billing actions.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use chrono::{DateTime, Utc};
use kernel::ApiError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    application::PaddleProvider, domain::provider_identifier::is_valid_provider_identifier,
};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderPriceRequest {
    pub provider_price_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub struct ProviderIssue {
    pub id: Uuid,
    pub event_id: String,
    pub event_type: String,
    pub state: String,
    pub created_at: DateTime<Utc>,
    pub error_code: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProviderIssueList {
    pub items: Vec<ProviderIssue>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub struct IssuesQuery {
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(sqlx::FromRow)]
struct ProviderIssueRow {
    id: Uuid,
    event_id: String,
    event_type: String,
    state: String,
    created_at: DateTime<Utc>,
    error_code: Option<String>,
}

#[utoipa::path(
    put, path = "/platform/billing/plans/{plan_id}/provider-price", tag = "billing",
    operation_id = "link_billing_provider_price", summary = "Link an immutable Paddle price to a billing plan",
    params(("plan_id" = Uuid, Path)), request_body = ProviderPriceRequest,
    responses((status=200, description="Price linked", body=crate::model::PlanDto),
        (status=403, description="Forbidden", body=kernel::ErrorEnvelope),
        (status=404, description="Plan not found", body=kernel::ErrorEnvelope),
        (status=409, description="Price already linked or plan link is immutable", body=kernel::ErrorEnvelope),
        (status=422, description="Price does not match the plan", body=kernel::ErrorEnvelope),
        (status=401, description="Unauthenticated", body=kernel::ErrorEnvelope),
        (status=503, description="Paddle not configured or unavailable", body=kernel::ErrorEnvelope),
        (status=500, description="Internal server error", body=kernel::ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn link_price(
    State(pool): State<PgPool>,
    Extension(principal): Extension<identity::Principal>,
    Extension(provider): Extension<Option<Arc<dyn PaddleProvider>>>,
    Path(plan_id): Path<Uuid>,
    kernel::ApiJson(payload): kernel::ApiJson<ProviderPriceRequest>,
) -> Response {
    let Some(provider) = provider else {
        return ApiError::service_unavailable(
            "Paddle is not configured",
            std::time::Duration::from_secs(30),
        )
        .into_response();
    };
    let price_id = payload.provider_price_id.as_str();
    if !is_valid_provider_identifier(price_id) {
        return ApiError::unprocessable_entity("Invalid Paddle price identifier").into_response();
    }
    let price = match provider.get_price(price_id).await {
        Ok(price) => price,
        Err(crate::application::ProviderError::HttpStatus(400 | 404)) => {
            return ApiError::unprocessable_entity("Paddle price identifier was not found")
                .into_response()
        }
        Err(crate::application::ProviderError::NonRecurringPrice) => {
            return ApiError::unprocessable_entity("Paddle price must have a monthly billing cycle")
                .into_response()
        }
        Err(
            crate::application::ProviderError::Unavailable
            | crate::application::ProviderError::Request,
        ) => {
            return ApiError::service_unavailable(
                "Paddle is temporarily unavailable",
                std::time::Duration::from_secs(30),
            )
            .into_response()
        }
        Err(crate::application::ProviderError::InvalidResponse) => {
            return ApiError::service_unavailable(
                "Paddle returned an invalid price response",
                std::time::Duration::from_secs(30),
            )
            .into_response()
        }
        Err(crate::application::ProviderError::HttpStatus(_)) => {
            return ApiError::service_unavailable(
                "Paddle is temporarily unavailable",
                std::time::Duration::from_secs(30),
            )
            .into_response()
        }
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            return ApiError::internal_error_from("Database transaction failed", &error)
                .into_response()
        }
    };
    let plan: Option<(i32, Option<String>)> = match sqlx::query_as(
        "SELECT monthly_price_cents, provider_price_id FROM billing_plans WHERE id=$1 FOR UPDATE",
    )
    .bind(plan_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(plan) => plan,
        Err(error) => {
            return ApiError::internal_error_from("Database query failed", &error).into_response()
        }
    };
    let Some((monthly_price_cents, linked)) = plan else {
        return ApiError::not_found("Plan not found").into_response();
    };
    if linked.as_deref() == Some(price_id) {
        let existing: Result<crate::model::PlanDto, sqlx::Error> = sqlx::query_as(
            "SELECT id,name,monthly_price_cents,token_allowance,conversation_allowance,is_default,status,provider_price_id FROM billing_plans WHERE id=$1",
        ).bind(plan_id).fetch_one(&mut *tx).await;
        return match existing {
            Ok(plan) => (StatusCode::OK, Json(plan)).into_response(),
            Err(error) => {
                ApiError::internal_error_from("Database query failed", &error).into_response()
            }
        };
    }
    if linked.is_some() {
        return ApiError::conflict("Paddle price links are immutable").into_response();
    }
    if price.id != price_id
        || price.currency_code != "USD"
        || price.amount_minor != i64::from(monthly_price_cents)
        || price.interval != "month"
        || price.frequency != 1
    {
        return ApiError::unprocessable_entity(
            "Paddle price must be monthly USD at the plan's configured amount",
        )
        .into_response();
    }
    let updated: crate::model::PlanDto = match sqlx::query_as(
        "UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1 RETURNING id,name,monthly_price_cents,token_allowance,conversation_allowance,is_default,status,provider_price_id",
    ).bind(plan_id).bind(price_id).fetch_one(&mut *tx).await {
        Ok(plan) => plan,
        Err(error) if error.as_database_error().is_some_and(|db| db.code().as_deref()==Some("23505")) => return ApiError::conflict("Paddle price is already linked").into_response(),
        Err(error) => return ApiError::internal_error_from("Database update failed", &error).into_response(),
    };
    if let Err(error) = sqlx::query("SELECT xtenant.record_platform_event($1,$2,$3,$4,$5)")
        .bind("billing_plan.provider_price_changed")
        .bind(principal.user_id)
        .bind("billing_plan")
        .bind(plan_id.to_string())
        .bind(serde_json::json!({"provider":"paddle","price_id":price_id}))
        .execute(&mut *tx)
        .await
    {
        return ApiError::internal_error_from("Audit insert failed", &error).into_response();
    }
    if let Err(error) = tx.commit().await {
        return ApiError::internal_error_from("Database commit failed", &error).into_response();
    }
    (StatusCode::OK, Json(updated)).into_response()
}

#[utoipa::path(
    get, path = "/platform/billing/issues", tag = "billing", operation_id = "list_billing_provider_issues",
    params(IssuesQuery), responses((status=200, description="Unresolved Paddle events", body=ProviderIssueList),
        (status=401, description="Unauthenticated", body=kernel::ErrorEnvelope),
        (status=403, description="Forbidden", body=kernel::ErrorEnvelope), (status=422, description="Invalid cursor", body=kernel::ErrorEnvelope),
        (status=400, description="Invalid query parameters"),
        (status=500, description="Internal server error", body=kernel::ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn list_issues(State(pool): State<PgPool>, Query(query): Query<IssuesQuery>) -> Response {
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let cursor = match query.cursor.as_deref().map(parse_cursor).transpose() {
        Ok(cursor) => cursor,
        Err(_) => return ApiError::unprocessable_entity("Invalid issue cursor").into_response(),
    };
    let rows: Result<Vec<ProviderIssueRow>, sqlx::Error> = if let Some((created_at, id)) = cursor {
        sqlx::query_as("SELECT id,paddle_event_id AS event_id,event_type,state,created_at,error_code FROM billing_provider_events WHERE state IN ('failed','unmatched','conflict','unknown_price') AND (created_at,id)<($1,$2) ORDER BY created_at DESC,id DESC LIMIT $3")
            .bind(created_at).bind(id).bind(i64::from(limit)+1).fetch_all(&pool).await
    } else {
        sqlx::query_as("SELECT id,paddle_event_id AS event_id,event_type,state,created_at,error_code FROM billing_provider_events WHERE state IN ('failed','unmatched','conflict','unknown_price') ORDER BY created_at DESC,id DESC LIMIT $1")
            .bind(i64::from(limit)+1).fetch_all(&pool).await
    };
    let mut rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            return ApiError::internal_error_from("Database query failed", &error).into_response()
        }
    };
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_cursor = has_more
        .then(|| rows.last().map(|row| make_cursor(row.created_at, row.id)))
        .flatten();
    let items = rows
        .into_iter()
        .map(|row| ProviderIssue {
            id: row.id,
            event_id: row.event_id,
            event_type: row.event_type,
            state: row.state,
            created_at: row.created_at,
            error_code: row.error_code,
        })
        .collect();
    (
        StatusCode::OK,
        Json(ProviderIssueList { items, next_cursor }),
    )
        .into_response()
}

#[cfg(test)]
mod query_extractor_tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::list_issues;
    use axum::{
        body::Body,
        http::{header, Request, StatusCode},
        routing::get,
        Router,
    };
    use http_body_util::BodyExt;
    use std::time::Duration;
    use tower::ServiceExt;

    #[tokio::test]
    async fn non_numeric_limit_returns_the_framework_plain_text_400() {
        let pool = db::lazy_pool(
            "postgres://unreachable:5432/test",
            1,
            Duration::from_secs(1),
        );
        let app = Router::new()
            .route("/issues", get(list_issues))
            .with_state(pool);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/issues?limit=not-a-number")
                    .body(Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body reads")
            .to_bytes();
        assert!(!body.is_empty(), "framework rejection has a body: {body:?}");
        eprintln!("observed non-numeric limit 400 body: {body:?}");
    }
}

#[utoipa::path(
    post, path = "/platform/billing/events/{id}/retry", tag = "billing", operation_id = "retry_billing_provider_event",
    params(("id" = Uuid, Path)), responses((status=202, description="Event returned to the queue"),
        (status=401, description="Unauthenticated", body=kernel::ErrorEnvelope),
        (status=403, description="Forbidden", body=kernel::ErrorEnvelope), (status=404, description="Issue not found", body=kernel::ErrorEnvelope),
        (status=500, description="Internal server error", body=kernel::ErrorEnvelope)),
    security(("session_cookie" = []))
)]
pub async fn retry_event(
    State(pool): State<PgPool>,
    Extension(principal): Extension<identity::Principal>,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            return ApiError::internal_error_from("Database transaction failed", &error)
                .into_response()
        }
    };
    let changed = match crate::infrastructure::events::retry_provider_event(&mut tx, id).await {
        Ok(changed) => changed,
        Err(error) => {
            return ApiError::internal_error_from("Database update failed", &error).into_response()
        }
    };
    if changed == 0 {
        return ApiError::not_found("Billing issue not found").into_response();
    }
    if let Err(error) = sqlx::query("SELECT xtenant.record_platform_event($1,$2,$3,$4,$5)")
        .bind("billing_provider_event.retried")
        .bind(principal.user_id)
        .bind("billing_provider_event")
        .bind(id.to_string())
        .bind(serde_json::json!({"event_id":id,"actor_id":principal.user_id}))
        .execute(&mut *tx)
        .await
    {
        return ApiError::internal_error_from("Audit insert failed", &error).into_response();
    }
    if let Err(error) = tx.commit().await {
        return ApiError::internal_error_from("Database commit failed", &error).into_response();
    }
    StatusCode::ACCEPTED.into_response()
}

fn make_cursor(created_at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}.{}", created_at.timestamp_micros(), id)
}
fn parse_cursor(value: &str) -> Result<(DateTime<Utc>, Uuid), ()> {
    let (micros, id) = value.split_once('.').ok_or(())?;
    let micros = micros.parse::<i64>().map_err(|_| ())?;
    let seconds = micros.div_euclid(1_000_000);
    let nanos = micros.rem_euclid(1_000_000).checked_mul(1_000).ok_or(())?;
    Ok((
        DateTime::from_timestamp(seconds, nanos as u32).ok_or(())?,
        Uuid::parse_str(id).map_err(|_| ())?,
    ))
}
