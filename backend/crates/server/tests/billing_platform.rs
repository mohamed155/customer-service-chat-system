#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
                                                                   // Platform billing plan + subscription integration tests (spec 031 / T045).

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::SubsecRound;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use serial_test::serial;
use server::router;
use server::state::AppState;
use tokio::sync::{oneshot, Mutex, Semaphore};
use tracing::instrument::WithSubscriber;

use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_ENV: config::Environment = config::Environment::Test;
type CancellationState = (
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
);
type PendingUndoState = (
    Option<Uuid>,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
);

struct PaddleResponseGate {
    body: Value,
    subscription_id: String,
    received: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

struct PaddleMultiResponseGate {
    body: Value,
    created_transaction_id: String,
    received: Mutex<Vec<oneshot::Sender<()>>>,
    release: Semaphore,
}

struct DelayedFirstPlanChange {
    price_a: String,
    subscription_id: String,
    received: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

#[derive(Clone, Default)]
struct PaddleRequestLog(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for PaddleRequestLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn held_paddle_response(State(state): State<Arc<PaddleResponseGate>>) -> Json<Value> {
    if let Some(received) = state.received.lock().await.take() {
        let _ = received.send(());
    }
    if let Some(release) = state.release.lock().await.take() {
        tokio::time::timeout(Duration::from_secs(30), release)
            .await
            .expect("the test did not release the Paddle response before the deadline")
            .expect("the test dropped the Paddle response gate without releasing it");
    }
    Json(state.body.clone())
}

async fn held_multi_paddle_response(
    State(state): State<Arc<PaddleMultiResponseGate>>,
) -> Json<Value> {
    if let Some(received) = state.received.lock().await.pop() {
        let _ = received.send(());
    }
    if let Ok(permit) = state.release.acquire().await {
        permit.forget();
    }
    Json(state.body.clone())
}

async fn create_paddle_checkout(
    State(state): State<Arc<PaddleMultiResponseGate>>,
) -> (StatusCode, Json<Value>) {
    (
        StatusCode::CREATED,
        Json(json!({
            "data":{"id":state.created_transaction_id,"checkout":{"url":"https://billing.example.test/new"}}
        })),
    )
}

async fn held_or_immediate_plan_change(
    State(state): State<Arc<DelayedFirstPlanChange>>,
    Json(request): Json<Value>,
) -> Response {
    let price_id = request["items"][0]["price_id"].as_str().unwrap_or_default();
    if price_id == state.price_a {
        if let Some(received) = state.received.lock().await.take() {
            let _ = received.send(());
        }
        if let Some(release) = state.release.lock().await.take() {
            tokio::time::timeout(Duration::from_secs(40), release)
                .await
                .expect("the test did not release plan A's rejection before the deadline")
                .expect("the test dropped the rejection gate without releasing it");
        }
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":{"code":"rejected"}})),
        )
            .into_response();
    }
    Json(json!({
        "data":{"id":state.subscription_id,"status":"active","items":[{"price":{"id":price_id}}]}
    }))
    .into_response()
}

async fn paddle_preview_response() -> Json<Value> {
    Json(json!({"data":{"immediate_transaction":null}}))
}

async fn paddle_undo_cancel(State(state): State<Arc<PaddleResponseGate>>) -> Json<Value> {
    Json(json!({
        "data": {"id": state.subscription_id, "status": "active", "items": []}
    }))
}

async fn wait_until_blocked_by(
    pool: &sqlx::PgPool,
    blocker_pid: i32,
) -> chrono::DateTime<chrono::Utc> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let observed_at = sqlx::query_scalar(
                "SELECT clock_timestamp() WHERE EXISTS (SELECT 1 FROM pg_stat_activity activity WHERE $1 = ANY(pg_blocking_pids(activity.pid)))",
            )
            .bind(blocker_pid)
            .fetch_optional(pool)
            .await
            .unwrap();
            if let Some(observed_at) = observed_at {
                return observed_at;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("request did not wait on the test's subscription row lock before the deadline")
}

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

fn config_for_paddle(paddle: &MockServer) -> config::AppConfig {
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    config
}

fn app_state(pool: sqlx::PgPool) -> AppState {
    app_state_with_config(pool, test_config())
}

fn app_state_with_config(pool: sqlx::PgPool, config: config::AppConfig) -> AppState {
    let redis_url = std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into());
    AppState {
        config: Arc::new(config.clone()),
        db: pool.clone(),
        cache: Arc::new(cache::Cache::new(&redis_url).unwrap()),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(45)),
        ai: ai::AiService::from_config(pool, &config).unwrap(),
        budget_resolver: Arc::new(cache::limiter::BudgetResolver::new(10_000)),
    }
}

fn paddle_signature(secret: &[u8], timestamp: i64, body: &[u8]) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap();
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b":");
    mac.update(body);
    format!(
        "ts={timestamp};h1={}",
        hex::encode(mac.finalize().into_bytes())
    )
}

fn require_db_tests() -> bool {
    std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
}

async fn get_pool() -> Option<sqlx::PgPool> {
    let url = match std::env::var("DATABASE_URL") {
        Ok(value) => value,
        Err(_) => {
            if require_db_tests() {
                panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            }
            eprintln!("skipping billing platform tests: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping billing platform tests: DATABASE_URL is unreachable");
        return None;
    }
    Some(pool)
}

async fn send(pool: sqlx::PgPool, request: Request<Body>) -> Response {
    router::app_with_test_routes(app_state(pool))
        .oneshot(request)
        .await
        .expect("request should complete")
}

async fn body_json(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn platform_request(
    uri: &str,
    method: Method,
    user_id: Uuid,
    body: Option<Value>,
) -> Request<Body> {
    let builder = Request::builder()
        .uri(uri)
        .method(method)
        .header("X-Dev-User-Id", user_id.to_string());
    if let Some(body) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

fn tenant_request(
    uri: &str,
    method: Method,
    user_id: Uuid,
    tenant_id: Uuid,
    body: Option<Value>,
) -> Request<Body> {
    let builder = Request::builder()
        .uri(uri)
        .method(method)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string());
    if let Some(body) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

async fn seed_user(pool: &sqlx::PgPool, platform_role: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (email, display_name, platform_role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!(
        "billing_platform_{}@test.example",
        Uuid::new_v4().simple()
    ))
    .bind("Billing Platform Test User")
    .bind(platform_role)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn seed_tenant(pool: &sqlx::PgPool, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind(name)
        .bind(format!("bp-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[serial(billing_platform)]
async fn tenant_admin_cannot_manage_billing_and_unconfigured_plans_are_unavailable() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Tenant Billing Permissions").await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'admin','active')",
    )
    .bind(tenant)
    .bind(user)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let denied = send(
        pool.clone(),
        tenant_request(
            "/api/v1/tenant/billing/checkout",
            Method::POST,
            user,
            tenant,
            Some(json!({"plan_id":Uuid::new_v4()})),
        ),
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let unavailable = send(
        pool,
        tenant_request(
            "/api/v1/tenant/billing/plans",
            Method::GET,
            user,
            tenant,
            None,
        ),
    )
    .await;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
#[serial(billing_platform)]
async fn tenant_plan_list_marks_pending_as_false_without_an_intent_and_only_on_the_pending_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let owner = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Plan List Pending Flags").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(owner).execute(&db::testing::seed_pool()).await.unwrap();
    let finance = seed_user(&pool, Some("finance")).await;
    let pending_plan = create_plan_via_api(&pool, finance, "C1 pending listed plan").await;
    let pending_price = format!("pri_pending_list_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(pending_plan)
        .bind(&pending_price)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    config.outbound_http.paddle.api_base_url = "https://api.example.test".into();
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));

    let no_pending = app()
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/plans",
            Method::GET,
            owner,
            tenant,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(no_pending.status(), StatusCode::OK);
    let no_pending: Value = body_json(no_pending).await;
    assert!(no_pending["plans"]
        .as_array()
        .unwrap()
        .iter()
        .all(|plan| plan["pending"] == false));

    let current_plan: Uuid =
        sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default=true")
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,pending_plan_id,pending_plan_requested_at,pending_plan_effective_at) VALUES ($1,$2,'active','paddle',$3,'active',$4,now(),now()+interval '1 day')")
        .bind(tenant).bind(current_plan).bind(format!("sub_plan_list_{}", Uuid::new_v4().simple())).bind(pending_plan)
        .execute(&db::testing::seed_pool()).await.unwrap();
    let with_pending = app()
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/plans",
            Method::GET,
            owner,
            tenant,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(with_pending.status(), StatusCode::OK);
    let with_pending: Value = body_json(with_pending).await;
    let pending_rows: Vec<_> = with_pending["plans"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|plan| plan["pending"] == true)
        .collect();
    assert_eq!(pending_rows.len(), 1);
    assert_eq!(pending_rows[0]["id"], pending_plan.to_string());
}

#[tokio::test]
#[serial(billing_platform)]
async fn paused_paddle_subscription_blocks_a_second_tenant_checkout() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":"txn_should_not_exist","checkout":{"url":"https://billing.example.test/checkout"}}
        })))
        .expect(0)
        .mount(&paddle)
        .await;

    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Paused Checkout Block").await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')",
    )
    .bind(tenant)
    .bind(actor)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 Paddle plan",
    )
    .await;
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(format!("pri_c1_{}", Uuid::new_v4().simple()))
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) \
         VALUES ($1,$2,'canceled','paddle',$3,'paused')",
    )
    .bind(tenant)
    .bind(plan_id)
    .bind(format!("sub_c1_{}", Uuid::new_v4().simple()))
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = router::app_with_test_routes(app_state_with_config(pool, config));
    let response = app
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/checkout",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":plan_id})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[serial(billing_platform)]
async fn reused_checkout_404_is_retired_and_replaced_in_the_same_request() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Missing Paddle Transaction Retry").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 missing transaction plan",
    )
    .await;
    let price_id = format!("pri_missing_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(&price_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let old_transaction = format!("txn_missing_{}", Uuid::new_v4().simple());
    let old_checkout: Uuid = sqlx::query_scalar("INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day') RETURNING id")
        .bind(tenant).bind(plan_id).bind(&old_transaction).fetch_one(&db::testing::seed_pool()).await.unwrap();
    Mock::given(method("GET"))
        .and(path(format!("/transactions/{old_transaction}")))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&paddle)
        .await;
    let new_transaction = format!("txn_recovered_{}", Uuid::new_v4().simple());
    Mock::given(method("POST")).and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":new_transaction,"checkout":{"url":"https://billing.example.test/recovered"}}
        }))).expect(1).mount(&paddle).await;
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let response = router::app_with_test_routes(app_state_with_config(pool.clone(), config))
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/checkout",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":plan_id})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let (old_status, new_status): (String, String) = sqlx::query_as(
        "SELECT old.status,new.status FROM billing_checkouts old CROSS JOIN billing_checkouts new WHERE old.id=$1 AND new.paddle_transaction_id=$2",
    ).bind(old_checkout).bind(&new_transaction).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(old_status, "expired");
    assert_eq!(new_status, "open");

    sqlx::query("UPDATE billing_checkouts SET status='expired' WHERE paddle_transaction_id=$1")
        .bind(&new_transaction)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let paid_transaction = format!("txn_completed_{}", Uuid::new_v4().simple());
    let paid_checkout: Uuid = sqlx::query_scalar("INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day') RETURNING id")
        .bind(tenant).bind(plan_id).bind(&paid_transaction).fetch_one(&db::testing::seed_pool()).await.unwrap();
    Mock::given(method("GET"))
        .and(path(format!("/transactions/{paid_transaction}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data":{"id":paid_transaction,"status":"completed"}})),
        )
        .expect(1)
        .mount(&paddle)
        .await;
    let mut completed_config = test_config();
    completed_config.outbound_http.paddle.api_key = Some("test-api-key".into());
    completed_config.outbound_http.paddle.api_base_url = paddle.uri();
    completed_config.outbound_http.paddle.checkout_base_url =
        Some("https://billing.example.test".into());
    let already_paid =
        router::app_with_test_routes(app_state_with_config(pool.clone(), completed_config))
            .oneshot(tenant_request(
                "/api/v1/tenant/billing/checkout",
                Method::POST,
                actor,
                tenant,
                Some(json!({"plan_id":plan_id})),
            ))
            .await
            .unwrap();
    assert_eq!(already_paid.status(), StatusCode::CONFLICT);
    let still_open: String = sqlx::query_scalar("SELECT status FROM billing_checkouts WHERE id=$1")
        .bind(paid_checkout)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert_eq!(still_open, "open");

    sqlx::query("UPDATE billing_checkouts SET status='expired' WHERE id=$1")
        .bind(paid_checkout)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let paid_transaction = format!("txn_paid_{}", Uuid::new_v4().simple());
    let paid_checkout: Uuid = sqlx::query_scalar("INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day') RETURNING id")
        .bind(tenant).bind(plan_id).bind(&paid_transaction).fetch_one(&db::testing::seed_pool()).await.unwrap();
    Mock::given(method("GET"))
        .and(path(format!("/transactions/{paid_transaction}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data":{"id":paid_transaction,"status":"paid"}})),
        )
        .expect(1)
        .mount(&paddle)
        .await;
    let paid_config = config_for_paddle(&paddle);
    let paid_response =
        router::app_with_test_routes(app_state_with_config(pool.clone(), paid_config))
            .oneshot(tenant_request(
                "/api/v1/tenant/billing/checkout",
                Method::POST,
                actor,
                tenant,
                Some(json!({"plan_id":plan_id})),
            ))
            .await
            .unwrap();
    assert_eq!(paid_response.status(), StatusCode::CONFLICT);
    let still_paid_open: String =
        sqlx::query_scalar("SELECT status FROM billing_checkouts WHERE id=$1")
            .bind(paid_checkout)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(still_paid_open, "open");
}

#[tokio::test]
#[serial(billing_platform)]
async fn competing_missing_checkout_replacements_return_conflict_instead_of_500() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Concurrent Missing Checkout").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 concurrent replacement plan",
    )
    .await;
    let price_id = format!("pri_concurrent_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(&price_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let old_transaction = format!("txn_old_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day')")
        .bind(tenant).bind(plan_id).bind(&old_transaction).execute(&db::testing::seed_pool()).await.unwrap();
    let (received_a_tx, received_a_rx) = oneshot::channel();
    let (received_b_tx, received_b_rx) = oneshot::channel();
    let gate = Arc::new(PaddleMultiResponseGate {
        body: json!({"data":{"id":old_transaction,"status":"canceled"}}),
        created_transaction_id: format!("txn_new_{}", Uuid::new_v4().simple()),
        received: Mutex::new(vec![received_a_tx, received_b_tx]),
        release: Semaphore::new(0),
    });
    let new_transaction = gate.created_transaction_id.clone();
    let paddle_app = Router::new()
        .route(
            &format!("/transactions/{old_transaction}"),
            get(held_multi_paddle_response),
        )
        .route("/transactions", post(create_paddle_checkout))
        .with_state(Arc::clone(&gate));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));
    let request = || {
        tenant_request(
            "/api/v1/tenant/billing/checkout",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":plan_id})),
        )
    };
    let response_a = tokio::spawn(app().oneshot(request()));
    let response_b = tokio::spawn(app().oneshot(request()));
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(received_a_rx, received_b_rx).expect("both transaction lookups arrived");
    })
    .await
    .expect("both provider lookups should reach the response gate");
    gate.release.add_permits(2);
    let statuses = [
        response_a.await.unwrap().unwrap().status(),
        response_b.await.unwrap().unwrap().status(),
    ];
    assert!(statuses.contains(&StatusCode::CREATED));
    assert!(statuses.contains(&StatusCode::CONFLICT));
    let new_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing_checkouts WHERE tenant_id=$1 AND paddle_transaction_id=$2 AND status='open'",
    )
    .bind(tenant)
    .bind(&new_transaction)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(new_rows, 1);
    paddle_server.abort();
}

#[tokio::test]
#[serial(billing_platform)]
async fn replacement_checkout_rechecks_live_subscription_before_retiring_old_intent() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Replacement Became Live").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 replacement live race",
    )
    .await;
    let price_id = format!("pri_replacement_live_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(price_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let transaction_id = format!("txn_replacement_live_{}", Uuid::new_v4().simple());
    let old_checkout_id: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day') RETURNING id",
    ).bind(tenant).bind(plan_id).bind(&transaction_id).fetch_one(&db::testing::seed_pool()).await.unwrap();

    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let gate = Arc::new(PaddleResponseGate {
        body: json!({"data":{"id":transaction_id,"status":"canceled"}}),
        subscription_id: String::new(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("/transactions/{transaction_id}"),
            get(held_paddle_response),
        )
        .with_state(Arc::clone(&gate));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = router::app_with_test_routes(app_state_with_config(pool.clone(), config));
    let mut replacement = tokio::spawn(app.oneshot(tenant_request(
        "/api/v1/tenant/billing/checkout",
        Method::POST,
        actor,
        tenant,
        Some(json!({"plan_id":plan_id})),
    )));
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("replacement Paddle lookup timed out").expect("Paddle signal sender dropped");
        }
        completed = &mut replacement => {
            let response = completed.expect("replacement task panicked").expect("replacement request failed");
            panic!("replacement completed before provider lookup signal: {}", response.status());
        }
    }
    let current_plan = free_plan_id(&pool).await;
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) VALUES ($1,$2,'active','paddle',$3,'active')")
        .bind(tenant).bind(current_plan).bind(format!("sub_race_{}", Uuid::new_v4().simple()))
        .execute(&db::testing::seed_pool()).await.unwrap();
    release_tx.send(()).unwrap();
    let response = replacement.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let old_status: String = sqlx::query_scalar("SELECT status FROM billing_checkouts WHERE id=$1")
        .bind(old_checkout_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert_eq!(old_status, "open");
    paddle_server.abort();
}

