#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
use chrono::{DateTime, Datelike, TimeZone, Utc};
use serial_test::serial;
use uuid::Uuid;

mod common;
use common::*;

// ── effective_plan tests ─────────────────────────────────────────

#[tokio::test]
#[serial]
async fn tenant_without_subscription_falls_back_to_free_plan() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;

    let effective = billing::queries::effective_plan(&pool, tenant_id)
        .await
        .unwrap();

    assert_eq!(effective.plan.name, "Free");
    assert_eq!(effective.plan.monthly_price_cents, 0);
    assert!(effective.plan.is_default);
    assert_eq!(effective.plan.status, "active");
    assert_eq!(effective.status, "active");
    assert_eq!(effective.source, "manual");
    assert!(effective.past_due_since.is_none());
}

#[tokio::test]
#[serial]
async fn tenant_with_explicit_subscription_resolves_correctly() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;

    // Plan names are globally unique and rows persist across runs.
    let plan_name = format!("Pro Plan {}", Uuid::new_v4());
    let plan_id: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_plans \
         (name, monthly_price_cents, token_allowance, conversation_allowance, is_default, status) \
         VALUES ($1, $2, $3, $4, false, 'active') RETURNING id",
    )
    .bind(&plan_name)
    .bind(2999)
    .bind(1_000_000i64)
    .bind(1000i32)
    .fetch_one(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO tenant_subscriptions (tenant_id, plan_id, status) \
         VALUES ($1, $2, 'active')",
    )
    .bind(tenant_id)
    .bind(plan_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let effective = billing::queries::effective_plan(&pool, tenant_id)
        .await
        .unwrap();

    assert_eq!(effective.plan.name, plan_name);
    assert_eq!(effective.plan.monthly_price_cents, 2999);
    assert_eq!(effective.plan.token_allowance, Some(1_000_000));
    assert_eq!(effective.plan.conversation_allowance, Some(1000));
    assert!(!effective.plan.is_default);
    assert_eq!(effective.plan.status, "active");
    assert_eq!(effective.status, "active");
    assert_eq!(effective.source, "manual");
}

#[tokio::test]
#[serial]
async fn tenant_lifecycle_hides_expired_unconfirmed_but_keeps_confirmed_downgrades_until_sweep() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;
    let confirmed_tenant_id = seed_tenant(&pool).await;
    let current_plan: Uuid = sqlx::query_scalar(
        "SELECT id FROM billing_plans WHERE is_default=true ORDER BY id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let pending_plan = create_plan(&pool, "Overdue pending plan", Some(100), Some(10)).await;
    sqlx::query(
        "INSERT INTO tenant_subscriptions \
         (tenant_id,plan_id,status,pending_plan_id,pending_plan_requested_at, \
          pending_plan_effective_at,pending_plan_confirmed_at) \
         VALUES ($1,$2,'active',$3,now()-interval '6 minutes',now()-interval '5 minutes',NULL), \
                ($4,$2,'active',$3,now()-interval '2 hours',now()-interval '1 hour',now()-interval '30 minutes')",
    )
    .bind(tenant_id)
    .bind(current_plan)
    .bind(pending_plan)
    .bind(confirmed_tenant_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let lifecycle = billing::queries::tenant_lifecycle(&pool, tenant_id)
        .await
        .unwrap();
    assert!(
        lifecycle.pending_change.is_none(),
        "an expired intent retained for webhook matching is no longer pending in the overview"
    );

    let confirmed_lifecycle = billing::queries::tenant_lifecycle(&pool, confirmed_tenant_id)
        .await
        .unwrap();
    let confirmed_change = confirmed_lifecycle
        .pending_change
        .expect("confirmed downgrade remains visible until the sweep applies it");
    assert_eq!(confirmed_change.plan_id, pending_plan);
    assert!(confirmed_change.confirmed);
}

// ── token_usage tests ────────────────────────────────────────────

#[tokio::test]
#[serial]
async fn token_usage_sums_input_and_output_with_null_handling() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;

    let now = Utc::now();
    let start = Utc
        .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .unwrap();
    let end = if now.month() == 12 {
        Utc.with_ymd_and_hms(now.year() + 1, 1, 1, 0, 0, 0).unwrap()
    } else {
        Utc.with_ymd_and_hms(now.year(), now.month() + 1, 1, 0, 0, 0)
            .unwrap()
    };

    for (input, output) in &[
        (Some(10), Some(20)),
        (None, Some(15)),
        (Some(25), None),
        (None, None),
    ] {
        sqlx::query(
            "INSERT INTO ai_usage_records \
             (tenant_id, provider, model, input_tokens, output_tokens, status, streamed, latency_ms, created_at) \
             VALUES ($1, 'openai', 'gpt-4', $2, $3, 'success', false, 100, $4)",
        )
        .bind(tenant_id)
        .bind(*input)
        .bind(*output)
        .bind(now)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }

    let total = billing::queries::token_usage(&pool, tenant_id, start, end)
        .await
        .unwrap();
    assert_eq!(total, 70);
}

