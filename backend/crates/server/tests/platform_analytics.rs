#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test

mod session_fixture;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use serial_test::serial;
use server::router;
use server::state::AppState;
use tower::ServiceExt;
use uuid::Uuid;

const TEST_ENV: config::Environment = config::Environment::Test;

fn test_config() -> config::AppConfig {
    config::AppConfig {
        database_url: "postgres://localhost:5432/test".into(),
        redis_url: "redis://127.0.0.1:6379".into(),
        port: 0,
        bind_address: "0.0.0.0".into(),
        environment: TEST_ENV,
        cors_allowed_origins: vec![],
        log_format: config::LogFormat::Pretty,
        smtp_url: None,
        smtp_from: None,
        email: config::EmailConfig::default(),
        public_dashboard_url: "http://localhost:4200".into(),
        db_max_connections: 2,
        db_acquire_timeout_ms: 5000,
        ready_probe_timeout_ms: 5000,
        shutdown_grace_seconds: 1,
        docs_enabled: false,
        ai_key_encryption_key: Some("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=".into()),
        integration_secrets_key: None,
        secrets_root_key: None,
        secrets_root_key_previous: None,
        auth_mfa_required: false,
        ai_openai_base_url: None,
        ai_anthropic_base_url: None,
        ai_gemini_base_url: None,
        s3: None,
        rate_limit_enabled: true,
        rate_limit_login_max: 10,
        rate_limit_login_window_secs: 60,
        password_reset_limits: Default::default(),
        login_lockout: Default::default(),
        rate_limit_max_override: 10000,
        rate_limit_fail_mode: "auth_closed".into(),
        security_headers_enabled: true,
        csp_policy:
            "default-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'".into(),
        csp_report_only: true,
        hsts_max_age: 31536000,
        otlp_endpoint: None,
        trace_sample_ratio: 1.0,
        sentry_dsn: None,
        release_sha: None,
        trusted_proxy: false,
        outbound_http: config::OutboundHttpConfig::default(),
    }
}

fn app_state(pool: sqlx::PgPool) -> AppState {
    let cfg = test_config();
    AppState {
        config: Arc::new(cfg.clone()),
        db: pool.clone(),
        cache: Arc::new(cache::Cache::new("redis://127.0.0.1:6379").unwrap()),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(45)),
        ai: ai::AiService::from_config(pool, &cfg).unwrap(),
        budget_resolver: Arc::new(cache::limiter::BudgetResolver::new(10_000)),
    }
}

fn require_db_tests() -> bool {
    std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
}

async fn get_pool() -> Option<sqlx::PgPool> {
    let url = match std::env::var("DATABASE_URL") {
        Ok(value) => value,
        Err(_) => {
            eprintln!("skipping platform analytics tests: DATABASE_URL not set");
            if require_db_tests() {
                panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            }
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        eprintln!("skipping platform analytics tests: DATABASE_URL is unreachable");
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        return None;
    }
    Some(pool)
}

async fn setup(_pool: &sqlx::PgPool) {
    db::testing::migrate().await;
    sqlx::query("DELETE FROM escalations")
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "TRUNCATE TABLE conversation_feedback, ai_generations, \
         ai_usage_records, agent_configurations, messages, \
         customer_channel_identifiers, customers, conversations, \
         widget_sessions, widget_instances, outbox_events, audit_chain_links, audit_chain_heads, audit_logs, \
         tenant_invitations, tenant_memberships, tenants, users \
         RESTART IDENTITY CASCADE",
    )
    .execute(&db::testing::owner_pool())
    .await
    .unwrap();
}

async fn send(pool: sqlx::PgPool, request: Request<Body>) -> Response {
    router::app_with_test_routes(app_state(pool))
        .oneshot(request)
        .await
        .expect("request should complete")
}

async fn body_json(response: Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn session_cookie(pool: &sqlx::PgPool, user_id: Uuid) -> String {
    let issued = session_fixture::start(pool, &TEST_ENV, user_id).await;
    format!("__Host-app_session={}", issued.access_token)
}

async fn authenticated_request(
    pool: &sqlx::PgPool,
    uri: &str,
    method: Method,
    user_id: Uuid,
) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .method(method)
        .header("cookie", session_cookie(pool, user_id).await)
        .body(Body::empty())
        .unwrap()
}