#[tokio::test]
#[serial(billing_platform)]
async fn replacement_checkout_mapping_failure_expires_only_the_unmapped_intent() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Checkout Mapping Failure").await;
    let other_tenant = seed_tenant(&pool, "C1 Checkout Mapping Collision").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 mapping failure plan",
    )
    .await;
    let price_id = format!("pri_mapping_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(&price_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let transaction_id = format!("txn_collision_{}", Uuid::new_v4().simple());
    let collision_plan = free_plan_id(&pool).await;
    sqlx::query("INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day')")
        .bind(other_tenant).bind(collision_plan).bind(&transaction_id).execute(&db::testing::seed_pool()).await.unwrap();
    let old_transaction_id = format!("txn_old_mapping_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO billing_checkouts(tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day')")
        .bind(tenant).bind(plan_id).bind(&old_transaction_id).execute(&db::testing::seed_pool()).await.unwrap();
    Mock::given(method("GET"))
        .and(path(format!("/transactions/{old_transaction_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":{"id":old_transaction_id,"status":"canceled"}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":transaction_id,"checkout":{"url":"https://billing.example.test/new"}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let config = config_for_paddle(&paddle);
    let response = router::app_with_test_routes(app_state_with_config(pool.clone(), config))
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/checkout",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":plan_id})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let local_intent: (String, Option<String>) = sqlx::query_as(
        "SELECT status,paddle_transaction_id FROM billing_checkouts WHERE tenant_id=$1 AND plan_id=$2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(plan_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(local_intent, ("expired".into(), None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn paused_subscription_cannot_request_a_payment_method_update_link() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            "/subscriptions/.*/update-payment-method-transaction",
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&paddle)
        .await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Paused Payment Method").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 paused payment method plan",
    )
    .await;
    let price_id = format!("pri_paused_payment_method_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(price_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) VALUES ($1,$2,'canceled','paddle',$3,'paused')")
        .bind(tenant).bind(plan_id).bind(format!("sub_paused_pm_{}", Uuid::new_v4().simple())).execute(&db::testing::seed_pool()).await.unwrap();
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let response = router::app_with_test_routes(app_state_with_config(pool, config))
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/subscription/payment-method",
            Method::POST,
            actor,
            tenant,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[serial(billing_platform)]
async fn immediate_plan_change_intent_blocks_a_second_change_until_provider_settles() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Immediate Plan Change Reservation").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let current_plan = free_plan_id(&pool).await;
    let target_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 immediate change target",
    )
    .await;
    let target_price = format!("pri_change_{}", Uuid::new_v4().simple());
    sqlx::query(
        "UPDATE billing_plans SET provider_price_id=$2,monthly_price_cents=2400 WHERE id=$1",
    )
    .bind(target_plan)
    .bind(&target_price)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let subscription_id = format!("sub_change_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,next_billed_at) VALUES ($1,$2,'active','paddle',$3,'active',now()+interval '20 days')")
        .bind(tenant).bind(current_plan).bind(&subscription_id).execute(&db::testing::seed_pool()).await.unwrap();
    Mock::given(method("PATCH"))
        .and(path(format!("/subscriptions/{subscription_id}/preview")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data":{"immediate_transaction":null}})),
        )
        .expect(1)
        .mount(&paddle)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/subscriptions/{subscription_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":{"id":subscription_id,"status":"active","items":[{"price":{"id":target_price}}]}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));
    let request = || {
        tenant_request(
            "/api/v1/tenant/billing/subscription/change",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":target_plan})),
        )
    };
    let first = app().oneshot(request()).await.unwrap();
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    let second = app().oneshot(request()).await.unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let pending: (Option<Uuid>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT pending_plan_id,pending_plan_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(pending.0, Some(target_plan));
    assert!(pending.1.is_some());
}

#[tokio::test]
#[serial(billing_platform)]
async fn plan_change_rechecks_renewal_window_after_waiting_for_subscription_lock() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Renewal Window Lock Wait").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let current_plan = free_plan_id(&pool).await;
    let target_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 renewal lock target",
    )
    .await;
    let price_id = format!("pri_renewal_target_{}", Uuid::new_v4().simple());
    sqlx::query(
        "UPDATE billing_plans SET provider_price_id=$2,monthly_price_cents=2500 WHERE id=$1",
    )
    .bind(target_plan)
    .bind(&price_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let subscription_id = format!("sub_renewal_lock_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,next_billed_at) VALUES ($1,$2,'active','paddle',$3,'active',clock_timestamp()+interval '20 days')")
        .bind(tenant).bind(current_plan).bind(&subscription_id).execute(&db::testing::seed_pool()).await.unwrap();
    let (preview_received_tx, preview_received_rx) = oneshot::channel();
    let (preview_release_tx, preview_release_rx) = oneshot::channel();
    let paddle_state = Arc::new(PaddleResponseGate {
        body: json!({"data":{"immediate_transaction":null}}),
        subscription_id: subscription_id.clone(),
        received: Mutex::new(Some(preview_received_tx)),
        release: Mutex::new(Some(preview_release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("/subscriptions/{subscription_id}/preview"),
            patch(held_paddle_response),
        )
        .with_state(Arc::clone(&paddle_state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    config.outbound_http.paddle.http_timeouts.request_ms = 30_000;
    let app = router::app_with_test_routes(app_state_with_config(pool.clone(), config));
    let mut request = tokio::spawn(app.oneshot(tenant_request(
        "/api/v1/tenant/billing/subscription/change",
        Method::POST,
        actor,
        tenant,
        Some(json!({"plan_id":target_plan})),
    )));
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), preview_received_rx) => {
            signal.expect("preview request must reach the Paddle stand-in before deadline")
                .expect("Paddle stand-in must send preview signal");
        }
        completed = &mut request => {
            let response = completed.expect("request task must not panic").expect("request must complete");
            panic!("plan change completed before the preview gate signaled: {}", response.status());
        }
    }
    let observer = db::testing::seed_pool();
    let (holder, holder_pid, boundary) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut holder = observer.begin().await.unwrap();
        let holder_pid = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        // Arm the boundary only after admission. This update commits before the holder locks
        // the row, so the request must recheck the newly committed renewal date.
        let mut setup = observer.begin().await.unwrap();
        let boundary = sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "UPDATE tenant_subscriptions SET next_billed_at=clock_timestamp()+interval '30 minutes 3 seconds' \
             WHERE tenant_id=$1 RETURNING next_billed_at-interval '30 minutes'",
        )
        .bind(tenant)
        .fetch_one(&mut *setup)
        .await
        .unwrap();
        setup.commit().await.unwrap();
        sqlx::query("SELECT id FROM tenant_subscriptions WHERE tenant_id=$1 FOR UPDATE")
            .bind(tenant)
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        (holder, holder_pid, boundary)
    })
    .await
    .expect("could not set the near renewal date and lock the subscription before the deadline");
    preview_release_tx
        .send(())
        .expect("preview request ended before its response was released");
    tokio::select! {
        blocked_at = wait_until_blocked_by(&observer, holder_pid) => {
            assert!(blocked_at < boundary, "the request must be waiting on the row lock before entering the renewal window");
        }
        completed = &mut request => {
            let response = completed.expect("request task must not panic").expect("request must complete");
            panic!("plan change completed without waiting for the subscription lock: {}", response.status());
        }
    }
    tokio::select! {
        boundary_crossed = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let inside_window: bool = sqlx::query_scalar("SELECT clock_timestamp() >= $1")
                    .bind(boundary)
                    .fetch_one(&observer)
                    .await
                    .unwrap();
                if inside_window {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }) => {
            boundary_crossed.expect("renewal window did not begin while the row lock was held");
        }
        completed = &mut request => {
            let response = completed.expect("request task must not panic").expect("request must complete");
            panic!("plan change completed before the subscription lock was released: {}", response.status());
        }
    }
    tokio::time::timeout(Duration::from_secs(10), holder.commit())
        .await
        .expect("subscription row lock was not released before the deadline")
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(10), request)
        .await
        .expect("plan change did not complete after releasing the row lock")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    paddle_server.abort();
    let pending: Option<Uuid> = tokio::time::timeout(
        Duration::from_secs(10),
        sqlx::query_scalar("SELECT pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(&observer),
    )
    .await
    .expect("could not read the subscription after the request completed")
    .unwrap();
    assert_eq!(pending, None);
}

#[tokio::test]
#[serial(billing_platform)]
async fn downgrade_is_refused_when_renewal_date_moves_after_preview() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Renewal Date Changed After Preview").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let current_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 moved renewal current",
    )
    .await;
    let target_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 moved renewal target",
    )
    .await;
    let current_price = format!("pri_moved_current_{}", Uuid::new_v4().simple());
    let target_price = format!("pri_moved_target_{}", Uuid::new_v4().simple());
    for (plan, price, cents) in [
        (current_plan, &current_price, 5000),
        (target_plan, &target_price, 1000),
    ] {
        sqlx::query(
            "UPDATE billing_plans SET provider_price_id=$2,monthly_price_cents=$3 WHERE id=$1",
        )
        .bind(plan)
        .bind(price)
        .bind(cents)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }
    let subscription_id = format!("sub_moved_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,next_billed_at) VALUES ($1,$2,'active','paddle',$3,'active',clock_timestamp()+interval '20 days')")
        .bind(tenant).bind(current_plan).bind(&subscription_id).execute(&db::testing::seed_pool()).await.unwrap();
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let gate = Arc::new(PaddleResponseGate {
        body: json!({"data":{"immediate_transaction":null}}),
        subscription_id: subscription_id.clone(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("/subscriptions/{subscription_id}/preview"),
            patch(held_paddle_response),
        )
        .with_state(Arc::clone(&gate));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = router::app_with_test_routes(app_state_with_config(pool.clone(), config));
    let mut request = tokio::spawn(app.oneshot(tenant_request(
        "/api/v1/tenant/billing/subscription/change",
        Method::POST,
        actor,
        tenant,
        Some(json!({"plan_id":target_plan})),
    )));
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("preview did not reach the stand-in before deadline").expect("preview signal sender dropped");
        }
        completed = &mut request => {
            let response = completed.expect("request task panicked").expect("request failed");
            panic!("change completed before preview signal: {}", response.status());
        }
    }
    let mut holder = db::testing::seed_pool().begin().await.unwrap();
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM tenant_subscriptions WHERE tenant_id=$1 FOR UPDATE")
        .bind(tenant)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    sqlx::query("UPDATE tenant_subscriptions SET next_billed_at=clock_timestamp()+interval '21 days' WHERE tenant_id=$1")
        .bind(tenant).execute(&mut *holder).await.unwrap();
    release_tx.send(()).unwrap();
    let observer = db::testing::seed_pool();
    tokio::select! {
        _ = wait_until_blocked_by(&observer, holder_pid) => {},
        completed = &mut request => {
            let response = completed.expect("request task panicked").expect("request failed");
            panic!("change did not wait for row lock: {}", response.status());
        }
    }
    holder.commit().await.unwrap();
    let response = request.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_json(response).await;
    assert!(body
        .to_string()
        .contains("The subscription changed; reload billing and try again"));
    paddle_server.abort();
}

