use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use config::AppConfig;
use kernel::ApiError;
use sqlx::PgPool;
use std::sync::Arc;

use crate::domain::webhook::{normalize, verify_signature};

#[utoipa::path(
    post,
    path = "/hooks/billing/paddle",
    tag = "hooks",
    operation_id = "receive_paddle_billing_webhook",
    summary = "Receive a Paddle billing event",
    params(("Paddle-Signature" = String, Header)),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Event stored or already received."),
        (status = 400, description = "Webhook rejected.", body = kernel::ErrorEnvelope),
        (status = 413, description = "Request body exceeds the configured 256 KiB limit.", content_type = "text/plain; charset=utf-8", body = String),
        (status = 500, description = "Webhook storage failed.", body = kernel::ErrorEnvelope),
    ),
)]
pub async fn receive(
    State(pool): State<PgPool>,
    Extension(config): Extension<Arc<AppConfig>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let reject = || ApiError::validation_failed("Webhook rejected").into_response();
    let Some(secret) = config.outbound_http.paddle.webhook_secret.as_deref() else {
        return reject();
    };
    let Some(signature) = headers
        .get("paddle-signature")
        .and_then(|v| v.to_str().ok())
    else {
        return reject();
    };
    let tolerance =
        chrono::Duration::seconds(config.outbound_http.paddle.webhook_tolerance_secs as i64);
    if verify_signature(
        secret.as_bytes(),
        signature,
        &body,
        chrono::Utc::now(),
        tolerance,
    )
    .is_err()
    {
        return reject();
    }
    let event = match normalize(&body) {
        Ok(event) => event,
        Err(_) => return reject(),
    };
    let state = if event.known { "pending" } else { "ignored" };
    let result = sqlx::query(
        "INSERT INTO billing_provider_events
         (paddle_event_id, event_type, occurred_at, paddle_subscription_id, paddle_transaction_id,
          paddle_customer_id, price_ids, subscription_status, currency_code, total_amount_cents,
          tax_amount_cents, period_starts_at, period_ends_at, scheduled_change_known,
          scheduled_cancel_at, state, applied_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,CASE WHEN $16='ignored' THEN now() ELSE NULL END)
         ON CONFLICT (paddle_event_id) DO NOTHING",
    )
    .bind(&event.event_id)
    .bind(&event.event_type)
    .bind(event.occurred_at)
    .bind(event.subscription_id)
    .bind(event.transaction_id)
    .bind(event.customer_id)
    .bind(event.price_ids)
    .bind(event.subscription_status)
    .bind(event.currency_code)
    .bind(event.total_amount_cents)
    .bind(event.tax_amount_cents)
    .bind(event.period_starts_at)
    .bind(event.period_ends_at)
    .bind(event.scheduled_cancel_at.is_some())
    .bind(event.scheduled_cancel_at.flatten())
    .bind(state)
    .execute(&pool)
    .await;
    match result {
        Ok(_) => StatusCode::OK.into_response(),
        Err(error) => {
            tracing::error!(error = %error, "Paddle webhook event storage failed");
            ApiError::internal_error("Webhook storage failed").into_response()
        }
    }
}