async fn tenant_request(
    pool: &sqlx::PgPool,
    uri: &str,
    method: Method,
    user_id: Uuid,
    tenant_id: Uuid,
) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .method(method)
        .header("cookie", session_cookie(pool, user_id).await)
        .header("X-Tenant-ID", tenant_id.to_string())
        .body(Body::empty())
        .unwrap()
}

async fn seed_tenant(pool: &sqlx::PgPool, status: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug, status) VALUES ($1, $2, $3) RETURNING id")
        .bind("Test Tenant")
        .bind(format!("tt-{}", Uuid::new_v4().simple()))
        .bind(status)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_soft_deleted_tenant(pool: &sqlx::PgPool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tenants (name, slug, status, deleted_at) VALUES ($1, $2, 'active', now()) RETURNING id",
    )
    .bind("Deleted Tenant")
    .bind(format!("dt-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn seed_user(pool: &sqlx::PgPool, platform_role: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (email, display_name, platform_role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("pa_{}@example.com", Uuid::new_v4()))
    .bind("Platform Analytics User")
    .bind(platform_role)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn seed_membership(_pool: &sqlx::PgPool, tenant_id: Uuid, user_id: Uuid) {
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, 'admin')",
    )
    .bind(tenant_id)
    .bind(user_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

async fn seed_customer(_pool: &sqlx::PgPool, tenant_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) \
         VALUES ($1, $2) RETURNING id",
    )
    .bind(tenant_id)
    .bind("Platform Analytics Customer")
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_conversation(_pool: &sqlx::PgPool, tenant_id: Uuid, customer_id: Uuid, status: &str) {
    sqlx::query(
        "INSERT INTO conversations (tenant_id, customer_id, status, channel) VALUES ($1, $2, $3, 'web_chat')",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(status)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

async fn seed_ai_usage(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    status: &str,
    tokens_in: i64,
    tokens_out: i64,
    created_at: &str,
) {
    sqlx::query(
        "INSERT INTO ai_usage_records (tenant_id, provider, model, status, streamed, input_tokens, output_tokens, latency_ms, created_at) VALUES ($1, 'openai', 'gpt-4o', $2, false, $3, $4, 100, $5::timestamptz)",
    )
    .bind(tenant_id)
    .bind(status)
    .bind(tokens_in)
    .bind(tokens_out)
    .bind(created_at)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

struct AiCostFixture<'a> {
    tenant_id: Uuid,
    model: &'a str,
    input_tokens: i32,
    output_tokens: i32,
    cached_read_tokens: i32,
    cache_write_tokens: i32,
    credential_scope: Option<&'a str>,
    cost_micros: Option<i64>,
    price_id: Option<Uuid>,
    cost_status: &'a str,
    created_at: &'a str,
}

async fn seed_ai_cost_usage(owner: &sqlx::PgPool, fixture: AiCostFixture<'_>) {
    let cost_currency = fixture.cost_micros.map(|_| "USD");
    sqlx::query(
        "INSERT INTO ai_usage_records (
            tenant_id, provider, model, input_tokens, output_tokens, status,
            streamed, latency_ms, created_at, cached_read_tokens, cache_write_tokens,
            credential_scope, cost_micros, cost_currency, price_id, cost_status
         ) VALUES ($1, 'openai', $2, $3, $4, 'success', false, 1, $5::timestamptz,
                   $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(fixture.tenant_id)
    .bind(fixture.model)
    .bind(fixture.input_tokens)
    .bind(fixture.output_tokens)
    .bind(fixture.created_at)
    .bind(fixture.cached_read_tokens)
    .bind(fixture.cache_write_tokens)
    .bind(fixture.credential_scope)
    .bind(fixture.cost_micros)
    .bind(cost_currency)
    .bind(fixture.price_id)
    .bind(fixture.cost_status)
    .execute(owner)
    .await
    .unwrap();
}

#[tokio::test]
#[serial]
async fn platform_ai_cost_analytics_groups_utc_scopes_and_incomplete_calls() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let owner = db::testing::owner_pool();
    let tenant_a = seed_tenant(&pool, "active").await;
    let tenant_b = seed_tenant(&pool, "active").await;
    let admin = seed_user(&pool, Some("super_admin")).await;
    let created_by = seed_user(&pool, None).await;
    let model = format!("cost-analytics-{}", Uuid::new_v4().simple());
    let price_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_model_prices (
            provider, model, input_micro_usd_per_million, output_micro_usd_per_million,
            effective_from, created_by
         ) VALUES ('openai', $1, 1000000, 2000000, '2026-01-01T00:00:00Z', $2)
         RETURNING id",
    )
    .bind(&model)
    .bind(created_by)
    .fetch_one(&owner)
    .await
    .unwrap();

    let writer = db::testing::seed_pool();
    for fixture in [
        AiCostFixture {
            tenant_id: tenant_a,
            model: &model,
            input_tokens: 100,
            output_tokens: 20,
            cached_read_tokens: 10,
            cache_write_tokens: 5,
            credential_scope: Some("platform"),
            cost_micros: Some(1_000),
            price_id: Some(price_id),
            cost_status: "priced",
            created_at: "2026-01-31T23:30:00Z",
        },
        AiCostFixture {
            tenant_id: tenant_a,
            model: &model,
            input_tokens: 200,
            output_tokens: 40,
            cached_read_tokens: 20,
            cache_write_tokens: 10,
            credential_scope: Some("platform"),
            cost_micros: Some(2_000),
            price_id: Some(price_id),
            cost_status: "priced",
            created_at: "2026-02-01T00:30:00Z",
        },
        AiCostFixture {
            tenant_id: tenant_a,
            model: &model,
            input_tokens: 300,
            output_tokens: 60,
            cached_read_tokens: 30,
            cache_write_tokens: 15,
            credential_scope: Some("tenant"),
            cost_micros: Some(3_000),
            price_id: Some(price_id),
            cost_status: "priced",
            created_at: "2026-01-31T20:00:00Z",
        },
        AiCostFixture {
            tenant_id: tenant_a,
            model: &model,
            input_tokens: 400,
            output_tokens: 80,
            cached_read_tokens: 40,
            cache_write_tokens: 20,
            credential_scope: None,
            cost_micros: Some(4_000),
            price_id: Some(price_id),
            cost_status: "priced",
            created_at: "2026-01-31T21:00:00Z",
        },
        AiCostFixture {
            tenant_id: tenant_a,
            model: &model,
            input_tokens: 50,
            output_tokens: 25,
            cached_read_tokens: 0,
            cache_write_tokens: 0,
            credential_scope: Some("platform"),
            cost_micros: None,
            price_id: None,
            cost_status: "unknown_model",
            created_at: "2026-01-31T22:00:00Z",
        },
        AiCostFixture {
            tenant_id: tenant_a,
            model: &model,
            input_tokens: 0,
            output_tokens: 0,
            cached_read_tokens: 0,
            cache_write_tokens: 0,
            credential_scope: Some("platform"),
            cost_micros: None,
            price_id: None,
            cost_status: "no_tokens",
            created_at: "2026-01-31T22:30:00Z",
        },
        AiCostFixture {
            tenant_id: tenant_b,
            model: "another-model",
            input_tokens: 0,
            output_tokens: 0,
            cached_read_tokens: 0,
            cache_write_tokens: 0,
            credential_scope: Some("tenant"),
            cost_micros: None,
            price_id: None,
            cost_status: "not_computed",
            created_at: "2026-01-31T23:00:00Z",
        },
    ] {
        seed_ai_cost_usage(&writer, fixture).await;
    }

    let response = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/ai-costs?from=2026-01-31&to=2026-02-01&grouping=day&limit=10",
            Method::GET,
            admin,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let rows = body["data"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(body["truncated"], false);

    let jan_platform = rows
        .iter()
        .find(|row| {
            row["model"] == model
                && row["period_start"] == "2026-01-31"
                && row["credential_scope"] == "platform"
        })
        .unwrap();
    assert_eq!(jan_platform["cost_micros"], 1_000);
    assert_eq!(jan_platform["currency"], "USD");
    assert_eq!(jan_platform["input_tokens"], 150);
    assert_eq!(jan_platform["output_tokens"], 45);
    assert_eq!(jan_platform["cached_read_tokens"], 10);
    assert_eq!(jan_platform["cache_write_tokens"], 5);
    assert_eq!(jan_platform["priced_calls"], 1);
    assert_eq!(jan_platform["unknown_model_calls"], 1);
    assert_eq!(jan_platform["not_computed_calls"], 0);
    assert_eq!(jan_platform["no_tokens_calls"], 1);

    let feb_platform = rows
        .iter()
        .find(|row| {
            row["model"] == model
                && row["period_start"] == "2026-02-01"
                && row["credential_scope"] == "platform"
        })
        .unwrap();
    assert_eq!(feb_platform["cost_micros"], 2_000);
    assert_eq!(feb_platform["input_tokens"], 200);

    let month_response = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/ai-costs?from=2026-01-31&to=2026-02-01&grouping=month&limit=10",
            Method::GET,
            admin,
        )
        .await,
    )
    .await;
    assert_eq!(month_response.status(), StatusCode::OK);
    let month_body = body_json(month_response).await;
    let month_rows = month_body["data"].as_array().unwrap();
    let month_platform = month_rows
        .iter()
        .find(|row| {
            row["model"] == model
                && row["period_start"] == "2026-01-01"
                && row["credential_scope"] == "platform"
        })
        .unwrap();
    assert_eq!(month_platform["cost_micros"], 1_000);
    assert_eq!(month_platform["priced_calls"], 1);
    assert_eq!(month_platform["unknown_model_calls"], 1);
    let feb_month_platform = month_rows
        .iter()
        .find(|row| {
            row["model"] == model
                && row["period_start"] == "2026-02-01"
                && row["credential_scope"] == "platform"
        })
        .unwrap();
    assert_eq!(feb_month_platform["cost_micros"], 2_000);
    assert_eq!(feb_month_platform["priced_calls"], 1);

    let single_day = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/ai-costs?from=2026-01-31&to=2026-01-31&grouping=day",
            Method::GET,
            admin,
        )
        .await,
    )
    .await;
    assert_eq!(single_day.status(), StatusCode::OK);
    let single_day_body = body_json(single_day).await;
    assert_eq!(single_day_body["range"]["from"], "2026-01-31");
    assert_eq!(single_day_body["range"]["to"], "2026-01-31");
    assert!(single_day_body["data"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| { row["period_start"] == "2026-01-31" }));

    let truncated = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/ai-costs?from=2026-01-31&to=2026-02-01&grouping=day&limit=1",
            Method::GET,
            admin,
        )
        .await,
    )
    .await;
    let truncated_body = body_json(truncated).await;
    assert_eq!(truncated_body["data"].as_array().unwrap().len(), 1);
    assert_eq!(truncated_body["truncated"], true);
    assert_eq!(truncated_body["data"][0]["period_start"], "2026-02-01");

    let mut audit = owner.begin().await.unwrap();
    db::testing::become_platform(&mut audit).await;
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs
         WHERE action = 'xtenant.platform_ai_cost_analytics'
           AND resource_type = 'cross_tenant_access' AND actor_user_id = $1",
    )
    .bind(admin)
    .fetch_one(&mut *audit)
    .await
    .unwrap();
    audit.rollback().await.unwrap();
    assert_eq!(
        audit_count, 3,
        "distinct day, single-day, and month reports are audited per actor"
    );
}