#[tokio::test]
#[serial(billing_platform)]
async fn rejected_old_plan_change_cannot_clear_a_replacement_intent() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Replaced Plan Change Intent").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let current_plan = free_plan_id(&pool).await;
    let plan_a = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 delayed plan A",
    )
    .await;
    let plan_b = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 replacement plan B",
    )
    .await;
    let price_a = format!("pri_a_{}", Uuid::new_v4().simple());
    let price_b = format!("pri_b_{}", Uuid::new_v4().simple());
    for (plan, price, cents) in [(plan_a, &price_a, 2400), (plan_b, &price_b, 3500)] {
        sqlx::query(
            "UPDATE billing_plans SET provider_price_id=$2,monthly_price_cents=$3 WHERE id=$1",
        )
        .bind(plan)
        .bind(price)
        .bind(cents)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }
    let subscription_id = format!("sub_change_race_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,next_billed_at) VALUES ($1,$2,'active','paddle',$3,'active',now()+interval '20 days')")
        .bind(tenant).bind(current_plan).bind(&subscription_id).execute(&db::testing::seed_pool()).await.unwrap();
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let gate = Arc::new(DelayedFirstPlanChange {
        price_a: price_a.clone(),
        subscription_id: subscription_id.clone(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("/subscriptions/{subscription_id}/preview"),
            patch(paddle_preview_response),
        )
        .route(
            &format!("/subscriptions/{subscription_id}"),
            patch(held_or_immediate_plan_change),
        )
        .with_state(Arc::clone(&gate));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let mut held_config = config.clone();
    // Keep A's HTTP deadline beyond the gate, B's deadline, and A's post-release deadline.
    held_config.outbound_http.paddle.http_timeouts.request_ms = 60_000;
    let app = |config| router::app_with_test_routes(app_state_with_config(pool.clone(), config));
    let req = |plan| {
        tenant_request(
            "/api/v1/tenant/billing/subscription/change",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":plan})),
        )
    };
    let rejection_log = PaddleRequestLog::default();
    let writer = rejection_log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let mut pending_a = tokio::spawn(
        app(held_config)
            .oneshot(req(plan_a))
            .with_subscriber(subscriber),
    );
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("plan A provider call did not reach its response gate before deadline")
                .expect("plan A response-gate signal sender dropped");
        }
        completed = &mut pending_a => {
            let response = completed.expect("plan A request task panicked").expect("plan A request failed");
            panic!("plan A completed before its held provider response: {}", response.status());
        }
    }
    let replacement = async {
        let aged = sqlx::query("UPDATE tenant_subscriptions SET pending_plan_requested_at=now()-interval '3 minutes',pending_plan_effective_at=now()-interval '1 minute' WHERE tenant_id=$1 AND pending_plan_id=$2")
            .bind(tenant).bind(plan_a).execute(&db::testing::seed_pool()).await.unwrap();
        assert_eq!(
            aged.rows_affected(),
            1,
            "only the exact A reservation may be aged"
        );
        let response_b = app(config).oneshot(req(plan_b)).await.unwrap();
        assert_eq!(response_b.status(), StatusCode::ACCEPTED);
        let (stored_plan, stored_token): (Option<Uuid>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
            "SELECT pending_plan_id,pending_plan_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
        ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
        assert_eq!(stored_plan, Some(plan_b));
        assert!(stored_token
            .is_some_and(|token| token > chrono::Utc::now() - chrono::Duration::minutes(1)));
        stored_token
    };
    let stored_token = tokio::select! {
        biased;
        completed = &mut pending_a => {
            let response = completed.expect("plan A request task panicked").expect("plan A request failed");
            panic!("plan A completed before its rejection was released: {}", response.status());
        }
        result = tokio::time::timeout(Duration::from_secs(20), replacement) => {
            result.expect("plan B did not replace plan A before the deadline")
        }
    };
    release_tx
        .send(())
        .expect("Paddle dropped the held rejection");
    let response_a = tokio::time::timeout(Duration::from_secs(10), pending_a)
        .await
        .expect("plan A did not complete after its HTTP 400 response was released")
        .unwrap()
        .unwrap();
    assert_eq!(response_a.status(), StatusCode::SERVICE_UNAVAILABLE);
    let log = String::from_utf8(rejection_log.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("provider returned HTTP status 400"),
        "plan A must observe a definitive HTTP 400 rejection to exercise cleanup, got {log}"
    );
    paddle_server.abort();
    let after_a: (Option<Uuid>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT pending_plan_id,pending_plan_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(after_a, (Some(plan_b), stored_token));
}

#[tokio::test]
#[serial(billing_platform)]
async fn checkout_failures_and_abandoned_intents_can_be_retried() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let transaction_ids = ["retry-1", "bad-origin", "retry-2", "after-crash"]
        .map(|suffix| format!("txn_{suffix}_{}", Uuid::new_v4().simple()));
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Checkout Intent Retry").await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')",
    )
    .bind(tenant)
    .bind(actor)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 Retryable checkout plan",
    )
    .await;
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(format!("pri_retry_{}", Uuid::new_v4().simple()))
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let request = || {
        tenant_request(
            "/api/v1/tenant/billing/checkout",
            Method::POST,
            actor,
            tenant,
            Some(json!({"plan_id":plan_id})),
        )
    };
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));

    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let first_state: String = sqlx::query_scalar(
        "SELECT status FROM billing_checkouts WHERE tenant_id=$1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(first_state, "expired");

    paddle.reset().await;
    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":transaction_ids[0].clone(),"checkout":{"url":"https://billing.example.test/pay"}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    sqlx::query("UPDATE billing_checkouts SET status='expired' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();

    paddle.reset().await;
    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":transaction_ids[1].clone(),"checkout":{"url":"https://evil.example.test/pay"}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bad_origin_state: String = sqlx::query_scalar(
        "SELECT status FROM billing_checkouts WHERE tenant_id=$1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(bad_origin_state, "expired");

    paddle.reset().await;
    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":transaction_ids[2].clone(),"checkout":{"url":"https://billing.example.test/pay"}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    sqlx::query("UPDATE billing_checkouts SET status='expired' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();

    let stale_id: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_checkouts(tenant_id,plan_id,status,created_at,expires_at) \
         VALUES ($1,$2,'open',now()-interval '3 minutes',now()+interval '1 day') RETURNING id",
    )
    .bind(tenant)
    .bind(plan_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    paddle.reset().await;
    Mock::given(method("POST"))
        .and(path("/transactions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data":{"id":transaction_ids[3].clone(),"checkout":{"url":"https://billing.example.test/pay"}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let stale_state: String =
        sqlx::query_scalar("SELECT status FROM billing_checkouts WHERE id=$1")
            .bind(stale_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(stale_state, "expired");

    sqlx::query("UPDATE billing_checkouts SET status='expired' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let young_id: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_checkouts(tenant_id,plan_id,status,created_at,expires_at) \
         VALUES ($1,$2,'open',now()-interval '30 seconds',now()+interval '1 day') RETURNING id",
    )
    .bind(tenant)
    .bind(plan_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let young_state: String =
        sqlx::query_scalar("SELECT status FROM billing_checkouts WHERE id=$1")
            .bind(young_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(young_state, "open");
    let expiration_audits: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM audit_logs WHERE tenant_id=$1 AND action='billing_checkout.intent_expired'",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(expiration_audits, 3);
}

#[tokio::test]
#[serial(billing_platform)]
async fn cancellation_only_arms_pause_after_paddle_confirms_and_clears_failed_intent() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Cancellation Confirmation").await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')",
    )
    .bind(tenant)
    .bind(actor)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 Cancel confirmation plan",
    )
    .await;
    let subscription_id = format!("sub_cancel_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(format!("pri_cancel_{}", Uuid::new_v4().simple()))
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,next_billed_at) \
         VALUES ($1,$2,'active','paddle',$3,'active',now()+interval '20 days')",
    )
    .bind(tenant)
    .bind(plan_id)
    .bind(&subscription_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let request = || {
        tenant_request(
            "/api/v1/tenant/billing/subscription/cancel",
            Method::POST,
            actor,
            tenant,
            None,
        )
    };
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));

    Mock::given(method("POST"))
        .and(path(format!("/subscriptions/{subscription_id}/cancel")))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let failed: CancellationState =
        sqlx::query_as("SELECT cancel_scheduled_at,cancel_requested_at,cancel_requested_effective_at FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(failed, (None, None, None));

    let effective_at = (chrono::Utc::now() + chrono::Duration::days(20))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    paddle.reset().await;
    Mock::given(method("POST"))
        .and(path(format!("/subscriptions/{subscription_id}/cancel")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":{"id":subscription_id,"status":"active","items":[],"scheduled_change":{"action":"cancel","effective_at":effective_at}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let confirmed: (Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT cancel_scheduled_at,cancel_requested_at FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(
        confirmed
            .0
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        effective_at
    );
    assert_eq!(confirmed.1, None);

    sqlx::query("UPDATE tenant_subscriptions SET cancel_requested_at=now(),cancel_requested_effective_at=now()+interval '1 day' WHERE tenant_id=$1")
        .bind(tenant).execute(&db::testing::seed_pool()).await.unwrap();
    let undo_during_cancel = app()
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/subscription/cancel",
            Method::DELETE,
            actor,
            tenant,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(undo_during_cancel.status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE tenant_subscriptions SET cancel_requested_at=NULL,cancel_requested_effective_at=NULL WHERE tenant_id=$1")
        .bind(tenant).execute(&db::testing::seed_pool()).await.unwrap();

    paddle.reset().await;
    Mock::given(method("PATCH"))
        .and(path(format!("/subscriptions/{subscription_id}")))
        .and(wiremock::matchers::body_json(
            json!({"scheduled_change":null}),
        ))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app()
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/subscription/cancel",
            Method::DELETE,
            actor,
            tenant,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let after_undo_failure: (
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    ) = sqlx::query_as(
        "SELECT cancel_scheduled_at,cancel_undo_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(after_undo_failure.0, confirmed.0);
    assert_eq!(after_undo_failure.1, None);
}

#[tokio::test]
#[serial(billing_platform)]
async fn stale_cancel_completion_cannot_overwrite_webhook_and_undo_after_request_marker_clears() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Stale Cancel Completion Handler Race").await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')",
    )
    .bind(tenant)
    .bind(actor)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 stale cancel race plan",
    )
    .await;
    let subscription_id = format!("sub_stale_cancel_race_{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(format!("pri_stale_cancel_race_{}", Uuid::new_v4().simple()))
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let baseline = (chrono::Utc::now() - chrono::Duration::minutes(1)).round_subsecs(6);
    sqlx::query(
        "INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id,next_billed_at) \
         VALUES ($1,$2,'active','paddle',$3,'active',$4,$5,now()+interval '20 days')",
    )
    .bind(tenant)
    .bind(plan_id)
    .bind(&subscription_id)
    .bind(baseline)
    .bind(format!("evt_stale_cancel_seed_{}", Uuid::new_v4().simple()))
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let effective_at = (chrono::Utc::now() + chrono::Duration::days(20)).round_subsecs(6);
    let effective_at_json = effective_at.to_rfc3339();
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let paddle_state = Arc::new(PaddleResponseGate {
        body: json!({
            "data": {
                "id": subscription_id,
                "status": "active",
                "scheduled_change": {"action": "cancel", "effective_at": effective_at_json}
            }
        }),
        subscription_id: subscription_id.clone(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("/subscriptions/{subscription_id}/cancel"),
            post(held_paddle_response),
        )
        .route(
            &format!("/subscriptions/{subscription_id}"),
            patch(paddle_undo_cancel),
        )
        .with_state(Arc::clone(&paddle_state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });

    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));
    let mut cancel = tokio::spawn(app().oneshot(tenant_request(
        "/api/v1/tenant/billing/subscription/cancel",
        Method::POST,
        actor,
        tenant,
        None,
    )));

    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("cancel provider response timed out").expect("cancel signal sender dropped");
        }
        completed = &mut cancel => {
            let response = completed.expect("cancel task panicked").expect("cancel request failed");
            panic!("cancel completed before Paddle response gate: {}", response.status());
        }
    }
    let request_token: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT cancel_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    let webhook = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_stale_cancel_fresh_{}", Uuid::new_v4().simple()),
        request_token + chrono::Duration::seconds(1),
        "active",
        true,
        Some(effective_at),
    )
    .await;
    assert_eq!(process_until_terminal(&pool, webhook).await, "applied");
    let after_webhook: CancellationState = sqlx::query_as(
        "SELECT cancel_scheduled_at,cancel_requested_at,cancel_requested_effective_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(after_webhook, (Some(effective_at), None, None));

    let undo = app()
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/subscription/cancel",
            Method::DELETE,
            actor,
            tenant,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(undo.status(), StatusCode::OK);
    let after_undo: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(after_undo, None);

    release_tx.send(()).unwrap();
    let cancel_response = cancel.await.unwrap().unwrap();
    assert_eq!(cancel_response.status(), StatusCode::ACCEPTED);
    let after_stale_completion: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(after_stale_completion, None);
    paddle_server.abort();
}

#[tokio::test]
#[serial(billing_platform)]
async fn cancellation_reloads_mode_when_paused_subscription_becomes_active_before_reservation() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Paused To Active Cancel Race").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let plan_id = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 paused active race plan",
    )
    .await;
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(plan_id)
        .bind(format!("pri_cancel_race_{}", Uuid::new_v4().simple()))
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let subscription_id = format!("sub_cancel_mode_race_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) VALUES ($1,$2,'canceled','paddle',$3,'paused')")
        .bind(tenant).bind(plan_id).bind(&subscription_id).execute(&db::testing::seed_pool()).await.unwrap();

    let effective_at = (chrono::Utc::now() + chrono::Duration::days(20))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    Mock::given(method("POST"))
        .and(path(format!("/subscriptions/{subscription_id}/cancel")))
        .and(wiremock::matchers::body_json(json!({
            "effective_from":"next_billing_period"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":{"id":subscription_id,"status":"active","scheduled_change":{"action":"cancel","effective_at":effective_at}}
        })))
        .expect(1)
        .mount(&paddle)
        .await;

    let mut holder = db::testing::seed_pool().begin().await.unwrap();
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM tenant_subscriptions WHERE tenant_id=$1 FOR UPDATE")
        .bind(tenant)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let config = config_for_paddle(&paddle);
    let app = router::app_with_test_routes(app_state_with_config(pool.clone(), config));
    let mut request = tokio::spawn(app.oneshot(tenant_request(
        "/api/v1/tenant/billing/subscription/cancel",
        Method::POST,
        actor,
        tenant,
        None,
    )));
    let observer = db::testing::seed_pool();
    tokio::select! {
        _ = wait_until_blocked_by(&observer, holder_pid) => {},
        _ = &mut request => panic!("cancel request completed without waiting for the subscription lock"),
    }
    sqlx::query("UPDATE tenant_subscriptions SET status='active',paddle_status='active',next_billed_at=clock_timestamp()+interval '20 days' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&mut *holder)
        .await
        .unwrap();
    holder.commit().await.unwrap();
    let response = request.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let scheduled: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        scheduled
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        effective_at
    );
}

