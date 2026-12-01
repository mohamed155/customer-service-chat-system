#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test

use chrono::{Duration as ChronoDuration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

fn require_db_tests() -> bool {
    std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
}

async fn get_pool() -> Option<PgPool> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        assert!(
            !require_db_tests(),
            "REQUIRE_DB_TESTS=1 but DATABASE_URL is not set"
        );
        return None;
    };
    let pool = db::lazy_pool(&url, 3, std::time::Duration::from_secs(5));
    if let Err(error) = sqlx::query("SELECT 1").execute(&pool).await {
        assert!(
            !require_db_tests(),
            "REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable: {error}"
        );
        return None;
    }
    db::testing::migrate().await;
    Some(pool)
}

struct PriceSpec<'a> {
    model: &'a str,
    effective_from: chrono::DateTime<Utc>,
    input: i64,
    output: i64,
    cached: Option<i64>,
    write: Option<i64>,
}

async fn insert_price(owner: &PgPool, created_by: Uuid, price: PriceSpec<'_>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO ai_model_prices
         (provider, model, input_micro_usd_per_million, output_micro_usd_per_million,
          cached_input_micro_usd_per_million, cache_write_micro_usd_per_million,
          effective_from, created_by)
         VALUES ('openai', $1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(price.model)
    .bind(price.input)
    .bind(price.output)
    .bind(price.cached)
    .bind(price.write)
    .bind(price.effective_from)
    .bind(created_by)
    .fetch_one(owner)
    .await
    .unwrap()
}

async fn write_usage(
    pool: &PgPool,
    tenant_id: Uuid,
    model: &str,
    input_tokens: Option<i32>,
    output_tokens: Option<i32>,
    cache_write_tokens: Option<i32>,
    status: &'static str,
) -> Uuid {
    ai::usage::insert(
        pool,
        ai::usage::UsageWrite {
            tenant_id,
            provider: "openai".into(),
            model: model.into(),
            input_tokens,
            output_tokens,
            cached_read_tokens: None,
            cache_write_tokens,
            cache_included_in_input: cache_write_tokens.is_some(),
            credential_scope: Some("tenant"),
            status,
            error_category: (status == "failure").then_some("unavailable"),
            streamed: false,
            latency_ms: 10,
            request_id: None,
            request_content: None,
            response_content: None,
        },
    )
    .await
    .unwrap()
}

type StoredCost = (
    Option<i64>,
    Option<Uuid>,
    String,
    Option<String>,
    Option<String>,
);

async fn stored_cost(id: Uuid) -> StoredCost {
    sqlx::query_as(
        "SELECT cost_micros, price_id, cost_status, cost_currency, credential_scope
         FROM ai_usage_records WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn usage_costs_use_effective_prices_and_freeze_call_attribution() {
    let Some(pool) = get_pool().await else { return };
    let owner = db::testing::seed_pool();
    let suffix = Uuid::new_v4().simple().to_string();
    let model = format!("cost-test-{suffix}");
    let missing_cache_model = format!("cost-cache-missing-{suffix}");
    let unknown_model = format!("cost-unpriced-{suffix}");
    let tenant_id =
        db::testing::insert_tenant(&owner, "AI usage cost test", &format!("ai-cost-{suffix}"))
            .await;
    let created_by: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, display_name) VALUES ($1, 'AI Cost Test') RETURNING id",
    )
    .bind(format!("ai-cost-{suffix}@example.test"))
    .fetch_one(&owner)
    .await
    .unwrap();

    let now = Utc::now();
    let _old_price = insert_price(
        &owner,
        created_by,
        PriceSpec {
            model: &model,
            effective_from: now - ChronoDuration::days(2),
            input: 1_000_000,
            output: 2_000_000,
            cached: Some(500_000),
            write: Some(3_000_000),
        },
    )
    .await;
    let latest_price = insert_price(
        &owner,
        created_by,
        PriceSpec {
            model: &model,
            effective_from: now - ChronoDuration::hours(1),
            input: 3_000_000,
            output: 7_000_000,
            cached: Some(1_000_000),
            write: Some(4_000_000),
        },
    )
    .await;
    let _future_price = insert_price(
        &owner,
        created_by,
        PriceSpec {
            model: &model,
            effective_from: now + ChronoDuration::days(1),
            input: 99_000_000,
            output: 99_000_000,
            cached: Some(99_000_000),
            write: Some(99_000_000),
        },
    )
    .await;
    let _cacheless_price = insert_price(
        &owner,
        created_by,
        PriceSpec {
            model: &missing_cache_model,
            effective_from: now - ChronoDuration::hours(1),
            input: 3_000_000,
            output: 7_000_000,
            cached: Some(1_000_000),
            write: None,
        },
    )
    .await;

    let priced_id = write_usage(&pool, tenant_id, &model, Some(10), Some(2), None, "success").await;
    let (cost, price_id, status, currency, scope) = stored_cost(priced_id).await;
    assert_eq!(
        (
            cost,
            price_id,
            status.as_str(),
            currency.as_deref(),
            scope.as_deref()
        ),
        (
            Some(44),
            Some(latest_price),
            "priced",
            Some("USD"),
            Some("tenant")
        )
    );

    let unknown_id = write_usage(
        &pool,
        tenant_id,
        &unknown_model,
        Some(2),
        Some(1),
        None,
        "success",
    )
    .await;
    let (cost, price_id, status, currency, _) = stored_cost(unknown_id).await;
    assert_eq!(
        (cost, price_id, status.as_str(), currency),
        (None, None, "unknown_model", None)
    );

    let missing_cache_id = write_usage(
        &pool,
        tenant_id,
        &missing_cache_model,
        Some(10),
        Some(0),
        Some(2),
        "success",
    )
    .await;
    let (cost, price_id, status, currency, _) = stored_cost(missing_cache_id).await;
    assert_eq!(
        (cost, price_id, status.as_str(), currency),
        (None, None, "unknown_model", None)
    );

    let no_tokens_id =
        write_usage(&pool, tenant_id, &model, Some(0), Some(0), None, "success").await;
    let (cost, price_id, status, currency, _) = stored_cost(no_tokens_id).await;
    assert_eq!(
        (cost, price_id, status.as_str(), currency),
        (None, None, "no_tokens", None)
    );

    let failed_id = write_usage(&pool, tenant_id, &model, Some(10), Some(2), None, "failure").await;
    let (cost, price_id, status, currency, _) = stored_cost(failed_id).await;
    assert_eq!(
        (cost, price_id, status.as_str(), currency.as_deref()),
        (Some(44), Some(latest_price), "priced", Some("USD"))
    );

    let later_price = insert_price(
        &owner,
        created_by,
        PriceSpec {
            model: &model,
            effective_from: Utc::now() - ChronoDuration::minutes(30),
            input: 20_000_000,
            output: 30_000_000,
            cached: Some(10_000_000),
            write: Some(40_000_000),
        },
    )
    .await;
    assert_ne!(later_price, latest_price);
    let (cost, price_id, status, currency, _) = stored_cost(priced_id).await;
    assert_eq!(
        (cost, price_id, status.as_str(), currency.as_deref()),
        (Some(44), Some(latest_price), "priced", Some("USD"))
    );
}