#[tokio::test]
#[serial]
async fn platform_ai_cost_analytics_requires_permission_and_valid_query() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "active").await;
    let tenant_user = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, tenant_user).await;
    let admin = seed_user(&pool, Some("super_admin")).await;
    let uri = "/api/v1/platform/analytics/ai-costs?from=2026-01-01&to=2026-01-02";

    let unauthenticated = send(pool.clone(), Request::get(uri).body(Body::empty()).unwrap()).await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let forbidden = send(
        pool.clone(),
        tenant_request(&pool, uri, Method::GET, tenant_user, tenant_id).await,
    )
    .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    for query in [
        "from=invalid&to=2026-01-02",
        "from=2026-01-02&to=2026-01-01",
        "from=2025-01-01&to=2026-01-02",
        "from=2026-01-01&to=2026-01-02&grouping=hour",
        "from=2026-01-01&to=2026-01-02&limit=1001",
        "from=2026-01-01&to=2026-01-02&limit=invalid",
    ] {
        let response = send(
            pool.clone(),
            authenticated_request(
                &pool,
                &format!("/api/v1/platform/analytics/ai-costs?{query}"),
                Method::GET,
                admin,
            )
            .await,
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}"
        );
    }
}

#[tokio::test]
#[serial]
async fn platform_analytics_summary_includes_all_tenants_excluding_soft_deleted() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;

    seed_tenant(&pool, "active").await;
    seed_tenant(&pool, "active").await;
    seed_tenant(&pool, "suspended").await;
    seed_soft_deleted_tenant(&pool).await;

    let user_id = seed_user(&pool, Some("super_admin")).await;
    let response = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/summary",
            Method::GET,
            user_id,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let body = body_json(response).await;
    assert_eq!(body["tenants"]["total"], 3);
    assert_eq!(body["tenants"]["active"], 2);
    assert_eq!(body["tenants"]["suspended"], 1);
}