#[tokio::test]
#[serial(billing_platform)]
async fn newer_subscription_webhooks_reconcile_confirmed_cancellation_schedule() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "C1 Cancellation Webhook Reconciliation").await;
    let plan_id = free_plan_id(&pool).await;
    let subscription_id = format!("sub_cancel_webhook_{}", Uuid::new_v4().simple());
    let base = (chrono::Utc::now() - chrono::Duration::minutes(1)).round_subsecs(6);
    let initial_cancel = base + chrono::Duration::days(5);
    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id,cancel_scheduled_at,cancel_requested_at,cancel_requested_effective_at) \
         VALUES ($1,$2,'active','paddle',$3,'active',$4,'evt_cancel_seed',$5,$6,$7)",
    )
    .bind(tenant)
    .bind(plan_id)
    .bind(&subscription_id)
    .bind(base - chrono::Duration::seconds(30))
    .bind(initial_cancel)
    .bind(base)
    .bind(base + chrono::Duration::days(5))
    .execute(work.conn())
    .await
    .unwrap();
    work.commit().await.unwrap();

    let stale_request_event = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_cancel_before_request_{}", Uuid::new_v4().simple()),
        base - chrono::Duration::seconds(1),
        "active",
        true,
        None,
    )
    .await;
    assert_eq!(
        process_until_terminal(&pool, stale_request_event).await,
        "applied"
    );
    let retained_request: CancellationState = sqlx::query_as(
        "SELECT cancel_scheduled_at,cancel_requested_at,cancel_requested_effective_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(
        retained_request,
        (
            Some(initial_cancel),
            Some(base),
            Some(base + chrono::Duration::days(5))
        )
    );

    let absent = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_cancel_absent_{}", Uuid::new_v4().simple()),
        base + chrono::Duration::seconds(1),
        "active",
        false,
        None,
    )
    .await;
    assert_eq!(process_until_terminal(&pool, absent).await, "applied");
    let retained: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(retained, Some(initial_cancel));

    let confirmed_cancel = base + chrono::Duration::days(8);
    let scheduled = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_cancel_scheduled_{}", Uuid::new_v4().simple()),
        base + chrono::Duration::seconds(2),
        "active",
        true,
        Some(confirmed_cancel),
    )
    .await;
    assert_eq!(process_until_terminal(&pool, scheduled).await, "applied");
    let applied_schedule: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(applied_schedule, Some(confirmed_cancel));

    let undo = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_cancel_null_{}", Uuid::new_v4().simple()),
        base + chrono::Duration::seconds(3),
        "active",
        true,
        None,
    )
    .await;
    assert_eq!(process_until_terminal(&pool, undo).await, "applied");
    let cleared: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(cleared, None);

    let old = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_cancel_old_{}", Uuid::new_v4().simple()),
        base + chrono::Duration::seconds(2),
        "active",
        true,
        Some(initial_cancel),
    )
    .await;
    assert_eq!(process_until_terminal(&pool, old).await, "ignored");
    let after_old: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT cancel_scheduled_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(after_old, None);

    let canceled = insert_cancellation_event(
        &pool,
        &subscription_id,
        format!("evt_cancel_status_{}", Uuid::new_v4().simple()),
        base + chrono::Duration::seconds(4),
        "canceled",
        false,
        None,
    )
    .await;
    assert_eq!(process_until_terminal(&pool, canceled).await, "applied");
    let final_state: CancellationState = sqlx::query_as(
        "SELECT cancel_scheduled_at,cancel_requested_at,cancel_requested_effective_at FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(final_state, (None, None, None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn failed_pending_change_undo_clears_only_its_marker_and_retry_succeeds() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let paddle = MockServer::start().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Unconfirmed Downgrade Undo").await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')",
    )
    .bind(tenant)
    .bind(actor)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let current_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 Current plan to restore",
    )
    .await;
    let pending_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 Pending unconfirmed plan",
    )
    .await;
    let current_price = format!("pri_current_{}", Uuid::new_v4().simple());
    let pending_price = format!("pri_pending_{}", Uuid::new_v4().simple());
    for (plan, price) in [
        (current_plan, &current_price),
        (pending_plan, &pending_price),
    ] {
        sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
            .bind(plan)
            .bind(price)
            .execute(&db::testing::seed_pool())
            .await
            .unwrap();
    }
    let subscription_id = format!("sub_pending_undo_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,pending_plan_id,pending_plan_requested_at,pending_plan_effective_at,pending_plan_confirmed_at) \
         VALUES ($1,$2,'active','paddle',$3,'active',$4,now()-interval '1 minute',now()+interval '10 days',now()-interval '30 seconds')",
    )
    .bind(tenant)
    .bind(current_plan)
    .bind(&subscription_id)
    .bind(pending_plan)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle.uri();
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    Mock::given(method("PATCH"))
        .and(path(format!("/subscriptions/{subscription_id}")))
        .and(wiremock::matchers::body_json(json!({
            "items":[{"price_id":current_price.clone(),"quantity":1}],
            "proration_billing_mode":"do_not_bill"
        })))
        .respond_with(ResponseTemplate::new(400))
        .expect(1)
        .mount(&paddle)
        .await;

    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));
    let request = || {
        tenant_request(
            "/api/v1/tenant/billing/subscription/pending-change",
            Method::DELETE,
            actor,
            tenant,
            None,
        )
    };
    let original_intent: (Option<Uuid>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT pending_plan_id,pending_plan_requested_at,pending_plan_confirmed_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let after_rejection: PendingUndoState = sqlx::query_as(
        "SELECT pending_plan_id,pending_plan_requested_at,pending_plan_confirmed_at,pending_plan_undo_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(after_rejection.0, original_intent.0);
    assert_eq!(after_rejection.1, original_intent.1);
    assert_eq!(after_rejection.2, original_intent.2);
    assert!(after_rejection.3.is_none());

    paddle.reset().await;
    Mock::given(method("PATCH"))
        .and(path(format!("/subscriptions/{subscription_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":{"id":subscription_id,"status":"active","items":[{"price":{"id":"pri_not_restored"}}]}
        })))
        .expect(1).mount(&paddle).await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let after_missing_price: PendingUndoState = sqlx::query_as(
        "SELECT pending_plan_id,pending_plan_requested_at,pending_plan_confirmed_at,pending_plan_undo_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(after_missing_price.0, original_intent.0);
    assert_eq!(after_missing_price.1, original_intent.1);
    assert_eq!(after_missing_price.2, original_intent.2);
    assert!(after_missing_price.3.is_some());

    paddle.reset().await;
    Mock::given(method("PATCH"))
        .and(path(format!("/subscriptions/{subscription_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":{"id":subscription_id,"status":"active","items":[{"price":{"id":current_price}}]}
        })))
        .expect(1)
        .mount(&paddle)
        .await;
    let response = app().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cleared: PendingUndoState = sqlx::query_as(
        "SELECT pending_plan_id,pending_plan_requested_at,pending_plan_confirmed_at,pending_plan_undo_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(cleared, (None, None, None, None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn a_second_pending_change_undo_is_rejected_while_the_first_is_in_flight() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, None).await;
    let tenant = seed_tenant(&pool, "C1 Duplicate Pending Plan Undo").await;
    sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(actor).execute(&db::testing::seed_pool()).await.unwrap();
    let current_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 pending undo current plan",
    )
    .await;
    let pending_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 pending undo downgrade",
    )
    .await;
    let current_price = format!("pri_undo_current_{}", Uuid::new_v4().simple());
    let pending_price = format!("pri_undo_pending_{}", Uuid::new_v4().simple());
    for (plan_id, price_id, cents) in [
        (current_plan, &current_price, 5000),
        (pending_plan, &pending_price, 1000),
    ] {
        sqlx::query(
            "UPDATE billing_plans SET provider_price_id=$2,monthly_price_cents=$3 WHERE id=$1",
        )
        .bind(plan_id)
        .bind(price_id)
        .bind(cents)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }
    let subscription_id = format!("sub_undo_double_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,pending_plan_id,pending_plan_requested_at,pending_plan_effective_at,pending_plan_confirmed_at) VALUES ($1,$2,'active','paddle',$3,'active',$4,now()-interval '1 hour',now()+interval '1 day',now()-interval '1 minute')")
        .bind(tenant).bind(current_plan).bind(&subscription_id).bind(pending_plan).execute(&db::testing::seed_pool()).await.unwrap();
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let gate = Arc::new(PaddleResponseGate {
        body: json!({
            "data":{"id":subscription_id,"status":"active","items":[{"price":{"id":current_price}}]}
        }),
        subscription_id: subscription_id.clone(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("/subscriptions/{subscription_id}"),
            patch(held_paddle_response),
        )
        .with_state(Arc::clone(&gate));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        axum::serve(listener, paddle_app).await.unwrap();
    });
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = paddle_url;
    config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));
    let request = || {
        tenant_request(
            "/api/v1/tenant/billing/subscription/pending-change",
            Method::DELETE,
            actor,
            tenant,
            None,
        )
    };
    let mut first = tokio::spawn(app().oneshot(request()));
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("first undo provider response timed out").expect("undo signal sender dropped");
        }
        completed = &mut first => {
            let response = completed.expect("undo task panicked").expect("undo request failed");
            panic!("first undo completed before response gate: {}", response.status());
        }
    }
    let second = app().oneshot(request()).await.unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let message = String::from_utf8(
        second
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(message.contains("An undo is already in progress"));
    sqlx::query("UPDATE tenant_subscriptions SET pending_plan_effective_at=now()-interval '1 second' WHERE tenant_id=$1")
        .bind(tenant).execute(&db::testing::seed_pool()).await.unwrap();
    billing::infrastructure::events::sweep_pending_plan_changes(&pool)
        .await
        .unwrap();
    let pending: (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(pending, (current_plan, Some(pending_plan)));
    release_tx.send(()).unwrap();
    let first_response = tokio::time::timeout(Duration::from_secs(10), first)
        .await
        .expect("first undo must complete after the Paddle response is released")
        .unwrap()
        .unwrap();
    assert_eq!(first_response.status(), StatusCode::OK);
    paddle_server.abort();
    let remaining: Option<Uuid> =
        sqlx::query_scalar("SELECT pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(remaining, None);
}

struct ScheduledDowngrade {
    actor: Uuid,
    tenant: Uuid,
    current: Uuid,
    target: Uuid,
    subscription: String,
    current_price: String,
    target_price: String,
}

impl ScheduledDowngrade {
    async fn seed(pool: &sqlx::PgPool) -> Self {
        let actor = seed_user(pool, None).await;
        let tenant = seed_tenant(pool, "Round 4 scheduled downgrade").await;
        let seed = db::testing::seed_pool();
        sqlx::query("INSERT INTO tenant_memberships(tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
            .bind(tenant).bind(actor).execute(&seed).await.unwrap();
        let finance = seed_user(pool, Some("finance")).await;
        let current = create_paid_plan(pool, finance, "Round 4 current", 5000).await;
        let target = create_paid_plan(pool, finance, "Round 4 downgrade", 1000).await;
        let current_price = format!("pri_current_{}", Uuid::new_v4().simple());
        let target_price = format!("pri_target_{}", Uuid::new_v4().simple());
        for (plan, price) in [(current, &current_price), (target, &target_price)] {
            sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
                .bind(plan)
                .bind(price)
                .execute(&seed)
                .await
                .unwrap();
        }
        let subscription = format!("sub_round4_{}", Uuid::new_v4().simple());
        sqlx::query("INSERT INTO tenant_subscriptions(tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,next_billed_at,pending_plan_id,pending_plan_requested_at,pending_plan_effective_at,pending_plan_confirmed_at,provider_occurred_at,provider_event_id) VALUES ($1,$2,'active','paddle',$3,'active',now()+interval '1 day',$4,now()-interval '1 hour',now()+interval '1 day',now()-interval '1 minute',now()-interval '1 hour','evt_round4_initial')")
            .bind(tenant).bind(current).bind(&subscription).bind(target).execute(&seed).await.unwrap();
        Self {
            actor,
            tenant,
            current,
            target,
            subscription,
            current_price,
            target_price,
        }
    }

    fn config(paddle_url: String) -> config::AppConfig {
        let mut config = test_config();
        config.outbound_http.paddle.api_key = Some("test-api-key".into());
        config.outbound_http.paddle.api_base_url = paddle_url;
        config.outbound_http.paddle.checkout_base_url = Some("https://billing.example.test".into());
        config
    }

    fn app(&self, pool: &sqlx::PgPool, paddle_url: String) -> Router {
        router::app_with_test_routes(app_state_with_config(
            pool.clone(),
            Self::config(paddle_url),
        ))
    }

    fn undo(&self) -> Request<Body> {
        tenant_request(
            "/api/v1/tenant/billing/subscription/pending-change",
            Method::DELETE,
            self.actor,
            self.tenant,
            None,
        )
    }

    fn paddle_path(&self) -> String {
        format!("/subscriptions/{}", self.subscription)
    }

    fn snapshot(&self, price: &str) -> Value {
        json!({"data":{"id":self.subscription,"status":"active","items":[{"price":{"id":price}}]}})
    }

    async fn make_due(&self) {
        sqlx::query("UPDATE tenant_subscriptions SET pending_plan_effective_at=now()-interval '1 second' WHERE tenant_id=$1")
            .bind(self.tenant).execute(&db::testing::seed_pool()).await.unwrap();
    }

    async fn plans(&self) -> (Uuid, Option<Uuid>) {
        sqlx::query_as(
            "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(self.tenant)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap()
    }

    async fn send_price_event(
        &self,
        pool: &sqlx::PgPool,
        at: chrono::DateTime<chrono::Utc>,
        price: &str,
    ) {
        let row: Uuid = sqlx::query_scalar("INSERT INTO billing_provider_events(paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) VALUES ($1,'subscription.updated',$2,$3,ARRAY[$4::text],'active') RETURNING id")
            .bind(format!("evt_round4_{}", Uuid::new_v4().simple())).bind(at).bind(&self.subscription).bind(price).fetch_one(pool).await.unwrap();
        assert_eq!(process_until_terminal(pool, row).await, "applied");
    }
}

#[tokio::test]
#[serial(billing_platform)]
async fn sweep_first_applies_downgrade_and_undo_conflicts_without_paddle() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let change = ScheduledDowngrade::seed(&pool).await;
    let paddle = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(change.paddle_path()))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&paddle)
        .await;
    change.make_due().await;
    billing::infrastructure::events::sweep_pending_plan_changes(&pool)
        .await
        .unwrap();
    let response = change
        .app(&pool, paddle.uri())
        .oneshot(change.undo())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(change.plans().await, (change.target, None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn undo_conflicts_when_provider_success_loses_its_reservation() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let change = ScheduledDowngrade::seed(&pool).await;
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let gate = Arc::new(PaddleResponseGate {
        body: change.snapshot(&change.current_price),
        subscription_id: change.subscription.clone(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(&change.paddle_path(), patch(held_paddle_response))
        .with_state(gate);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server =
        tokio::spawn(async move { axum::serve(listener, paddle_app).await.unwrap() });
    let mut undo = tokio::spawn(change.app(&pool, paddle_url).oneshot(change.undo()));
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("undo PATCH must reach Paddle").expect("undo signal must be sent");
        }
        completed = &mut undo => panic!("undo finished before its Paddle PATCH was held: {}", completed.unwrap().unwrap().status()),
    }
    let canceled = insert_cancellation_event(
        &pool,
        &change.subscription,
        format!("evt_round4_canceled_{}", Uuid::new_v4().simple()),
        chrono::Utc::now(),
        "canceled",
        true,
        None,
    )
    .await;
    assert_eq!(process_until_terminal(&pool, canceled).await, "applied");
    release_tx
        .send(())
        .expect("held undo must still await the Paddle response");
    let response = tokio::time::timeout(Duration::from_secs(10), undo)
        .await
        .expect("undo must complete after release")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let success_count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE tenant_id=$1 AND action='billing_plan.change_undone'")
        .bind(change.tenant).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(success_count, 0);
    paddle_server.abort();
}

#[tokio::test]
#[serial(billing_platform)]
async fn old_target_price_snapshot_cannot_reapply_undone_downgrade() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let change = ScheduledDowngrade::seed(&pool).await;
    let paddle = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(change.paddle_path()))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(change.snapshot(&change.current_price)),
        )
        .expect(1)
        .mount(&paddle)
        .await;
    let delayed_at = chrono::Utc::now();
    let response = change
        .app(&pool, paddle.uri())
        .oneshot(change.undo())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    change
        .send_price_event(&pool, delayed_at, &change.target_price)
        .await;
    assert_eq!(change.plans().await, (change.current, None));
    change
        .send_price_event(&pool, chrono::Utc::now(), &change.target_price)
        .await;
    assert_eq!(change.plans().await, (change.target, None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn transport_failed_undo_blocks_sweep_until_price_webhook_resolves_it() {
    use tokio::io::AsyncReadExt;
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server = tokio::spawn(async move {
        for _ in 0..2 {
            // Receive the PATCH and close the connection without sending an HTTP status.
            tokio::time::timeout(Duration::from_secs(15), async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    let read = stream.read(&mut buffer).await.unwrap();
                    assert!(read > 0, "Paddle stand-in received an incomplete PATCH");
                    request.extend_from_slice(&buffer[..read]);
                }
                assert!(request.starts_with(b"PATCH /subscriptions/"));
            })
            .await
            .expect("undo PATCH must reach the Paddle stand-in before the deadline");
        }
    });
    for undo_applied in [true, false] {
        let change = ScheduledDowngrade::seed(&pool).await;
        let old_target_at = chrono::Utc::now();
        let response = change
            .app(&pool, paddle_url.clone())
            .oneshot(change.undo())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        change.make_due().await;
        change
            .send_price_event(&pool, old_target_at, &change.target_price)
            .await;
        billing::infrastructure::events::sweep_pending_plan_changes(&pool)
            .await
            .unwrap();
        assert_eq!(change.plans().await, (change.current, Some(change.target)));

        let paddle_price = if undo_applied {
            &change.current_price
        } else {
            &change.target_price
        };
        change
            .send_price_event(&pool, chrono::Utc::now(), paddle_price)
            .await;
        billing::infrastructure::events::sweep_pending_plan_changes(&pool)
            .await
            .unwrap();
        let expected_plan = if undo_applied {
            change.current
        } else {
            change.target
        };
        assert_eq!(change.plans().await, (expected_plan, None));
    }
    paddle_server.await.unwrap();
}

#[tokio::test]
#[serial(billing_platform)]
async fn worker_rechecks_abandoned_undo_with_paddle_and_releases_sweep() {
    use billing::infrastructure::events::{
        reconcile_pending_plan_undo, sweep_pending_plan_changes,
    };
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    for undo_applied in [true, false] {
        let change = ScheduledDowngrade::seed(&pool).await;
        let paddle = MockServer::start().await;
        let provider = router::configured_paddle_provider(&app_state_with_config(
            pool.clone(),
            ScheduledDowngrade::config(paddle.uri()),
        ))
        .unwrap();
        let seed = db::testing::seed_pool();
        // The API died after reserving but before it could record the result.
        sqlx::query("UPDATE tenant_subscriptions SET pending_plan_undo_requested_at=now()-interval '30 seconds',pending_plan_undo_recheck_at=now()+interval '90 seconds' WHERE tenant_id=$1")
            .bind(change.tenant).execute(&seed).await.unwrap();
        assert!(
            !reconcile_pending_plan_undo(&pool, provider.as_ref(), Some(change.tenant))
                .await
                .unwrap()
        );
        change.make_due().await;
        sweep_pending_plan_changes(&pool).await.unwrap();
        assert_eq!(change.plans().await, (change.current, Some(change.target)));

        sqlx::query("UPDATE tenant_subscriptions SET pending_plan_undo_requested_at=now()-interval '3 minutes',pending_plan_undo_recheck_at=now()-interval '1 minute' WHERE tenant_id=$1")
            .bind(change.tenant).execute(&seed).await.unwrap();
        Mock::given(method("GET"))
            .and(path(change.paddle_path()))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&paddle)
            .await;
        assert!(
            reconcile_pending_plan_undo(&pool, provider.as_ref(), Some(change.tenant))
                .await
                .unwrap()
        );
        assert!(
            !reconcile_pending_plan_undo(&pool, provider.as_ref(), Some(change.tenant))
                .await
                .unwrap()
        );
        sweep_pending_plan_changes(&pool).await.unwrap();
        assert_eq!(change.plans().await, (change.current, Some(change.target)));

        sqlx::query("UPDATE tenant_subscriptions SET pending_plan_undo_recheck_at=now()-interval '1 second' WHERE tenant_id=$1")
            .bind(change.tenant).execute(&seed).await.unwrap();
        paddle.reset().await;
        let price = if undo_applied {
            &change.current_price
        } else {
            &change.target_price
        };
        Mock::given(method("GET"))
            .and(path(change.paddle_path()))
            .respond_with(ResponseTemplate::new(200).set_body_json(change.snapshot(price)))
            .expect(1)
            .mount(&paddle)
            .await;
        assert!(
            reconcile_pending_plan_undo(&pool, provider.as_ref(), Some(change.tenant))
                .await
                .unwrap()
        );
        assert!(
            !reconcile_pending_plan_undo(&pool, provider.as_ref(), Some(change.tenant))
                .await
                .unwrap()
        );
        sweep_pending_plan_changes(&pool).await.unwrap();
        assert_eq!(
            change.plans().await,
            (
                if undo_applied {
                    change.current
                } else {
                    change.target
                },
                None
            )
        );
        if undo_applied {
            change
                .send_price_event(
                    &pool,
                    chrono::Utc::now() - chrono::Duration::seconds(30),
                    &change.target_price,
                )
                .await;
            assert_eq!(change.plans().await, (change.current, None));
        }
    }
}

#[tokio::test]
#[serial(billing_platform)]
async fn downgrade_undo_inside_renewal_window_returns_conflict_without_paddle() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let change = ScheduledDowngrade::seed(&pool).await;
    let paddle = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(change.paddle_path()))
        .respond_with(ResponseTemplate::new(400))
        .expect(0)
        .mount(&paddle)
        .await;
    sqlx::query("UPDATE tenant_subscriptions SET next_billed_at=now()+interval '10 minutes',pending_plan_effective_at=now()+interval '10 minutes' WHERE tenant_id=$1")
        .bind(change.tenant).execute(&db::testing::seed_pool()).await.unwrap();
    let response = change
        .app(&pool, paddle.uri())
        .oneshot(change.undo())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_json(response).await;
    assert!(body.to_string().contains("within 30 minutes of renewal"));
    assert!(body.to_string().contains("update_payment_method"));
    assert_eq!(change.plans().await, (change.current, Some(change.target)));
}