#[tokio::test]
#[serial]
async fn token_usage_excludes_records_outside_period() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;

    let start = Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();

    let cases: Vec<(DateTime<Utc>, i32, i32, i64)> = vec![
        (
            Utc.with_ymd_and_hms(2026, 6, 30, 23, 59, 59).unwrap(),
            10,
            0,
            0,
        ), // before
        (
            Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0).unwrap(),
            10,
            20,
            30,
        ), // at start — included
        (
            Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap(),
            10,
            10,
            20,
        ), // mid — included
        (
            Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap(),
            10,
            10,
            0,
        ), // at end — excluded
        (
            Utc.with_ymd_and_hms(2026, 8, 2, 0, 0, 0).unwrap(),
            10,
            10,
            0,
        ), // after — excluded
    ];

    for (ts, input, output, _expected_contribution) in &cases {
        sqlx::query(
            "INSERT INTO ai_usage_records \
             (tenant_id, provider, model, input_tokens, output_tokens, status, streamed, latency_ms, created_at) \
             VALUES ($1, 'openai', 'gpt-4', $2, $3, 'success', false, 100, $4)",
        )
        .bind(tenant_id)
        .bind(*input)
        .bind(*output)
        .bind(ts)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }

    let total = billing::queries::token_usage(&pool, tenant_id, start, end)
        .await
        .unwrap();
    assert_eq!(total, 50);
}

// ── conversation_usage tests ─────────────────────────────────────

#[tokio::test]
#[serial]
async fn conversation_usage_excludes_soft_deleted() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;

    let customer_id: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, $2) RETURNING id",
    )
    .bind(tenant_id)
    .bind("Conv Test Customer")
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    let start = Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();

    sqlx::query(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, created_at) \
         VALUES ($1, $2, 'web_chat', 'open', $3)",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(Utc.with_ymd_and_hms(2026, 7, 5, 0, 0, 0).unwrap())
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, created_at, deleted_at) \
         VALUES ($1, $2, 'web_chat', 'closed', $3, $4)",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(Utc.with_ymd_and_hms(2026, 7, 10, 0, 0, 0).unwrap())
    .bind(Utc.with_ymd_and_hms(2026, 7, 12, 0, 0, 0).unwrap())
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, created_at) \
         VALUES ($1, $2, 'whatsapp', 'open', $3)",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(Utc.with_ymd_and_hms(2026, 7, 15, 0, 0, 0).unwrap())
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let count = billing::queries::conversation_usage(&pool, tenant_id, start, end)
        .await
        .unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
#[serial]
async fn conversation_usage_empty_when_no_conversations() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool).await;

    let start = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2026, 2, 1, 0, 0, 0).unwrap();

    let count = billing::queries::conversation_usage(&pool, tenant_id, start, end)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