#[tokio::test]
#[serial]
async fn platform_analytics_active_conversations_counts_open_and_pending() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;

    let t1 = seed_tenant(&pool, "active").await;
    let t2 = seed_tenant(&pool, "active").await;
    let c1 = seed_customer(&pool, t1).await;
    let c2 = seed_customer(&pool, t2).await;
    seed_conversation(&pool, t1, c1, "open").await;
    seed_conversation(&pool, t1, c1, "open").await;
    seed_conversation(&pool, t2, c2, "pending").await;
    seed_conversation(&pool, t2, c2, "resolved").await;

    let user_id = seed_user(&pool, Some("super_admin")).await;
    let response = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/summary",
            Method::GET,
            user_id,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let body = body_json(response).await;
    assert_eq!(body["active_conversations"], 3);
}

#[tokio::test]
#[serial]
async fn platform_analytics_ai_usage_totals_match() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;

    let t1 = seed_tenant(&pool, "active").await;
    let t2 = seed_tenant(&pool, "active").await;
    seed_ai_usage(&pool, t1, "success", 100, 10, "2026-07-20T00:00:00Z").await;
    seed_ai_usage(&pool, t1, "failure", 50, 5, "2026-07-21T00:00:00Z").await;
    seed_ai_usage(&pool, t2, "success", 200, 20, "2026-07-22T00:00:00Z").await;

    let user_id = seed_user(&pool, Some("super_admin")).await;
    let response = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/summary?from=2026-07-19&to=2026-07-23",
            Method::GET,
            user_id,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let body = body_json(response).await;
    assert_eq!(body["ai_usage"]["total_calls"], 3);
    assert_eq!(body["ai_usage"]["successful_calls"], 2);
    assert_eq!(body["ai_usage"]["failed_calls"], 1);
    assert_eq!(body["ai_usage"]["input_tokens"], 350);
    assert_eq!(body["ai_usage"]["output_tokens"], 35);
}

#[tokio::test]
#[serial]
async fn platform_analytics_invalid_date_range_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let user_id = seed_user(&pool, Some("super_admin")).await;

    // from > to
    let resp = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/summary?from=2026-07-25&to=2026-06-25",
            Method::GET,
            user_id,
        )
        .await,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // span > 365 days
    let resp = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/summary?from=2025-01-01&to=2026-07-25",
            Method::GET,
            user_id,
        )
        .await,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
#[serial]
async fn platform_analytics_defaults_to_last_30_days() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let user_id = seed_user(&pool, Some("super_admin")).await;

    let response = send(
        pool.clone(),
        authenticated_request(
            &pool,
            "/api/v1/platform/analytics/summary",
            Method::GET,
            user_id,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial]
async fn platform_analytics_tenant_role_user_gets_403() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "active").await;
    let user_id = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, user_id).await;

    let response = send(
        pool.clone(),
        tenant_request(
            &pool,
            "/api/v1/platform/analytics/summary",
            Method::GET,
            user_id,
            tenant_id,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