#[tokio::test]
#[serial(billing_platform)]
async fn confirmed_due_downgrade_blocks_replacement_until_sweep() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let change = ScheduledDowngrade::seed(&pool).await;
    change.make_due().await;
    let paddle = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(format!("{}/preview", change.paddle_path())))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{}})))
        .expect(0)
        .mount(&paddle)
        .await;
    let response = change
        .app(&pool, paddle.uri())
        .oneshot(tenant_request(
            "/api/v1/tenant/billing/subscription/change",
            Method::POST,
            change.actor,
            change.tenant,
            Some(json!({"plan_id":change.target})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(change.plans().await, (change.current, Some(change.target)));
    billing::infrastructure::events::sweep_pending_plan_changes(&pool)
        .await
        .unwrap();
    assert_eq!(change.plans().await, (change.target, None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn downgrade_confirmed_during_preview_cannot_be_overwritten() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let change = ScheduledDowngrade::seed(&pool).await;
    change.make_due().await;
    let seed = db::testing::seed_pool();
    sqlx::query(
        "UPDATE tenant_subscriptions SET pending_plan_confirmed_at=NULL WHERE tenant_id=$1",
    )
    .bind(change.tenant)
    .execute(&seed)
    .await
    .unwrap();
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let gate = Arc::new(PaddleResponseGate {
        body: json!({"data":{"immediate_transaction":null}}),
        subscription_id: change.subscription.clone(),
        received: Mutex::new(Some(received_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let paddle_app = Router::new()
        .route(
            &format!("{}/preview", change.paddle_path()),
            patch(held_paddle_response),
        )
        .route(
            &change.paddle_path(),
            patch(|| async { StatusCode::BAD_REQUEST }),
        )
        .with_state(gate);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paddle_url = format!("http://{}", listener.local_addr().unwrap());
    let paddle_server =
        tokio::spawn(async move { axum::serve(listener, paddle_app).await.unwrap() });
    let mut change_request = tokio::spawn(change.app(&pool, paddle_url).oneshot(tenant_request(
        "/api/v1/tenant/billing/subscription/change",
        Method::POST,
        change.actor,
        change.tenant,
        Some(json!({"plan_id":change.target})),
    )));
    tokio::select! {
        signal = tokio::time::timeout(Duration::from_secs(10), received_rx) => {
            signal.expect("plan change must reach Paddle preview").expect("preview signal must be sent");
        }
        completed = &mut change_request => panic!("plan change completed before its preview was held: {}", completed.unwrap().unwrap().status()),
    }
    tokio::time::timeout(Duration::from_secs(5), sqlx::query(
        "UPDATE tenant_subscriptions SET pending_plan_confirmed_at=clock_timestamp() WHERE tenant_id=$1",
    ).bind(change.tenant).execute(&seed)).await.expect("test confirmation must complete").unwrap();
    release_tx
        .send(())
        .expect("held preview must still be waiting");
    let response = tokio::time::timeout(Duration::from_secs(10), change_request)
        .await
        .expect("plan change must complete after preview")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(change.plans().await, (change.current, Some(change.target)));
    paddle_server.abort();
}

#[tokio::test]
#[serial(billing_platform)]
async fn pending_plan_sweep_applies_confirmed_changes_and_drops_only_old_unconfirmed_ones() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let original_plan = free_plan_id(&pool).await;
    let target_plan = create_plan_via_api(
        &pool,
        seed_user(&pool, Some("finance")).await,
        "C1 Confirmed downgrade target",
    )
    .await;
    let confirmed_tenant = seed_tenant(&pool, "C1 Confirmed downgrade").await;
    let old_unconfirmed_tenant = seed_tenant(&pool, "C1 Old unconfirmed downgrade").await;
    let recent_unconfirmed_tenant = seed_tenant(&pool, "C1 Recent unconfirmed downgrade").await;
    for (tenant, confirmed_at, effective_ago, requested_ago) in [
        (
            confirmed_tenant,
            Some(chrono::Utc::now() - chrono::Duration::minutes(2)),
            "1 minute",
            "1 day",
        ),
        (old_unconfirmed_tenant, None, "25 hours", "26 hours"),
        (recent_unconfirmed_tenant, None, "1 hour", "2 hours"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO tenant_subscriptions \
             (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status, \
              pending_plan_id,pending_plan_requested_at, \
              pending_plan_effective_at,pending_plan_confirmed_at) \
             VALUES ($1,$2,'active','paddle',$3,'active',$4,now()-interval '{requested_ago}',now()-interval '{effective_ago}',$5)"
        )))
        .bind(tenant)
        .bind(original_plan)
        .bind(format!("sub_pending_{}", tenant.simple()))
        .bind(target_plan)
        .bind(confirmed_at)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }

    let mut explain_tx = db::testing::seed_pool().begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan=off")
        .execute(&mut *explain_tx)
        .await
        .unwrap();
    let sweep_plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN SELECT tenant_id,id,plan_id,pending_plan_id,pending_plan_confirmed_at,pending_plan_effective_at \
         FROM tenant_subscriptions WHERE pending_plan_id IS NOT NULL \
          AND ((pending_plan_confirmed_at IS NOT NULL AND pending_plan_effective_at <= $1) \
            OR (pending_plan_confirmed_at IS NULL AND pending_plan_effective_at <= $1-interval '24 hours')) \
         ORDER BY pending_plan_effective_at,tenant_id LIMIT 100",
    )
    .bind(chrono::Utc::now())
    .fetch_all(&mut *explain_tx)
    .await
    .unwrap();
    explain_tx.rollback().await.unwrap();
    assert!(
        sweep_plan
            .join("\n")
            .contains("tenant_subscriptions_pending_plan_due_idx"),
        "the due-sweep predicate should remain indexable: {sweep_plan:?}"
    );

    billing::infrastructure::events::sweep_pending_plan_changes(&pool)
        .await
        .unwrap();
    let confirmed_plan: Uuid =
        sqlx::query_scalar("SELECT plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(confirmed_tenant)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    let old_unconfirmed: (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(old_unconfirmed_tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let recent_unconfirmed: (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(recent_unconfirmed_tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(confirmed_plan, target_plan);
    assert_eq!(old_unconfirmed, (original_plan, None));
    assert_eq!(recent_unconfirmed, (original_plan, Some(target_plan)));
    let unconfirmed_audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs \
         WHERE action='billing_plan.pending_change_unconfirmed' \
           AND resource_type='billing_subscription' AND tenant_id=$1",
    )
    .bind(old_unconfirmed_tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(unconfirmed_audits, 1);
}

async fn free_plan_id(pool: &sqlx::PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default = true")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn create_plan_via_api(pool: &sqlx::PgPool, user_id: Uuid, name: &str) -> Uuid {
    let unique_name = format!("{} {}", name, Uuid::new_v4().simple());
    let body = json!({
        "name": unique_name,
        "monthly_price_cents": 0,
        "token_allowance": null,
        "conversation_allowance": null,
    });
    let response = send(
        pool.clone(),
        platform_request(
            "/api/v1/platform/billing/plans",
            Method::POST,
            user_id,
            Some(body),
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "create_plan_via_api({name}) failed"
    );
    body_json(response).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

const LIST_PLANS: &str = "/api/v1/platform/billing/plans";
const CREATE_PLAN: &str = "/api/v1/platform/billing/plans";
fn update_plan_uri(plan_id: Uuid) -> String {
    format!("/api/v1/platform/billing/plans/{plan_id}")
}
const LIST_SUBS: &str = "/api/v1/platform/billing/subscriptions";
fn put_sub_uri(tenant_id: Uuid) -> String {
    format!("/api/v1/platform/billing/tenants/{tenant_id}/subscription")
}

// ── RBAC: Super Admin and Finance → 200 on all five endpoints ─────────

#[tokio::test]
#[serial(billing_platform)]
async fn super_admin_can_list_plans() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let response = send(pool, platform_request(LIST_PLANS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn finance_can_list_plans() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("finance")).await;
    let response = send(pool, platform_request(LIST_PLANS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn super_admin_can_create_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let body = json!({"name": format!("SA Plan {}", Uuid::new_v4()), "monthly_price_cents": 1000});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
#[serial(billing_platform)]
async fn finance_can_create_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("finance")).await;
    let body =
        json!({"name": format!("Finance Plan {}", Uuid::new_v4()), "monthly_price_cents": 500});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
#[serial(billing_platform)]
async fn super_admin_can_update_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let plan_id = create_plan_via_api(&pool, user, "Updatable SA Plan").await;
    let body = json!({"status": "retired"});
    let response = send(
        pool,
        platform_request(&update_plan_uri(plan_id), Method::PATCH, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn finance_can_update_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("finance")).await;
    let plan_id = create_plan_via_api(&pool, user, "Updatable Finance Plan").await;
    let body = json!({"status": "retired"});
    let response = send(
        pool,
        platform_request(&update_plan_uri(plan_id), Method::PATCH, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn super_admin_can_list_subscriptions() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn finance_can_list_subscriptions() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("finance")).await;
    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn super_admin_can_put_subscription() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let tenant = seed_tenant(&pool, "SA Sub Tenant").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn finance_can_put_subscription() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("finance")).await;
    let tenant = seed_tenant(&pool, "Finance Sub Tenant").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

// ── RBAC: Developer, Sales, Support → 403 on all five endpoints ──────

#[tokio::test]
#[serial(billing_platform)]
async fn developer_gets_403_on_list_plans() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("developer")).await;
    let response = send(pool, platform_request(LIST_PLANS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn sales_gets_403_on_list_plans() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("sales")).await;
    let response = send(pool, platform_request(LIST_PLANS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn support_gets_403_on_list_plans() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("support")).await;
    let response = send(pool, platform_request(LIST_PLANS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn developer_gets_403_on_create_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("developer")).await;
    let body = json!({"name": "Dev Plan", "monthly_price_cents": 0});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn sales_gets_403_on_create_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("sales")).await;
    let body = json!({"name": "Sales Plan", "monthly_price_cents": 0});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn support_gets_403_on_create_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("support")).await;
    let body = json!({"name": "Support Plan", "monthly_price_cents": 0});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn developer_gets_403_on_update_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("developer")).await;
    let free_id = free_plan_id(&pool).await;
    let body = json!({"status": "retired"});
    let response = send(
        pool,
        platform_request(&update_plan_uri(free_id), Method::PATCH, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn sales_gets_403_on_update_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("sales")).await;
    let free_id = free_plan_id(&pool).await;
    let body = json!({"status": "retired"});
    let response = send(
        pool,
        platform_request(&update_plan_uri(free_id), Method::PATCH, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn support_gets_403_on_update_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("support")).await;
    let free_id = free_plan_id(&pool).await;
    let body = json!({"status": "retired"});
    let response = send(
        pool,
        platform_request(&update_plan_uri(free_id), Method::PATCH, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn developer_gets_403_on_list_subscriptions() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("developer")).await;
    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn sales_gets_403_on_list_subscriptions() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("sales")).await;
    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn support_gets_403_on_list_subscriptions() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("support")).await;
    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn developer_gets_403_on_put_subscription() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("developer")).await;
    let tenant = seed_tenant(&pool, "Dev Sub").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn sales_gets_403_on_put_subscription() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("sales")).await;
    let tenant = seed_tenant(&pool, "Sales Sub").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial(billing_platform)]
async fn support_gets_403_on_put_subscription() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("support")).await;
    let tenant = seed_tenant(&pool, "Support Sub").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

// ── Validation / conflict tests ──────────────────────────────────────

#[tokio::test]
#[serial(billing_platform)]
async fn duplicate_plan_name_returns_409() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let unique_name = format!("UniqueConflict {}", Uuid::new_v4().simple());
    let body = json!({"name": unique_name, "monthly_price_cents": 0});
    let r1 = send(
        pool.clone(),
        platform_request(CREATE_PLAN, Method::POST, user, Some(body.clone())),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::CREATED);
    let r2 = send(
        pool.clone(),
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::CONFLICT);
    let err = body_json(r2).await;
    assert_eq!(err["error"]["code"], "conflict");
}

#[tokio::test]
#[serial(billing_platform)]
async fn empty_name_returns_422() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let body = json!({"name": "", "monthly_price_cents": 0});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
#[serial(billing_platform)]
async fn negative_price_returns_422() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let body = json!({"name": "NegPrice", "monthly_price_cents": -1});
    let response = send(
        pool,
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
#[serial(billing_platform)]
async fn retiring_default_plan_returns_409() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let default_id = free_plan_id(&pool).await;
    let body = json!({"status": "retired"});
    let response = send(
        pool,
        platform_request(
            &update_plan_uri(default_id),
            Method::PATCH,
            user,
            Some(body),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let err = body_json(response).await;
    assert_eq!(err["error"]["code"], "conflict");
}

#[tokio::test]
#[serial(billing_platform)]
async fn assigning_unknown_plan_returns_404() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let tenant = seed_tenant(&pool, "Unknown Plan Tenant").await;
    let unknown_id = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
    let body = json!({"plan_id": unknown_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[serial(billing_platform)]
async fn assigning_retired_plan_to_new_tenant_returns_409() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    // Create a plan, retire it
    let plan_id = create_plan_via_api(&pool, user, "RetiredPlanTest").await;
    let retire_body = json!({"status": "retired"});
    let resp = send(
        pool.clone(),
        platform_request(
            &update_plan_uri(plan_id),
            Method::PATCH,
            user,
            Some(retire_body),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // Try assigning it to a new tenant
    let tenant = seed_tenant(&pool, "New Tenant Retired").await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[serial(billing_platform)]
async fn changing_only_status_on_retired_plan_returns_200() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    // Create a plan, assign it, retire it, then change status
    let plan_id = create_plan_via_api(&pool, user, "RetiredThenChangeStatus").await;
    let tenant = seed_tenant(&pool, "Retired Status Change").await;
    // Assign the new plan first
    let body = json!({"plan_id": plan_id, "status": "active"});
    let r = send(
        pool.clone(),
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    // Retire the plan
    let retire_body = json!({"status": "retired"});
    let r = send(
        pool.clone(),
        platform_request(
            &update_plan_uri(plan_id),
            Method::PATCH,
            user,
            Some(retire_body),
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    // Change only status while on retired plan → should work
    let body = json!({"plan_id": plan_id, "status": "past_due"});
    let response = send(
        pool,
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(billing_platform)]
async fn same_put_body_twice_is_idempotent() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let tenant = seed_tenant(&pool, "Idempotent Tenant").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let r1 = send(
        pool.clone(),
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body.clone())),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let r2 = send(
        pool.clone(),
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::OK);
}

// ── Default plan / unassigned tenant ─────────────────────────────────

#[tokio::test]
#[serial(billing_platform)]
async fn list_subscriptions_shows_default_plan_for_unassigned_tenant() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let tenant = seed_tenant(&pool, "Unassigned Default Tenant").await;
    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let subs = body["subscriptions"].as_array().unwrap();
    let entry = subs
        .iter()
        .find(|s| s["tenant_id"] == json!(tenant.to_string()))
        .unwrap();
    assert_eq!(entry["explicit"], false);
    assert_eq!(entry["plan_name"], "Free");
    assert_eq!(entry["status"], "active");
}

// ── Audit assertions ─────────────────────────────────────────────────

#[tokio::test]
#[serial(billing_platform)]
async fn create_plan_writes_audit_log() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let unique_name = format!("AuditPlan {}", Uuid::new_v4().simple());
    let body = json!({"name": unique_name, "monthly_price_cents": 2000});
    let response = send(
        pool.clone(),
        platform_request(CREATE_PLAN, Method::POST, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let plan: Value = body_json(response).await;
    let plan_id = plan["id"].as_str().unwrap();
    let row: Value = sqlx::query_scalar(
        "SELECT row_to_json(a.*) FROM audit_logs a WHERE a.action = 'billing_plan.created' AND a.resource_id = $1 ORDER BY a.created_at DESC LIMIT 1",
    )
    .bind(plan_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(row["actor_user_id"], json!(user.to_string()));
    assert_eq!(row["resource_type"], "billing_plan");
    assert_eq!(row["details"]["name"], unique_name);
}

#[tokio::test]
#[serial(billing_platform)]
async fn update_plan_writes_audit_log() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let plan_id = create_plan_via_api(&pool, user, "Audit Status Plan").await;
    let body = json!({"status": "retired"});
    let response = send(
        pool.clone(),
        platform_request(&update_plan_uri(plan_id), Method::PATCH, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    // Verify the audit row
    let row: Value = sqlx::query_scalar(
        "SELECT row_to_json(a.*) FROM audit_logs a WHERE a.action = 'billing_plan.status_changed' AND a.resource_id = $1 ORDER BY a.created_at DESC LIMIT 1",
    )
    .bind(plan_id.to_string())
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(row["actor_user_id"], json!(user.to_string()));
    assert_eq!(row["details"]["from"], "active");
    assert_eq!(row["details"]["to"], "retired");
}

#[tokio::test]
#[serial(billing_platform)]
async fn put_subscription_writes_audit_log() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;
    let tenant = seed_tenant(&pool, "Audit Sub Tenant").await;
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let response = send(
        pool.clone(),
        platform_request(&put_sub_uri(tenant), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    // Verify the audit row
    let row: Value = sqlx::query_scalar(
        "SELECT row_to_json(a.*) FROM audit_logs a WHERE a.action = 'billing_subscription.changed' AND a.tenant_id = $1 ORDER BY a.created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(row["actor_user_id"], json!(user.to_string()));
    assert_eq!(row["resource_type"], "billing_subscription");
    assert!(row["details"]["previous_plan_id"].is_null());
    assert_eq!(row["details"]["plan_id"], json!(plan_id.to_string()));
}

// ── FR-011 / SC-007: one row per non-deleted tenant ──────────────────

#[tokio::test]
#[serial(billing_platform)]
async fn list_subscriptions_returns_one_row_per_tenant() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user = seed_user(&pool, Some("super_admin")).await;

    // Create a few tenants — including a deleted one
    let t1 = seed_tenant(&pool, "Row Count T1").await;
    let t2 = seed_tenant(&pool, "Row Count T2").await;
    let _t3 = seed_tenant(&pool, "Row Count T3").await;
    let _deleted = seed_tenant(&pool, "Row Count Deleted").await;
    sqlx::query("UPDATE tenants SET deleted_at = now() WHERE name = 'Row Count Deleted'")
        .execute(&pool)
        .await
        .unwrap();

    // Assign explicit subscription to t2
    let plan_id = free_plan_id(&pool).await;
    let body = json!({"plan_id": plan_id, "status": "active"});
    let r = send(
        pool.clone(),
        platform_request(&put_sub_uri(t2), Method::PUT, user, Some(body)),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);

    let response = send(pool, platform_request(LIST_SUBS, Method::GET, user, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let subs = body["subscriptions"].as_array().unwrap();

    // Our 3 tenants must each have exactly one row (FR-011 / SC-007)
    for (tid, should_be_explicit) in [(t1, false), (t2, true), (_t3, false)] {
        let entries: Vec<&Value> = subs
            .iter()
            .filter(|s| s["tenant_id"] == json!(tid.to_string()))
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "expected exactly one row for tenant {tid} (FR-011 / SC-007)"
        );
        assert_eq!(entries[0]["explicit"], should_be_explicit);
    }
}

#[tokio::test]
#[serial(billing_platform)]
async fn paddle_webhook_stores_normalized_events_once_and_rejects_bad_signatures() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let secret = "test-webhook-secret";
    let mut config = test_config();
    config.outbound_http.paddle.webhook_secret = Some(secret.to_owned());
    let app = router::app_with_test_routes(app_state_with_config(pool.clone(), config));

    let oversized = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/hooks/billing/paddle")
                .header("content-type", "application/json")
                .body(Body::from(vec![b'.'; 256 * 1024 + 1]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let oversized_content_type = oversized
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let oversized_body = oversized.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        oversized_content_type.as_deref(),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        oversized_body.as_ref(),
        b"Failed to buffer the request body: length limit exceeded"
    );

    let event_id = format!("evt_moh140_{}", Uuid::new_v4().simple());
    let raw = serde_json::to_vec(&json!({
        "event_id": event_id,
        "event_type": "customer.updated",
        "occurred_at": chrono::Utc::now().to_rfc3339(),
        "data": {
            "id": "ctm_moh140_test",
            "email": "private-customer@example.test",
            "custom_data": {"tenant_id": Uuid::new_v4().to_string()}
        }
    }))
    .unwrap();
    let signature = paddle_signature(secret.as_bytes(), chrono::Utc::now().timestamp(), &raw);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/hooks/billing/paddle")
                .header("content-type", "application/json")
                .header("paddle-signature", &signature)
                .body(Body::from(raw.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let duplicate = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/hooks/billing/paddle")
                .header("content-type", "application/json")
                .header("paddle-signature", signature)
                .body(Body::from(raw.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::OK);

    let stored: (i64, String) = sqlx::query_as(
        "SELECT count(*)::bigint, min(to_jsonb(e)::text) FROM billing_provider_events e WHERE paddle_event_id=$1",
    )
    .bind(&event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored.0, 1);
    assert!(stored.1.contains("ignored"));
    assert!(!stored.1.contains("private-customer@example.test"));
    assert!(!stored.1.contains("custom_data"));
    let ignored_applied_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT applied_at FROM billing_provider_events WHERE paddle_event_id=$1",
    )
    .bind(&event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        ignored_applied_at.is_some(),
        "ignored intake is terminal for retention"
    );

    let pending_event_id = format!("evt_pending_{}", Uuid::new_v4().simple());
    let pending_raw = serde_json::to_vec(&json!({
        "event_id": pending_event_id,
        "event_type": "subscription.updated",
        "occurred_at": chrono::Utc::now().to_rfc3339(),
        "data": {"id": format!("sub_pending_{}", Uuid::new_v4().simple()), "status": "active"}
    }))
    .unwrap();
    let pending_signature = paddle_signature(
        secret.as_bytes(),
        chrono::Utc::now().timestamp(),
        &pending_raw,
    );
    let pending_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/hooks/billing/paddle")
                .header("content-type", "application/json")
                .header("paddle-signature", pending_signature)
                .body(Body::from(pending_raw))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pending_response.status(), StatusCode::OK);
    let pending_state: (String, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT state,applied_at FROM billing_provider_events WHERE paddle_event_id=$1",
    )
    .bind(&pending_event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        pending_state.1.is_none(),
        "pending intake remains eligible for processing"
    );
    assert_eq!(pending_state.0, "pending");

    let invalid = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/hooks/billing/paddle")
                .header("content-type", "application/json")
                .header("paddle-signature", "ts=1;h1=00")
                .body(Body::from(raw))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[serial(billing_platform)]
async fn failed_provider_event_releases_its_claim_and_does_not_block_a_later_event() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let ids = [
        format!("evt_release_{}", Uuid::new_v4().simple()),
        format!("evt_release_{}", Uuid::new_v4().simple()),
    ];
    let rows: Vec<Uuid> =
        {
            let mut result = Vec::new();
            for event_id in &ids {
                result.push(sqlx::query_scalar(
                "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at) \
                 VALUES ($1,'subscription.updated',now()) RETURNING id",
            )
            .bind(event_id)
            .fetch_one(&pool)
            .await
            .unwrap());
            }
            result
        };

    assert!(
        billing::infrastructure::events::process_event(&pool, rows[0])
            .await
            .unwrap()
    );
    let first: (String, i32, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT state,attempts,claimed_at FROM billing_provider_events WHERE id=$1")
            .bind(rows[0])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(first.0, "failed");
    assert_eq!(first.1, 1);
    assert!(first.2.is_none(), "failed work must release its claim");

    assert!(
        billing::infrastructure::events::process_event(&pool, rows[1])
            .await
            .unwrap()
    );
    let second_attempts: i32 =
        sqlx::query_scalar("SELECT attempts FROM billing_provider_events WHERE id=$1")
            .bind(rows[1])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        second_attempts, 1,
        "a deferred event must not block the next one"
    );
}

#[tokio::test]
#[serial(billing_platform)]
async fn paused_paddle_subscription_stays_provider_managed_and_resumes_on_active_event() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let actor = seed_user(&pool, Some("super_admin")).await;
    let tenant = seed_tenant(&pool, "Paddle Paused Liveness").await;
    let plan = free_plan_id(&pool).await;
    let subscription_id = format!("sub_moh140_{}", Uuid::new_v4().simple());
    let first_event_id = format!("evt_seed_{}", Uuid::new_v4().simple());
    let seeded_at = (chrono::Utc::now() - chrono::Duration::seconds(5)).round_subsecs(6);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions
           (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,
            provider_occurred_at,provider_event_id)
         VALUES ($1,$2,'active','paddle',$3,'active',$4,$5)",
    )
    .bind(tenant)
    .bind(plan)
    .bind(&subscription_id)
    .bind(seeded_at)
    .bind(first_event_id)
    .execute(tenant_work.conn())
    .await
    .unwrap();
    let original_transaction_id = format!("txn_original_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,bound_subscription_id,status,expires_at) \
         VALUES ($1,$2,$3,$4,'completed',now()+interval '1 day')",
    ).bind(tenant).bind(plan).bind(&original_transaction_id).bind(&subscription_id)
        .execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();

    let assignment = |status: &str| {
        platform_request(
            &put_sub_uri(tenant),
            Method::PUT,
            actor,
            Some(json!({"plan_id": plan, "status": status})),
        )
    };
    let paused_event_id = format!("evt_paused_{}", Uuid::new_v4().simple());
    let paused_at = seeded_at + chrono::Duration::seconds(1);
    let paused_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events
           (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status)
         VALUES ($1,'subscription.updated',$2,$3,'paused') RETURNING id",
    )
    .bind(&paused_event_id)
    .bind(paused_at)
    .bind(&subscription_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(process_until_terminal(&pool, paused_row).await, "applied");
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let paused: (String, Option<String>) =
        sqlx::query_as("SELECT status,paddle_status FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(paused, ("canceled".into(), Some("paused".into())));
    let paused_assignment = send(pool.clone(), assignment("active")).await;
    assert_eq!(paused_assignment.status(), StatusCode::CONFLICT);

    let conflicting_subscription = format!("sub_conflict_{}", Uuid::new_v4().simple());
    let transaction_id = format!("txn_conflict_{}", Uuid::new_v4().simple());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,bound_subscription_id,status,expires_at) \
         VALUES ($1,$2,$3,$4,'open',now()+interval '1 day')",
    ).bind(tenant).bind(plan).bind(&transaction_id).bind(&conflicting_subscription)
        .execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let conflict_event = format!("evt_conflict_{}", Uuid::new_v4().simple());
    let conflict_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_subscription_id,paddle_transaction_id,subscription_status) \
         VALUES ($1,'subscription.activated',$2,$3,$4,'active') RETURNING id",
    ).bind(conflict_event).bind(paused_at+chrono::Duration::milliseconds(500))
        .bind(&conflicting_subscription).bind(&transaction_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        process_until_terminal(&pool, conflict_row).await,
        "conflict"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let checkout_state: String =
        sqlx::query_scalar("SELECT status FROM billing_checkouts WHERE paddle_transaction_id=$1")
            .bind(&transaction_id)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(checkout_state, "conflict");
    let plan_after_conflict: Uuid =
        sqlx::query_scalar("SELECT plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(plan_after_conflict, plan);

    let active_event_id = format!("evt_active_{}", Uuid::new_v4().simple());
    let active_at = paused_at + chrono::Duration::seconds(1);
    let active_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events
           (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status)
         VALUES ($1,'subscription.updated',$2,$3,'active') RETURNING id",
    )
    .bind(&active_event_id)
    .bind(active_at)
    .bind(&subscription_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(process_until_terminal(&pool, active_row).await, "applied");
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let resumed: (String, Option<String>) =
        sqlx::query_as("SELECT status,paddle_status FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(resumed, ("active".into(), Some("active".into())));
    let active_assignment = send(pool.clone(), assignment("active")).await;
    assert_eq!(active_assignment.status(), StatusCode::CONFLICT);

    let older_event_id = format!("evt_older_{}", Uuid::new_v4().simple());
    let older_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events
           (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status)
         VALUES ($1,'subscription.updated',$2,$3,'past_due') RETURNING id",
    )
    .bind(&older_event_id)
    .bind(paused_at - chrono::Duration::seconds(1))
    .bind(&subscription_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(process_until_terminal(&pool, older_row).await, "ignored");
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let still_active: (String, Option<String>) =
        sqlx::query_as("SELECT status,paddle_status FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(still_active, ("active".into(), Some("active".into())));

    let canceled_event_id = format!("evt_canceled_{}", Uuid::new_v4().simple());
    let canceled_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events
           (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status)
         VALUES ($1,'subscription.updated',$2,$3,'canceled') RETURNING id",
    )
    .bind(&canceled_event_id)
    .bind(active_at + chrono::Duration::seconds(1))
    .bind(&subscription_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        billing::infrastructure::events::process_event(&pool, canceled_row)
            .await
            .unwrap()
    );
    let canceled_assignment = send(pool.clone(), assignment("active")).await;
    assert_eq!(canceled_assignment.status(), StatusCode::OK);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let detached: (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT source,paddle_subscription_id,paddle_status FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(detached, ("manual".into(), None, None));
    let detached_mapping: Option<Uuid> =
        sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
            .bind(&original_transaction_id)
            .bind(&subscription_id)
            .bind("evt_detached_check")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(detached_mapping, None);
    let late_event = format!("evt_detached_{}", Uuid::new_v4().simple());
    let late_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_subscription_id,paddle_transaction_id,subscription_status) \
         VALUES ($1,'subscription.updated',now()+interval '1 second',$2,$3,'active') RETURNING id",
    ).bind(late_event).bind(&subscription_id).bind(&original_transaction_id).fetch_one(&pool).await.unwrap();
    assert_eq!(process_until_terminal(&pool, late_row).await, "ignored");
    let late_is_listed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM billing_provider_events WHERE id=$1 AND state IN ('failed','unmatched','conflict','unknown_price'))",
    )
    .bind(late_row)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!late_is_listed, "detached events are recorded as ignored");
    let detached_checkout_status: String = {
        let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
            .await
            .unwrap();
        let status = sqlx::query_scalar(
            "SELECT status FROM billing_checkouts WHERE paddle_transaction_id=$1",
        )
        .bind(&original_transaction_id)
        .fetch_one(tenant_work.conn())
        .await
        .unwrap();
        tenant_work.commit().await.unwrap();
        status
    };
    assert_eq!(detached_checkout_status, "detached");
    let still_manual: (String, Option<String>) = {
        let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
            .await
            .unwrap();
        let state = sqlx::query_as(
            "SELECT source,paddle_subscription_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant)
        .fetch_one(tenant_work.conn())
        .await
        .unwrap();
        tenant_work.commit().await.unwrap();
        state
    };
    assert_eq!(still_manual, ("manual".into(), None));
}

#[tokio::test]
#[serial(billing_platform)]
async fn paddle_platform_endpoints_verify_prices_and_enforce_permissions() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let stand_in = MockServer::start().await;
    let run_id = Uuid::new_v4().simple().to_string();
    let price_success = format!("pri_success_{run_id}");
    let price_mismatch = format!("pri_mismatch_{run_id}");
    let price_duplicate = format!("pri_duplicate_{run_id}");
    let price_not_found = format!("pri_missing_{run_id}");
    let price_bad_request = format!("pri_bad_{run_id}");
    let price_unauthorized = format!("pri_unauthorized_{run_id}");
    let price_rate_limited = format!("pri_rate_limited_{run_id}");
    let price_outage = format!("pri_outage_{run_id}");
    let price_one_time = format!("pri_one_time_{run_id}");
    let price_malformed = format!("pri_malformed_{run_id}");
    for (price_id, amount) in [
        (price_success.as_str(), "1200"),
        (price_mismatch.as_str(), "999"),
        (price_duplicate.as_str(), "1200"),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/prices/{price_id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {
                    "id": price_id,
                    "unit_price": {"amount": amount, "currency_code": "USD"},
                    "billing_cycle": {"interval": "month", "frequency": 1}
                }
            })))
            .mount(&stand_in)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/prices/{price_one_time}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{
            "id":price_one_time,"unit_price":{"amount":"1200","currency_code":"USD"},"billing_cycle":null
        }})))
        .mount(&stand_in)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/prices/{price_malformed}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{
            "id":price_malformed,"unit_price":{"amount":"1200","currency_code":"USD"},"billing_cycle":{"interval":"month"}
        }})))
        .mount(&stand_in)
        .await;
    for (price_id, status) in [
        (&price_not_found, 404),
        (&price_bad_request, 400),
        (&price_unauthorized, 401),
        (&price_rate_limited, 429),
        (&price_outage, 503),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/prices/{price_id}")))
            .respond_with(ResponseTemplate::new(status).set_body_string("private provider body"))
            .mount(&stand_in)
            .await;
    }

    let finance = seed_user(&pool, Some("finance")).await;
    let developer = seed_user(&pool, Some("developer")).await;
    let first_plan = create_paid_plan(&pool, finance, "Provider price success", 1200).await;
    let second_plan = create_paid_plan(&pool, finance, "Provider price duplicate", 1200).await;
    let mut config = test_config();
    config.outbound_http.paddle.api_key = Some("test-api-key".into());
    config.outbound_http.paddle.api_base_url = stand_in.uri();
    let request = |user, plan_id, price_id: &str| {
        platform_request(
            &format!("/api/v1/platform/billing/plans/{plan_id}/provider-price"),
            Method::PUT,
            user,
            Some(json!({"provider_price_id":price_id})),
        )
    };
    let app = || router::app_with_test_routes(app_state_with_config(pool.clone(), config.clone()));

    let success = app()
        .oneshot(request(finance, first_plan, &price_success))
        .await
        .unwrap();
    assert_eq!(success.status(), StatusCode::OK);
    let linked: Option<String> =
        sqlx::query_scalar("SELECT provider_price_id FROM billing_plans WHERE id=$1")
            .bind(first_plan)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked.as_deref(), Some(price_success.as_str()));

    let forbidden = app()
        .oneshot(request(developer, second_plan, &price_success))
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let missing = app()
        .oneshot(request(finance, Uuid::new_v4(), &price_success))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let mismatch = app()
        .oneshot(request(finance, second_plan, &price_mismatch))
        .await
        .unwrap();
    assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let duplicate = app()
        .oneshot(request(finance, second_plan, &price_success))
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    let immutable = app()
        .oneshot(request(finance, first_plan, &price_duplicate))
        .await
        .unwrap();
    assert_eq!(immutable.status(), StatusCode::CONFLICT);
    let outage = app()
        .oneshot(request(finance, second_plan, &price_outage))
        .await
        .unwrap();
    assert_eq!(outage.status(), StatusCode::SERVICE_UNAVAILABLE);
    let one_time = app()
        .oneshot(request(finance, second_plan, &price_one_time))
        .await
        .unwrap();
    assert_eq!(one_time.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let malformed = app()
        .oneshot(request(finance, second_plan, &price_malformed))
        .await
        .unwrap();
    assert_eq!(malformed.status(), StatusCode::SERVICE_UNAVAILABLE);

    for price_id in [&price_not_found, &price_bad_request] {
        let invalid_price = app()
            .oneshot(request(finance, second_plan, price_id))
            .await
            .unwrap();
        assert_eq!(invalid_price.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    for price_id in [&price_unauthorized, &price_rate_limited] {
        let unavailable = app()
            .oneshot(request(finance, second_plan, price_id))
            .await
            .unwrap();
        assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    let calls_before_invalid_ids = stand_in.received_requests().await.unwrap().len();
    for invalid_id in ["pri/path", "pri?query", "pri#fragment", "../prices/pri_1"] {
        let invalid_id_response = app()
            .oneshot(request(finance, second_plan, invalid_id))
            .await
            .unwrap();
        assert_eq!(
            invalid_id_response.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        stand_in.received_requests().await.unwrap().len(),
        calls_before_invalid_ids,
        "invalid identifiers must be rejected before any Paddle request"
    );

    let no_provider_config = test_config();
    let not_configured =
        router::app_with_test_routes(app_state_with_config(pool.clone(), no_provider_config))
            .oneshot(request(finance, second_plan, &price_success))
            .await
            .unwrap();
    assert_eq!(not_configured.status(), StatusCode::SERVICE_UNAVAILABLE);

    let run_id = Uuid::new_v4().simple().to_string();
    let mut seeded_issues = Vec::new();
    let issues_created_at = (chrono::Utc::now() + chrono::Duration::days(36_500)).round_subsecs(6);
    for state in ["failed", "unmatched", "conflict", "unknown_price"] {
        let event_id = format!("evt_issue_{state}_{run_id}");
        let error_code = format!("{state}_error");
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,state,error_code,created_at) \
             VALUES ($1,'subscription.updated',now(),$2,$3,$4) RETURNING id",
        )
        .bind(&event_id)
        .bind(state)
        .bind(&error_code)
        .bind(issues_created_at)
        .fetch_one(&pool)
        .await
        .unwrap();
        seeded_issues.push((
            id,
            event_id,
            state.to_owned(),
            error_code,
            issues_created_at,
        ));
    }
    let issues_response = app()
        .oneshot(platform_request(
            "/api/v1/platform/billing/issues?limit=2",
            Method::GET,
            finance,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(issues_response.status(), StatusCode::OK);
    let first_page = body_json(issues_response).await;
    assert_eq!(first_page["items"].as_array().unwrap().len(), 2);
    let cursor = first_page["next_cursor"].as_str().unwrap();
    let second_response = app()
        .oneshot(platform_request(
            &format!("/api/v1/platform/billing/issues?limit=2&cursor={cursor}"),
            Method::GET,
            finance,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(second_response.status(), StatusCode::OK);
    let second_page = body_json(second_response).await;
    assert_eq!(second_page["items"].as_array().unwrap().len(), 2);
    let mut issue_items = first_page["items"].as_array().unwrap().clone();
    issue_items.extend(second_page["items"].as_array().unwrap().iter().cloned());
    let mut listed_states: Vec<String> = issue_items
        .iter()
        .map(|item| item["state"].as_str().unwrap().to_owned())
        .collect();
    listed_states.sort();
    assert_eq!(
        listed_states,
        vec!["conflict", "failed", "unknown_price", "unmatched"]
    );
    for (id, event_id, state, error_code, created_at) in &seeded_issues {
        let item = issue_items
            .iter()
            .find(|item| item["event_id"] == *event_id)
            .unwrap();
        assert_eq!(item["id"], id.to_string());
        assert_eq!(item["event_id"], event_id.as_str());
        assert_eq!(item["event_type"], "subscription.updated");
        assert_eq!(item["state"], state.as_str());
        assert_eq!(item["error_code"], error_code.as_str());
        let listed_at = chrono::DateTime::parse_from_rfc3339(item["created_at"].as_str().unwrap())
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(listed_at, *created_at);
    }
    let issue_uuid = seeded_issues
        .iter()
        .find(|(_, _, state, _, _)| state == "failed")
        .map(|(id, _, _, _, _)| *id)
        .unwrap();
    let attempts_before_retry: i32 =
        sqlx::query_scalar("SELECT attempts FROM billing_provider_events WHERE id=$1")
            .bind(issue_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    let forbidden_issues = app()
        .oneshot(platform_request(
            "/api/v1/platform/billing/issues",
            Method::GET,
            developer,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(forbidden_issues.status(), StatusCode::FORBIDDEN);
    let unknown_issue = app()
        .oneshot(platform_request(
            &format!("/api/v1/platform/billing/events/{}/retry", Uuid::new_v4()),
            Method::POST,
            finance,
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(unknown_issue.status(), StatusCode::NOT_FOUND);
    let retry = app()
        .oneshot(platform_request(
            &format!("/api/v1/platform/billing/events/{issue_uuid}/retry"),
            Method::POST,
            finance,
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(retry.status(), StatusCode::ACCEPTED);
    let attempts_after_retry: i32 =
        sqlx::query_scalar("SELECT attempts FROM billing_provider_events WHERE id=$1")
            .bind(issue_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts_after_retry, attempts_before_retry + 1);
    let forbidden_retry = app()
        .oneshot(platform_request(
            &format!("/api/v1/platform/billing/events/{issue_uuid}/retry"),
            Method::POST,
            developer,
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(forbidden_retry.status(), StatusCode::FORBIDDEN);
}

async fn create_paid_plan(pool: &sqlx::PgPool, user_id: Uuid, name: &str, cents: i32) -> Uuid {
    let body =
        json!({"name":format!("{name} {}",Uuid::new_v4().simple()),"monthly_price_cents":cents});
    let response = send(
        pool.clone(),
        platform_request(CREATE_PLAN, Method::POST, user_id, Some(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    body_json(response).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

async fn process_until_terminal(pool: &sqlx::PgPool, event_row: Uuid) -> String {
    for _ in 0..100 {
        let state: String =
            sqlx::query_scalar("SELECT state FROM billing_provider_events WHERE id=$1")
                .bind(event_row)
                .fetch_one(pool)
                .await
                .unwrap();
        if state != "pending" && state != "failed" {
            return state;
        }
        if !billing::infrastructure::events::process_event(pool, event_row)
            .await
            .unwrap()
        {
            tokio::task::yield_now().await;
        }
    }
    sqlx::query_scalar("SELECT state FROM billing_provider_events WHERE id=$1")
        .bind(event_row)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn insert_cancellation_event(
    pool: &sqlx::PgPool,
    subscription_id: &str,
    event_id: String,
    occurred_at: chrono::DateTime<chrono::Utc>,
    status: &str,
    scheduled_change_known: bool,
    scheduled_cancel_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO billing_provider_events(paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status,scheduled_change_known,scheduled_cancel_at) \
         VALUES ($1,'subscription.updated',$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(event_id)
    .bind(occurred_at)
    .bind(subscription_id)
    .bind(status)
    .bind(scheduled_change_known)
    .bind(scheduled_cancel_at)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[serial(billing_platform)]
async fn repeated_past_due_keeps_grace_and_canceled_notice_is_transition_only() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Stable Paddle Dunning").await;
    let plan = free_plan_id(&pool).await;
    let sub_id = format!("sub_stable_{}", Uuid::new_v4().simple());
    let baseline = (chrono::Utc::now() - chrono::Duration::days(4)).round_subsecs(6);
    let prior_event = format!("evt_prior_{}", Uuid::new_v4().simple());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions \
         (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id) \
         VALUES ($1,$2,'active','paddle',$3,'active',$4,$5)",
    )
    .bind(tenant).bind(plan).bind(&sub_id).bind(baseline).bind(prior_event)
    .execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();

    let mut event_rows = Vec::new();
    for (name, event_status, at) in [
        (
            "past_due_1",
            "past_due",
            baseline + chrono::Duration::minutes(1),
        ),
        (
            "past_due_2",
            "past_due",
            baseline + chrono::Duration::days(2),
        ),
        (
            "recovered",
            "active",
            baseline + chrono::Duration::days(2) + chrono::Duration::minutes(1),
        ),
        (
            "past_due_3",
            "past_due",
            baseline + chrono::Duration::days(2) + chrono::Duration::minutes(2),
        ),
        ("paused_1", "paused", baseline + chrono::Duration::days(3)),
        (
            "canceled_1",
            "canceled",
            baseline + chrono::Duration::days(4),
        ),
        (
            "canceled_2",
            "canceled",
            baseline + chrono::Duration::days(4) + chrono::Duration::minutes(1),
        ),
    ] {
        let event_id = format!("evt_{name}_{}", Uuid::new_v4().simple());
        let row_id: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status) \
             VALUES ($1,'subscription.updated',$2,$3,$4) RETURNING id",
        )
        .bind(event_id).bind(at).bind(&sub_id).bind(event_status)
        .fetch_one(&pool).await.unwrap();
        event_rows.push(row_id);
    }
    let applied_at = chrono::Utc::now();
    assert_eq!(
        process_until_terminal(&pool, event_rows[0]).await,
        "applied"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let first_since: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT past_due_since FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert!(
        first_since >= applied_at - chrono::Duration::seconds(1)
            && first_since <= chrono::Utc::now() + chrono::Duration::seconds(1),
        "late past_due starts a full grace period when first applied"
    );
    assert!(first_since > baseline + chrono::Duration::days(3));
    let gate = billing::enforcement::check(&pool, tenant).await.unwrap();
    assert!(gate.allowed, "a late event must not pause AI immediately");
    let context = tenancy::TenantContext {
        tenant_id: tenant,
        tenant_status: "active".into(),
        principal_kind: identity::PrincipalKind::Tenant,
        tenant_role: Some(authz::TenantRole::Owner),
        permissions: authz::PermissionSet::default(),
        request_id: "late-past-due-overview".into(),
    };
    let overview_response = billing::routes::get_billing_overview(
        axum::extract::State(pool.clone()),
        context,
        axum::Extension(Arc::new(test_config())),
        axum::Extension(None),
    )
    .await;
    let overview_bytes = BodyExt::collect(overview_response.into_body())
        .await
        .unwrap()
        .to_bytes();
    let overview: Value = serde_json::from_slice(&overview_bytes).unwrap();
    assert_eq!(overview["ai_paused"], false);
    assert_eq!(
        process_until_terminal(&pool, event_rows[1]).await,
        "applied"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let second_since: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT past_due_since FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(second_since, first_since);
    assert_eq!(
        process_until_terminal(&pool, event_rows[2]).await,
        "applied",
        "recovery clears the previous grace period"
    );
    assert_eq!(
        process_until_terminal(&pool, event_rows[3]).await,
        "applied",
        "a later delinquency begins a new grace period"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let next_period: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT past_due_since FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert!(next_period > first_since);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let reminder_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing_emails WHERE tenant_id=$1 AND kind IN ('past_due_started','past_due_day_3','past_due_day_6','paused')",
    ).bind(tenant).fetch_one(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(reminder_count, 8);
    assert_eq!(
        process_until_terminal(&pool, event_rows[4]).await,
        "applied"
    );
    let notices_after_pause: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing_emails WHERE tenant_id=$1 AND kind='canceled'",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        notices_after_pause, 0,
        "paused is not a cancellation notice"
    );
    assert_eq!(
        process_until_terminal(&pool, event_rows[5]).await,
        "applied"
    );
    assert_eq!(
        process_until_terminal(&pool, event_rows[6]).await,
        "applied"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let canceled_notices: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing_emails WHERE tenant_id=$1 AND kind='canceled'",
    )
    .bind(tenant)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(canceled_notices, 1);
}

#[tokio::test]
#[serial(billing_platform)]
async fn billing_gate_and_real_overview_agree_on_grace_pause() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Billing gate overview agreement").await;
    let plan = free_plan_id(&pool).await;
    let past_due_since = (chrono::Utc::now() - chrono::Duration::days(8)).round_subsecs(6);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,past_due_since) VALUES ($1,$2,'past_due','manual',$3)")
        .bind(tenant).bind(plan).bind(past_due_since).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();

    let gate = billing::enforcement::check(&pool, tenant).await.unwrap();
    assert!(!gate.allowed);
    assert_eq!(
        gate.reason,
        Some(billing::enforcement::PauseReason::SubscriptionStatus)
    );

    let context = tenancy::TenantContext {
        tenant_id: tenant,
        tenant_status: "active".into(),
        principal_kind: identity::PrincipalKind::Tenant,
        tenant_role: Some(authz::TenantRole::Owner),
        permissions: authz::PermissionSet::default(),
        request_id: "billing-overview-agreement".into(),
    };
    let response = billing::routes::get_billing_overview(
        axum::extract::State(pool),
        context,
        axum::Extension(Arc::new(test_config())),
        axum::Extension(None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    let overview: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(overview["ai_paused"], true);
    assert_eq!(overview["ai_paused_reason"], "subscription_status");
}

#[tokio::test]
#[serial(billing_platform)]
async fn checkout_and_binding_resolve_events_and_failed_payment_cannot_overwrite_completed() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Checkout and binding resolution").await;
    let plan = free_plan_id(&pool).await;
    let transaction_id = format!("txn_checkout_{}", Uuid::new_v4().simple());
    let subscription_id = format!("sub_bound_{}", Uuid::new_v4().simple());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,bound_subscription_id,status,expires_at) VALUES ($1,$2,$3,$4,'open',now()+interval '1 day')")
        .bind(tenant).bind(plan).bind(&transaction_id).bind(&subscription_id).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let by_checkout: Option<Uuid> =
        sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,NULL,$2)")
            .bind(&transaction_id)
            .bind("evt_checkout_mapping")
            .fetch_one(&pool)
            .await
            .unwrap();
    let by_binding: Option<Uuid> =
        sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant(NULL,$1,$2)")
            .bind(&subscription_id)
            .bind("evt_binding_mapping")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(by_checkout, Some(tenant));
    assert_eq!(by_binding, Some(tenant));

    let completed_id = format!("evt_tx_completed_{}", Uuid::new_v4().simple());
    let completed_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_transaction_id,currency_code,total_amount_cents,tax_amount_cents) \
         VALUES ($1,'transaction.completed',now(),$2,'USD',1200,100) RETURNING id",
    ).bind(&completed_id).bind(&transaction_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        process_until_terminal(&pool, completed_row).await,
        "applied"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let payment: (String, i64, i64) = sqlx::query_as(
        "SELECT status,total_amount_cents,tax_amount_cents FROM billing_transactions WHERE paddle_transaction_id=$1",
    )
    .bind(&transaction_id)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(payment, ("completed".into(), 1200, 100));

    let duplicate_id = format!("evt_tx_duplicate_{}", Uuid::new_v4().simple());
    let duplicate_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_transaction_id,currency_code,total_amount_cents,tax_amount_cents) \
         VALUES ($1,'transaction.completed',now()+interval '1 second',$2,'USD',1200,100) RETURNING id",
    )
    .bind(&duplicate_id)
    .bind(&transaction_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        process_until_terminal(&pool, duplicate_row).await,
        "applied"
    );
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE tenant_id=$1 AND action='billing_transaction.completed' AND resource_id=$2",
    )
    .bind(tenant)
    .bind(&transaction_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        audit_count, 1,
        "a duplicate delivery does not duplicate the audit"
    );

    let credited_transaction = format!("txn_credited_{}", Uuid::new_v4().simple());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day')")
        .bind(tenant).bind(plan).bind(&credited_transaction).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let credited_id = format!("evt_tx_credited_{}", Uuid::new_v4().simple());
    let credited_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_transaction_id,currency_code,total_amount_cents,tax_amount_cents) \
         VALUES ($1,'transaction.completed',now(),$2,'USD',0,0) RETURNING id",
    )
    .bind(&credited_id)
    .bind(&credited_transaction)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(process_until_terminal(&pool, credited_row).await, "applied");
    let credited: (i64, i64) = sqlx::query_as(
        "SELECT total_amount_cents,tax_amount_cents FROM billing_transactions WHERE paddle_transaction_id=$1",
    )
    .bind(&credited_transaction)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(credited, (0, 0));

    let incomplete_transaction = format!("txn_incomplete_{}", Uuid::new_v4().simple());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,status,expires_at) VALUES ($1,$2,$3,'open',now()+interval '1 day')")
        .bind(tenant).bind(plan).bind(&incomplete_transaction).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let incomplete_id = format!("evt_tx_incomplete_{}", Uuid::new_v4().simple());
    let incomplete_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_transaction_id) \
         VALUES ($1,'transaction.completed',now(),$2) RETURNING id",
    )
    .bind(&incomplete_id)
    .bind(&incomplete_transaction)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        process_until_terminal(&pool, incomplete_row).await,
        "failed"
    );
    let incomplete: (String, Option<String>, i32) =
        sqlx::query_as("SELECT state,error_code,attempts FROM billing_provider_events WHERE id=$1")
            .bind(incomplete_row)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        incomplete,
        (
            "failed".into(),
            Some("incomplete_transaction_data".into()),
            1
        )
    );
    assert!(
        !billing::infrastructure::events::process_event(&pool, incomplete_row)
            .await
            .unwrap()
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let audited: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM audit_logs WHERE tenant_id=$1 AND action='billing_transaction.completed' AND details->>'event_id'=$2)")
        .bind(tenant).bind(&completed_id).fetch_one(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert!(audited);

    let failed_id = format!("evt_tx_failed_{}", Uuid::new_v4().simple());
    let failed_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_transaction_id,currency_code,total_amount_cents) \
         VALUES ($1,'transaction.payment_failed',now()+interval '1 second',$2,'USD',1200) RETURNING id",
    ).bind(&failed_id).bind(&transaction_id).fetch_one(&pool).await.unwrap();
    assert_eq!(process_until_terminal(&pool, failed_row).await, "ignored");
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let still_completed: String = sqlx::query_scalar(
        "SELECT status FROM billing_transactions WHERE paddle_transaction_id=$1",
    )
    .bind(&transaction_id)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(still_completed, "completed");

    for event_type in ["transaction.payment_failed", "transaction.canceled"] {
        let event_id = format!(
            "evt_unmapped_{}_{}",
            event_type.replace('.', "_"),
            Uuid::new_v4().simple()
        );
        let row_id: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at) \
             VALUES ($1,$2,now()) RETURNING id",
        )
        .bind(&event_id)
        .bind(event_type)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(process_until_terminal(&pool, row_id).await, "ignored");
        let applied_at: Option<chrono::DateTime<chrono::Utc>> =
            sqlx::query_scalar("SELECT applied_at FROM billing_provider_events WHERE id=$1")
                .bind(row_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            applied_at.is_some(),
            "unsupported payment event is terminal"
        );
    }
}

#[tokio::test]
#[serial(billing_platform)]
async fn unknown_past_due_price_retry_keeps_the_original_plan() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Unknown Paddle Price").await;
    let plan = free_plan_id(&pool).await;
    let paid_plan: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_plans (name,monthly_price_cents,token_allowance,conversation_allowance) \
         VALUES ($1,1200,100,10) RETURNING id",
    ).bind(format!("Mapped {}",Uuid::new_v4().simple())).fetch_one(&pool).await.unwrap();
    let sub_id = format!("sub_unknown_{}", Uuid::new_v4().simple());
    let old_event = format!("evt_existing_{}", Uuid::new_v4().simple());
    let unknown_price_id = format!("pri_unknown_{}", Uuid::new_v4().simple());
    let start = (chrono::Utc::now() - chrono::Duration::minutes(2)).round_subsecs(6);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id) \
         VALUES ($1,$2,'active','paddle',$3,'active',$4,$5)",
    ).bind(tenant).bind(plan).bind(&sub_id).bind(start).bind(old_event).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let event_id = format!("evt_price_{}", Uuid::new_v4().simple());
    let event_row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status,price_ids) \
         VALUES ($1,'subscription.updated',$2,$3,'past_due',ARRAY[$4]) RETURNING id",
    ).bind(&event_id).bind(start+chrono::Duration::minutes(1)).bind(&sub_id).bind(&unknown_price_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        process_until_terminal(&pool, event_row).await,
        "unknown_price"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let after_unknown: (Uuid, String, String) = sqlx::query_as(
        "SELECT plan_id,status,paddle_status FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(after_unknown, (plan, "past_due".into(), "past_due".into()));
    sqlx::query("UPDATE billing_plans SET provider_price_id=$2 WHERE id=$1")
        .bind(paid_plan)
        .bind(&unknown_price_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE billing_provider_events SET state='pending',available_at=now(),error_code=NULL WHERE id=$1")
        .bind(event_row).execute(&pool).await.unwrap();
    assert_eq!(process_until_terminal(&pool, event_row).await, "applied");
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let after_retry: Uuid =
        sqlx::query_scalar("SELECT plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(
        after_retry, plan,
        "a past-due event must not grant the mapped plan when its unknown price is retried"
    );
}

#[tokio::test]
#[serial(billing_platform)]
async fn failed_immediate_change_keeps_old_plan_even_if_past_due_event_lists_target_price() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Failed immediate Paddle plan change").await;
    let original_plan = free_plan_id(&pool).await;
    let target_plan: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_plans (name,monthly_price_cents,token_allowance,conversation_allowance,provider_price_id) \
         VALUES ($1,2400,100,10,$2) RETURNING id",
    )
    .bind(format!("Failed target {}", Uuid::new_v4().simple()))
    .bind(format!("pri_failed_{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let reported_price = format!("pri_old_snapshot_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO billing_plans(name,monthly_price_cents,provider_price_id) VALUES ($1,1200,$2)",
    )
    .bind(format!("Old snapshot plan {}", Uuid::new_v4().simple()))
    .bind(&reported_price)
    .execute(&pool)
    .await
    .unwrap();
    let sub_id = format!("sub_failed_change_{}", Uuid::new_v4().simple());
    let request_at = chrono::Utc::now() - chrono::Duration::minutes(2);
    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions \
         (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status, \
          pending_plan_id,pending_plan_requested_at,pending_plan_effective_at) \
         VALUES ($1,$2,'active','paddle',$3,'active',$4,$5,$5)",
    )
    .bind(tenant)
    .bind(original_plan)
    .bind(&sub_id)
    .bind(target_plan)
    .bind(request_at)
    .execute(work.conn())
    .await
    .unwrap();
    work.commit().await.unwrap();

    let event_id = format!("evt_failed_change_{}", Uuid::new_v4().simple());
    let row: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events \
         (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status,price_ids) \
         VALUES ($1,'subscription.updated',$2,$3,'past_due',ARRAY[$4]) RETURNING id",
    )
    .bind(&event_id)
    .bind(request_at - chrono::Duration::minutes(1))
    .bind(&sub_id)
    .bind(reported_price)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(process_until_terminal(&pool, row).await, "applied");

    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let after: (Uuid, String, Option<Uuid>) = sqlx::query_as(
        "SELECT plan_id,status,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(work.conn())
    .await
    .unwrap();
    work.commit().await.unwrap();
    assert_eq!(after, (original_plan, "past_due".into(), Some(target_plan)));
}

