use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use chrono::{DateTime, Utc};
use identity::Principal;
use kernel::{ApiError, ApiJson, ErrorEnvelope};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;
use uuid::Uuid;

const MAX_RATE_MICRO_USD_PER_MILLION: i64 = 1_000_000_000_000;

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateModelPrice {
    pub provider: String,
    pub model: String,
    pub input_micro_usd_per_million: i64,
    pub output_micro_usd_per_million: i64,
    pub cached_input_micro_usd_per_million: Option<i64>,
    pub cache_write_micro_usd_per_million: Option<i64>,
    pub effective_from: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
pub struct ModelPriceView {
    pub id: Uuid,
    pub provider: String,
    pub model: String,
    pub input_micro_usd_per_million: i64,
    pub output_micro_usd_per_million: i64,
    pub cached_input_micro_usd_per_million: Option<i64>,
    pub cache_write_micro_usd_per_million: Option<i64>,
    pub currency: String,
    pub effective_from: DateTime<Utc>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ModelPriceList {
    pub data: Vec<ModelPriceView>,
}

impl CreateModelPrice {
    fn validate(&self) -> Result<(), &'static str> {
        if ai_providers::ProviderKind::from_str(&self.provider).is_none() {
            return Err("provider must be openai, anthropic, or gemini");
        }
        if self.model.is_empty() || self.model.len() > 200 || self.model.trim() != self.model {
            return Err("model must contain 1 to 200 non-padding bytes");
        }
        for rate in [
            Some(self.input_micro_usd_per_million),
            Some(self.output_micro_usd_per_million),
            self.cached_input_micro_usd_per_million,
            self.cache_write_micro_usd_per_million,
        ]
        .into_iter()
        .flatten()
        {
            if !(0..=MAX_RATE_MICRO_USD_PER_MILLION).contains(&rate) {
                return Err(
                    "prices must be between 0 and 1000000000000 micro-USD per million tokens",
                );
            }
        }
        Ok(())
    }
}

#[utoipa::path(
    get,
    path = "/platform/ai/prices",
    tag = "platform-ai",
    operation_id = "list_platform_ai_model_prices",
    summary = "List versioned AI model prices",
    responses(
        (status = 200, description = "All immutable price versions.", body = ModelPriceList),
        (status = 401, description = "Authentication required.", body = ErrorEnvelope),
        (status = 403, description = "Insufficient permissions.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn list(State(pool): State<PgPool>) -> Response {
    match sqlx::query_as::<_, ModelPriceView>(
        "SELECT id, provider, model, input_micro_usd_per_million, output_micro_usd_per_million, \
                cached_input_micro_usd_per_million, cache_write_micro_usd_per_million, currency, \
                effective_from, created_by, created_at \
         FROM ai_model_prices ORDER BY provider, model, effective_from DESC",
    )
    .fetch_all(&pool)
    .await
    {
        Ok(data) => (StatusCode::OK, Json(ModelPriceList { data })).into_response(),
        Err(error) => {
            tracing::error!(%error, "list platform AI model prices failed");
            ApiError::internal_error("Failed to read AI model prices").into_response()
        }
    }
}

#[utoipa::path(
    post,
    path = "/platform/ai/prices",
    tag = "platform-ai",
    operation_id = "create_platform_ai_model_price",
    summary = "Add a versioned AI model price",
    request_body = CreateModelPrice,
    responses(
        (status = 201, description = "Price version created.", body = ModelPriceView),
        (status = 401, description = "Authentication required.", body = ErrorEnvelope),
        (status = 403, description = "Insufficient permissions.", body = ErrorEnvelope),
        (status = 422, description = "Invalid price version.", body = ErrorEnvelope),
        (status = 409, description = "Price version already exists.", body = ErrorEnvelope),
        (status = 500, description = "Internal server error.", body = ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn create(
    State(pool): State<PgPool>,
    Extension(principal): Extension<Principal>,
    ApiJson(payload): ApiJson<CreateModelPrice>,
) -> Response {
    if let Err(message) = payload.validate() {
        return ApiError::unprocessable_entity(message).into_response();
    }

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            tracing::error!(%error, "begin AI model price transaction failed");
            return ApiError::internal_error("Failed to add AI model price").into_response();
        }
    };
    let row = match sqlx::query_as::<_, ModelPriceView>(
        "INSERT INTO ai_model_prices \
         (provider, model, input_micro_usd_per_million, output_micro_usd_per_million, \
          cached_input_micro_usd_per_million, cache_write_micro_usd_per_million, \
          effective_from, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         RETURNING id, provider, model, input_micro_usd_per_million, output_micro_usd_per_million, \
                   cached_input_micro_usd_per_million, cache_write_micro_usd_per_million, currency, \
                   effective_from, created_by, created_at",
    )
    .bind(&payload.provider)
    .bind(&payload.model)
    .bind(payload.input_micro_usd_per_million)
    .bind(payload.output_micro_usd_per_million)
    .bind(payload.cached_input_micro_usd_per_million)
    .bind(payload.cache_write_micro_usd_per_million)
    .bind(payload.effective_from)
    .bind(principal.user_id)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(row) => row,
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("23505") => {
            return ApiError::conflict("A price version already exists for this provider, model, and effective time")
                .into_response();
        }
        Err(error) => {
            tracing::error!(%error, "insert AI model price failed");
            return ApiError::internal_error("Failed to add AI model price").into_response();
        }
    };

    let details = serde_json::json!({
        "provider": row.provider,
        "model": row.model,
        "effective_from": row.effective_from,
        "currency": row.currency,
    });
    if let Err(error) = audit_log::record_in_tx(
        &mut tx,
        "ai_model_price.created",
        Some(principal.user_id),
        None,
        "ai_model_price",
        Some(&row.id.to_string()),
        &details,
    )
    .await
    {
        tracing::error!(%error, "audit AI model price creation failed");
        return ApiError::internal_error("Failed to audit AI model price").into_response();
    }
    if let Err(error) = tx.commit().await {
        tracing::error!(%error, "commit AI model price transaction failed");
        return ApiError::internal_error("Failed to add AI model price").into_response();
    }
    (StatusCode::CREATED, Json(row)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> CreateModelPrice {
        CreateModelPrice {
            provider: "openai".into(),
            model: "gpt-example".into(),
            input_micro_usd_per_million: 1,
            output_micro_usd_per_million: 2,
            cached_input_micro_usd_per_million: Some(0),
            cache_write_micro_usd_per_million: Some(0),
            effective_from: Utc::now(),
        }
    }

    #[test]
    fn accepts_valid_price_and_known_provider() {
        assert!(valid().validate().is_ok());
    }

    #[test]
    fn rejects_unknown_provider_and_model_length() {
        let mut price = valid();
        price.provider = "other".into();
        assert!(price.validate().is_err());
        price = valid();
        price.model = "x".repeat(201);
        assert!(price.validate().is_err());
    }

    #[test]
    fn rejects_negative_and_excessive_prices() {
        let mut price = valid();
        price.input_micro_usd_per_million = -1;
        assert!(price.validate().is_err());
        price.input_micro_usd_per_million = MAX_RATE_MICRO_USD_PER_MILLION + 1;
        assert!(price.validate().is_err());
    }
}
