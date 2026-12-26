use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Write model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct UsageWrite {
    pub tenant_id: Uuid,
    pub conversation_id: Option<Uuid>,
    pub provider: String,
    pub model: String,
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
    pub cached_read_tokens: Option<i32>,
    pub cache_write_tokens: Option<i32>,
    pub cache_included_in_input: bool,
    pub credential_scope: Option<&'static str>,
    pub status: &'static str,
    pub error_category: Option<&'static str>,
    pub streamed: bool,
    pub latency_ms: i32,
    pub request_id: Option<String>,
    pub request_content: Option<serde_json::Value>,
    pub response_content: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct ModelPrice {
    input: i64,
    output: i64,
    cached_input: Option<i64>,
    cache_write: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CostQuote {
    Priced { micros: i64, price_id: Uuid },
    UnknownModel,
    NoTokens,
}

/// Compute one call's micro-USD cost using integer arithmetic and one final
/// half-up rounding. `None` means that this price version cannot price every
/// token category reported by the provider, or the final value exceeds BIGINT.
fn calculate_cost(
    input: Option<i32>,
    output: Option<i32>,
    cached_read: Option<i32>,
    cache_write: Option<i32>,
    cache_included_in_input: bool,
    price: ModelPrice,
) -> Option<i64> {
    let input = i128::from(input.unwrap_or_default());
    let cached_read = i128::from(cached_read.unwrap_or_default());
    let cache_write = i128::from(cache_write.unwrap_or_default());
    let output = i128::from(output.unwrap_or_default());
    let regular_input = if cache_included_in_input {
        input.checked_sub(cached_read)?.checked_sub(cache_write)?
    } else {
        input
    };
    if [input, output, cached_read, cache_write, regular_input]
        .into_iter()
        .any(|tokens| tokens < 0)
    {
        return None;
    }

    let cached_cost = if cached_read == 0 {
        0
    } else {
        cached_read.checked_mul(i128::from(price.cached_input?))?
    };
    let cache_write_cost = if cache_write == 0 {
        0
    } else {
        cache_write.checked_mul(i128::from(price.cache_write?))?
    };
    let numerator = regular_input
        .checked_mul(i128::from(price.input))?
        .checked_add(output.checked_mul(i128::from(price.output))?)?
        .checked_add(cached_cost)?
        .checked_add(cache_write_cost)?;
    let rounded = numerator.checked_add(500_000)?.checked_div(1_000_000)?;
    i64::try_from(rounded).ok()
}

// ---------------------------------------------------------------------------
// Read models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow, ToSchema)]
pub struct UsageListItem {
    pub id: Uuid,
    pub provider: String,
    pub model: String,
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
    pub status: String,
    pub error_category: Option<String>,
    pub streamed: bool,
    pub latency_ms: i32,
    pub request_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UsageSummary {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub unreported_calls: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow, ToSchema)]
pub struct UsageDetailRow {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub provider: String,
    pub model: String,
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
    pub status: String,
    pub error_category: Option<String>,
    pub streamed: bool,
    pub latency_ms: i32,
    pub request_id: Option<String>,
    pub request_content: Option<serde_json::Value>,
    pub response_content: Option<String>,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Response envelope
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Pagination {
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PaginatedResponse<T: Serialize> {
    pub data: Vec<T>,
    pub pagination: Pagination,
}

// ---------------------------------------------------------------------------
// Cursor helpers (keyset pagination on (created_at DESC, id DESC))
// ---------------------------------------------------------------------------

fn encode_cursor(created_at: DateTime<Utc>, id: Uuid) -> String {
    let payload = format!("{}|{}", created_at.to_rfc3339(), id);
    hex::encode(payload.as_bytes())
}

fn decode_cursor(cursor: &str) -> Option<(DateTime<Utc>, Uuid)> {
    let bytes = hex::decode(cursor).ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    let (ts, id) = decoded.split_once('|')?;
    let ts = DateTime::parse_from_rfc3339(ts).ok()?.with_timezone(&Utc);
    let id = Uuid::parse_str(id).ok()?;
    Some((ts, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn test_cursor_roundtrip() {
        let ts = Utc::now();
        let id = Uuid::new_v4();
        let cursor = encode_cursor(ts, id);
        let (decoded_ts, decoded_id) = decode_cursor(&cursor).unwrap();
        assert_eq!(decoded_ts.timestamp(), ts.timestamp());
        assert_eq!(decoded_id, id);
    }

    #[test]
    fn test_cursor_invalid() {
        assert!(decode_cursor("zzzz").is_none());
        assert!(decode_cursor("").is_none());
    }
}

// ---------------------------------------------------------------------------
// Insert
// ---------------------------------------------------------------------------

pub async fn insert(pool: &PgPool, w: UsageWrite) -> Result<Uuid, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, w.tenant_id).await?;
    let mut unknown_model = false;
    let result: Result<Uuid, sqlx::Error> = async {
        let token_total = i64::from(w.input_tokens.unwrap_or_default())
            + i64::from(w.output_tokens.unwrap_or_default())
            + i64::from(w.cached_read_tokens.unwrap_or_default())
            + i64::from(w.cache_write_tokens.unwrap_or_default());
        let quote = if token_total == 0 {
            CostQuote::NoTokens
        } else {
            let price = sqlx::query_as::<_, (Uuid, i64, i64, Option<i64>, Option<i64>)>(
                "SELECT id, input_micro_usd_per_million, output_micro_usd_per_million, \
                        cached_input_micro_usd_per_million, cache_write_micro_usd_per_million \
                 FROM ai_model_prices WHERE provider = $1 AND model = $2 \
                   AND effective_from <= now() \
                 ORDER BY effective_from DESC LIMIT 1",
            )
            .bind(&w.provider)
            .bind(&w.model)
            .fetch_optional(uow.conn())
            .await?;
            match price {
                None => CostQuote::UnknownModel,
                Some((id, input, output, cached_input, cache_write)) => {
                    let price = ModelPrice {
                        input,
                        output,
                        cached_input,
                        cache_write,
                    };
                    match calculate_cost(
                        w.input_tokens,
                        w.output_tokens,
                        w.cached_read_tokens,
                        w.cache_write_tokens,
                        w.cache_included_in_input,
                        price,
                    ) {
                        Some(micros) => CostQuote::Priced {
                            micros,
                            price_id: id,
                        },
                        None => CostQuote::UnknownModel,
                    }
                }
            }
        };

        unknown_model = quote == CostQuote::UnknownModel;
        let (cost_micros, cost_currency, price_id, cost_status) = match quote {
            CostQuote::Priced { micros, price_id } => {
                (Some(micros), Some("USD"), Some(price_id), "priced")
            }
            CostQuote::UnknownModel => (None, None, None, "unknown_model"),
            CostQuote::NoTokens => (None, None, None, "no_tokens"),
        };

        sqlx::query_scalar(
            "INSERT INTO ai_usage_records \
         (tenant_id, conversation_id, provider, model, input_tokens, output_tokens, status, \
          error_category, streamed, latency_ms, request_id, \
          request_content, response_content, cached_read_tokens, cache_write_tokens, \
          credential_scope, cost_micros, cost_currency, price_id, cost_status) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
                 $14, $15, $16, $17, $18, $19, $20) \
         RETURNING id",
        )
        .bind(w.tenant_id)
        .bind(w.conversation_id)
        .bind(&w.provider)
        .bind(&w.model)
        .bind(w.input_tokens)
        .bind(w.output_tokens)
        .bind(w.status)
        .bind(w.error_category)
        .bind(w.streamed)
        .bind(w.latency_ms)
        .bind(&w.request_id)
        .bind(&w.request_content)
        .bind(&w.response_content)
        .bind(w.cached_read_tokens)
        .bind(w.cache_write_tokens)
        .bind(w.credential_scope)
        .bind(cost_micros)
        .bind(cost_currency)
        .bind(price_id)
        .bind(cost_status)
        .fetch_one(uow.conn())
        .await
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
        if unknown_model {
            record_unknown_model(&w.provider);
        }
    }
    result
}

fn record_unknown_model(provider: &str) {
    observability::metrics::record_unknown_model(provider);
}

// ---------------------------------------------------------------------------
// List (cursor-paginated, metadata only — no content columns)
// ---------------------------------------------------------------------------

pub async fn list(
    pool: &PgPool,
    tenant_id: Uuid,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    cursor: Option<String>,
    limit: i64,
) -> Result<PaginatedResponse<UsageListItem>, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<PaginatedResponse<UsageListItem>, sqlx::Error> = async {
        let decoded = cursor.as_ref().and_then(|c| decode_cursor(c));

        let mut sql = String::from(
            "SELECT id, provider, model, input_tokens, output_tokens, status, \
                error_category, streamed, latency_ms, request_id, created_at \
         FROM ai_usage_records \
         WHERE tenant_id = $1",
        );

        let mut next_bind = 2u16;

        if from.is_some() {
            sql.push_str(&format!(" AND created_at >= ${next_bind}::timestamptz"));
            next_bind += 1;
        }
        if to.is_some() {
            sql.push_str(&format!(" AND created_at < ${next_bind}::timestamptz"));
            next_bind += 1;
        }

        if decoded.is_some() {
            sql.push_str(&format!(
                " AND (created_at, id) < (${a}::timestamptz, ${b}::uuid)",
                a = next_bind,
                b = next_bind + 1
            ));
            next_bind += 2;
        }

        sql.push_str(&format!(
            " ORDER BY created_at DESC, id DESC LIMIT ${next_bind}"
        ));

        let mut query =
            sqlx::query_as::<_, UsageListItem>(sqlx::AssertSqlSafe(sql)).bind(tenant_id);

        if let Some(f) = from {
            query = query.bind(f);
        }
        if let Some(t) = to {
            query = query.bind(t);
        }
        if let Some((ts, id_)) = decoded {
            query = query.bind(ts).bind(id_);
        }

        query = query.bind(limit + 1);

        let rows = query.fetch_all(uow.conn()).await?;
        let has_more = rows.len() > limit as usize;
        let items: Vec<UsageListItem> = rows.into_iter().take(limit as usize).collect();

        let next_cursor = items
            .last()
            .filter(|_| has_more)
            .map(|last| encode_cursor(last.created_at, last.id));

        Ok(PaginatedResponse {
            data: items,
            pagination: Pagination {
                next_cursor,
                has_more,
            },
        })
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

// ---------------------------------------------------------------------------
// Summary (aggregate)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
struct UsageSummaryRow {
    calls: i64,
    input_tokens: i64,
    output_tokens: i64,
    unreported_calls: i64,
}

#[allow(unused_assignments)]
pub async fn summary(
    pool: &PgPool,
    tenant_id: Uuid,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> Result<UsageSummary, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<UsageSummary, sqlx::Error> = async {
    let mut sql = String::from(
        "SELECT COUNT(*)::bigint AS calls, \
                COALESCE(SUM(input_tokens), 0)::bigint AS input_tokens, \
                COALESCE(SUM(output_tokens), 0)::bigint AS output_tokens, \
                COUNT(*) FILTER (WHERE input_tokens IS NULL OR output_tokens IS NULL)::bigint AS unreported_calls \
         FROM ai_usage_records \
         WHERE tenant_id = $1",
    );

    let mut next_bind = 2u16;

    if from.is_some() {
        sql.push_str(&format!(" AND created_at >= ${next_bind}::timestamptz"));
        next_bind += 1;
    }
    if to.is_some() {
        sql.push_str(&format!(" AND created_at < ${next_bind}::timestamptz"));
        next_bind += 1;
    }

    let mut query = sqlx::query_as::<_, UsageSummaryRow>(sqlx::AssertSqlSafe(sql)).bind(tenant_id);

    if let Some(f) = from {
        query = query.bind(f);
    }
    if let Some(t) = to {
        query = query.bind(t);
    }

    let row = query.fetch_one(uow.conn()).await?;

    Ok(UsageSummary {
        from,
        to,
        calls: row.calls,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        unreported_calls: row.unreported_calls,
    })
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

// ---------------------------------------------------------------------------
// Detail (single row, full content)
// ---------------------------------------------------------------------------

pub async fn detail(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Option<UsageDetailRow> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .ok()?;
    sqlx::query_as::<_, UsageDetailRow>(
        "SELECT id, tenant_id, provider, model, input_tokens, output_tokens, \
                status, error_category, streamed, latency_ms, request_id, \
                request_content, response_content, created_at \
         FROM ai_usage_records \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(uow.conn())
    .await
    .ok()?
}

#[cfg(test)]
mod cost_tests {
    use super::*;

    fn price() -> ModelPrice {
        ModelPrice {
            input: 500_000,
            output: 2_000_000,
            cached_input: Some(500_000),
            cache_write: Some(3_000_000),
        }
    }

    #[test]
    fn cost_rounds_once_half_up_at_micro_usd_boundary() {
        assert_eq!(
            calculate_cost(Some(1), None, None, None, false, price()),
            Some(1)
        );
        assert_eq!(
            calculate_cost(Some(0), None, None, None, false, price()),
            Some(0)
        );
    }

    #[test]
    fn cost_removes_cached_tokens_only_when_provider_input_includes_them() {
        assert_eq!(
            calculate_cost(Some(10), Some(2), Some(4), None, true, price()),
            Some(9)
        );
        assert_eq!(
            calculate_cost(Some(10), Some(2), Some(4), None, false, price()),
            Some(11)
        );
    }

    #[test]
    fn cache_write_requires_an_explicit_price() {
        let mut missing_cache_write = price();
        missing_cache_write.cache_write = None;
        assert_eq!(
            calculate_cost(Some(1), None, None, Some(1), false, missing_cache_write),
            None
        );
    }

    #[test]
    fn cost_returns_none_when_final_value_exceeds_bigint() {
        let mut max_price = price();
        max_price.input = i64::MAX;
        assert_eq!(
            calculate_cost(Some(i32::MAX), None, None, None, false, max_price),
            None
        );
    }
}