struct RetryPaddle {
    status: String,
    fail_subscription_id: String,
    cancel_calls: std::sync::Mutex<Vec<String>>,
    fail_first_cancel: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl billing::application::PaddleProvider for RetryPaddle {
    async fn get_price(
        &self,
        price_id: &str,
    ) -> Result<billing::application::PaddlePrice, billing::application::ProviderError> {
        Ok(billing::application::PaddlePrice {
            id: price_id.to_owned(),
            currency_code: "USD".into(),
            amount_minor: 100,
            interval: "month".into(),
            frequency: 1,
        })
    }
    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<billing::application::PaddleSubscription, billing::application::ProviderError> {
        Ok(billing::application::PaddleSubscription {
            id: subscription_id.to_owned(),
            status: self.status.clone(),
            price_ids: Vec::new(),
            next_billed_at: None,
            scheduled_cancel_at: None,
        })
    }
    async fn create_checkout(
        &self,
        _price_id: &str,
    ) -> Result<billing::application::PaddleCheckout, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn checkout(
        &self,
        _transaction_id: &str,
    ) -> Result<billing::application::PaddleCheckout, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn preview_subscription_change(
        &self,
        _subscription_id: &str,
        _price_id: &str,
        _mode: billing::application::ProrationMode,
    ) -> Result<billing::application::PaddlePreview, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn change_subscription(
        &self,
        _subscription_id: &str,
        _price_id: &str,
        _mode: billing::application::ProrationMode,
    ) -> Result<billing::application::PaddleSubscription, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn cancel_at_period_end(
        &self,
        _subscription_id: &str,
        _effective_from: &str,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn undo_scheduled_cancel(
        &self,
        _subscription_id: &str,
    ) -> Result<billing::application::PaddleSubscription, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn payment_method_link(
        &self,
        _subscription_id: &str,
    ) -> Result<billing::application::PaddleLink, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn invoice_link(
        &self,
        _transaction_id: &str,
    ) -> Result<billing::application::PaddleLink, billing::application::ProviderError> {
        Err(billing::application::ProviderError::Unavailable)
    }
    async fn cancel_immediately(
        &self,
        subscription_id: &str,
    ) -> Result<(), billing::application::ProviderError> {
        self.cancel_calls
            .lock()
            .unwrap()
            .push(subscription_id.to_owned());
        if subscription_id == self.fail_subscription_id
            && self
                .fail_first_cancel
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            Err(billing::application::ProviderError::Request)
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
#[serial(billing_platform)]
async fn deleted_paused_subscription_is_canceled_and_retried() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Deleted Paused Paddle").await;
    let plan = free_plan_id(&pool).await;
    let subscription_id = format!("sub_deleted_{}", Uuid::new_v4().simple());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) VALUES ($1,$2,'canceled','paddle',$3,'paused')")
        .bind(tenant).bind(plan).bind(&subscription_id).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    sqlx::query("UPDATE tenants SET deleted_at=now() WHERE id=$1")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    let provider = RetryPaddle {
        status: "paused".into(),
        fail_subscription_id: subscription_id.clone(),
        cancel_calls: std::sync::Mutex::new(Vec::new()),
        fail_first_cancel: std::sync::atomic::AtomicBool::new(true),
    };
    billing::infrastructure::events::cancel_deleted_tenants_once(&pool, &provider)
        .await
        .unwrap();
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let after_failure: (Option<chrono::DateTime<chrono::Utc>>,Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT deletion_cancel_claimed_at,deletion_cancel_available_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert!(after_failure.0.is_none());
    assert!(after_failure.1.is_some());
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tenant_subscriptions SET deletion_cancel_available_at=now() WHERE tenant_id=$1",
    )
    .bind(tenant)
    .execute(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    billing::infrastructure::events::cancel_deleted_tenants_once(&pool, &provider)
        .await
        .unwrap();
    assert_eq!(
        provider
            .cancel_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|id| id.as_str() == subscription_id.as_str())
            .count(),
        2
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let retry_state: (Option<chrono::DateTime<chrono::Utc>>,Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT deletion_cancel_claimed_at,deletion_cancel_available_at FROM tenant_subscriptions WHERE tenant_id=$1",
    ).bind(tenant).fetch_one(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(retry_state, (None, None));
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let raw_status: String =
        sqlx::query_scalar("SELECT paddle_status FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(tenant_work.conn())
            .await
            .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(raw_status, "canceled");
}

#[tokio::test]
#[serial(billing_platform)]
async fn provider_event_retention_deletes_only_applied_rows_older_than_ninety_days_in_batches() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let applied = format!("evt_retained_{}", Uuid::new_v4().simple());
    let pending = format!("evt_pending_{}", Uuid::new_v4().simple());
    let applied_id: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,state,applied_at) \
         VALUES ($1,'customer.updated',now()-interval '91 days','applied',now()-interval '91 days') RETURNING id",
    ).bind(applied).fetch_one(&pool).await.unwrap();
    let pending_id: Uuid = sqlx::query_scalar(
        "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,state,created_at) \
         VALUES ($1,'customer.updated',now()-interval '91 days','pending',now()-interval '91 days') RETURNING id",
    ).bind(pending).fetch_one(&pool).await.unwrap();
    billing::infrastructure::events::delete_applied_events_batch(&pool)
        .await
        .unwrap();
    let applied_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM billing_provider_events WHERE id=$1)")
            .bind(applied_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let pending_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM billing_provider_events WHERE id=$1)")
            .bind(pending_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!applied_exists);
    assert!(pending_exists);
}

#[derive(Default)]
struct ReminderRecorder {
    calls: std::sync::Mutex<Vec<String>>,
    fail_once_for: String,
    failed: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl email::EmailSender for ReminderRecorder {
    fn is_configured(&self) -> bool {
        true
    }
    async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.calls.lock().unwrap().push(message.to.clone());
        if message.to == self.fail_once_for
            && !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            email::EmailDeliveryStatus::Failed("temporary failure".into())
        } else {
            email::EmailDeliveryStatus::Sent
        }
    }
}

#[tokio::test]
#[serial(billing_platform)]
async fn billing_reminder_retries_only_undelivered_recipients_and_stops_after_recovery() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Reminder recipient retry").await;
    let plan = free_plan_id(&pool).await;
    let first_user = seed_user(&pool, None).await;
    let second_user = seed_user(&pool, None).await;
    let deleted_user = seed_user(&pool, None).await;
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    for user in [first_user, second_user, deleted_user] {
        sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
            .bind(tenant).bind(user).execute(tenant_work.conn()).await.unwrap();
    }
    tenant_work.commit().await.unwrap();
    sqlx::query("UPDATE users SET deleted_at=now() WHERE id=$1")
        .bind(deleted_user)
        .execute(&pool)
        .await
        .unwrap();
    let manager_ids = tenancy::members::billing_manager_user_ids(&pool, tenant)
        .await
        .unwrap();
    assert_eq!(manager_ids.len(), 2);
    assert!(!manager_ids.contains(&deleted_user));
    let failed_email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(second_user)
        .fetch_one(&pool)
        .await
        .unwrap();
    let started = (chrono::Utc::now() - chrono::Duration::hours(1)).round_subsecs(6);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,past_due_since) VALUES ($1,$2,'past_due','manual',$3)")
        .bind(tenant).bind(plan).bind(started).execute(tenant_work.conn()).await.unwrap();
    sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,'past_due_started',$2,now())")
        .bind(tenant).bind(started).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let sender = ReminderRecorder {
        calls: std::sync::Mutex::new(Vec::new()),
        fail_once_for: failed_email.clone(),
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant),
        )
        .await
        .unwrap()
    );
    let first_calls = sender.calls.lock().unwrap().clone();
    assert_eq!(first_calls.len(), 2);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let delivery: (String,Vec<Uuid>) = sqlx::query_as("SELECT status,delivered_user_ids FROM billing_emails WHERE tenant_id=$1 AND kind='past_due_started'")
        .bind(tenant).fetch_one(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(delivery.0, "pending");
    assert_eq!(delivery.1.len(), 1);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE billing_emails SET available_at=now() WHERE tenant_id=$1 AND kind='past_due_started'")
        .bind(tenant).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant),
        )
        .await
        .unwrap()
    );
    let calls = sender.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls.iter().filter(|email| **email == failed_email).count(),
        2
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let final_status: String = sqlx::query_scalar(
        "SELECT status FROM billing_emails WHERE tenant_id=$1 AND kind='past_due_started'",
    )
    .bind(tenant)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(final_status, "sent");

    // Keep both owners deliverable so the recovery guard is exercised with a
    // reminder that would otherwise send to them.
    let recovery_started = started + chrono::Duration::days(2);
    let control_kind = "past_due_day_6";
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tenant_subscriptions SET status='past_due',past_due_since=$2 WHERE tenant_id=$1",
    )
    .bind(tenant)
    .bind(recovery_started)
    .execute(tenant_work.conn())
    .await
    .unwrap();
    sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,$2,$3,now())")
        .bind(tenant).bind(control_kind).bind(recovery_started).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant),
        )
        .await
        .unwrap()
    );
    assert_eq!(
        sender.calls.lock().unwrap().len(),
        5,
        "past-due control is deliverable"
    );

    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tenant_subscriptions SET status='active',past_due_since=NULL WHERE tenant_id=$1",
    )
    .bind(tenant)
    .execute(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let recovered_period = recovery_started + chrono::Duration::minutes(1);
    sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,'past_due_day_6',$2,now())")
        .bind(tenant).bind(recovered_period).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant),
        )
        .await
        .unwrap()
    );
    assert_eq!(
        sender.calls.lock().unwrap().len(),
        5,
        "recovery must suppress queued reminders"
    );

    let deleted_tenant = seed_tenant(&pool, "Deleted reminder target").await;
    let deleted_period = chrono::Utc::now().round_subsecs(6);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, deleted_tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,'canceled',$2,now())")
        .bind(deleted_tenant).bind(deleted_period).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    sqlx::query("UPDATE tenants SET deleted_at=now() WHERE id=$1")
        .bind(deleted_tenant)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(deleted_tenant),
        )
        .await
        .unwrap()
    );
    assert_eq!(
        sender.calls.lock().unwrap().len(),
        5,
        "deleted tenants must receive no reminder"
    );
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, deleted_tenant)
        .await
        .unwrap();
    let deleted_email_status: String = sqlx::query_scalar(
        "SELECT status FROM billing_emails WHERE tenant_id=$1 AND kind='canceled'",
    )
    .bind(deleted_tenant)
    .fetch_one(tenant_work.conn())
    .await
    .unwrap();
    tenant_work.commit().await.unwrap();
    assert_eq!(deleted_email_status, "sent");
}

#[tokio::test]
#[serial(billing_platform)]
async fn paddle_paused_cancellation_notice_is_suppressed_until_raw_cancellation() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant = seed_tenant(&pool, "Paused Paddle cancellation notice").await;
    let plan = free_plan_id(&pool).await;
    let user = seed_user(&pool, None).await;
    let subscription_id = format!("sub_paused_notice_{}", Uuid::new_v4().simple());
    let first_period = chrono::Utc::now().round_subsecs(6);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role,status) VALUES ($1,$2,'owner','active')")
        .bind(tenant).bind(user).execute(tenant_work.conn()).await.unwrap();
    sqlx::query("INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) VALUES ($1,$2,'canceled','paddle',$3,'paused')")
        .bind(tenant).bind(plan).bind(&subscription_id).execute(tenant_work.conn()).await.unwrap();
    sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,'canceled',$2,now())")
        .bind(tenant).bind(first_period).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();
    let sender = ReminderRecorder {
        calls: std::sync::Mutex::new(Vec::new()),
        fail_once_for: String::new(),
        failed: std::sync::atomic::AtomicBool::new(false),
    };

    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant),
        )
        .await
        .unwrap()
    );
    assert!(sender.calls.lock().unwrap().is_empty());

    let second_period = first_period + chrono::Duration::seconds(1);
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE tenant_subscriptions SET paddle_status='canceled' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(tenant_work.conn())
        .await
        .unwrap();
    sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,'canceled',$2,now())")
        .bind(tenant).bind(second_period).execute(tenant_work.conn()).await.unwrap();
    tenant_work.commit().await.unwrap();

    assert!(
        billing::infrastructure::events::deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant),
        )
        .await
        .unwrap()
    );
    assert_eq!(sender.calls.lock().unwrap().len(), 1);
}
