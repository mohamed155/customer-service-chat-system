#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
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
    AppState {
        config: Arc::new(test_config()),
        db: pool.clone(),
        cache: Arc::new(cache::Cache::new("redis://127.0.0.1:6379").unwrap()),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(45)),
        ai: ai::AiService::from_config(pool, &test_config()).unwrap(),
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
            if require_db_tests() {
                panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            }
            eprintln!("skipping conversations live tests: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping conversations live tests: DATABASE_URL is unreachable");
        return None;
    }
    Some(pool)
}

async fn setup(_pool: &sqlx::PgPool) {
    db::testing::migrate().await;
    sqlx::query(
        "TRUNCATE TABLE messages, customer_channel_identifiers, customers, conversations, \
         outbox_events, audit_chain_links, audit_chain_heads, audit_logs, tenant_invitations, tenant_memberships, tenants, users \
         RESTART IDENTITY CASCADE",
    )
    .execute(&db::testing::owner_pool())
    .await
    .expect("failed to reset conversation test tables");
}

async fn send(pool: sqlx::PgPool, request: Request<Body>) -> Response {
    router::app_with_test_routes(app_state(pool))
        .oneshot(request)
        .await
        .expect("request should complete")
}

fn authenticated_request(uri: &str, user_id: Uuid, tenant_id: Uuid) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .method(Method::GET)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string())
        .body(Body::empty())
        .unwrap()
}

async fn body_json(response: Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn assert_error_has_request_id(headers: &HeaderMap, body: &serde_json::Value) {
    let request_id_header = headers
        .get("X-Request-Id")
        .and_then(|v| v.to_str().ok())
        .expect("X-Request-Id header must be present");
    let request_id_body = body["error"]["request_id"]
        .as_str()
        .expect("error body must contain request_id");
    assert!(
        !request_id_header.is_empty(),
        "X-Request-Id header must be non-empty"
    );
    assert!(
        !request_id_body.is_empty(),
        "body error.request_id must be non-empty"
    );
    assert_eq!(
        request_id_header, request_id_body,
        "body error.request_id must match X-Request-Id header"
    );
}

async fn send_get(pool: &sqlx::PgPool, user_id: Uuid, tenant_id: Uuid, uri: &str) -> Response {
    send(pool.clone(), authenticated_request(uri, user_id, tenant_id)).await
}

// ---------------------------------------------------------------------------
// Seed helpers
// ---------------------------------------------------------------------------

async fn seed_tenant(pool: &sqlx::PgPool, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind(name)
        .bind(format!("conv-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_user(pool: &sqlx::PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (email, display_name) VALUES ($1, $2) RETURNING id")
        .bind(email)
        .bind("Conversations Test User")
        .fetch_one(pool)
        .await
        .unwrap()
}

struct SeededMembership {
    user_id: Uuid,
    membership_id: Uuid,
}

async fn seed_admin(pool: &sqlx::PgPool, tenant_id: Uuid, email: &str) -> SeededMembership {
    let user_id = seed_user(pool, email).await;
    let membership_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role, status) \
         VALUES ($1, $2, 'admin', 'active') RETURNING id",
    )
    .bind(tenant_id)
    .bind(user_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    SeededMembership {
        user_id,
        membership_id,
    }
}

async fn seed_member(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    email: &str,
    role: &str,
) -> SeededMembership {
    let user_id = seed_user(pool, email).await;
    let membership_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role, status) \
         VALUES ($1, $2, $3, 'active') RETURNING id",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    SeededMembership {
        user_id,
        membership_id,
    }
}

async fn seed_customer(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    name: &str,
    email: Option<&str>,
    phone: Option<&str>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name, email, phone) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(tenant_id)
    .bind(name)
    .bind(email)
    .bind(phone)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_conversation(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    customer_id: Uuid,
    channel: &str,
    status: &str,
    assigned_membership_id: Option<Uuid>,
    last_activity_at: DateTime<Utc>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, \
         assigned_membership_id, last_activity_at) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(channel)
    .bind(status)
    .bind(assigned_membership_id)
    .bind(last_activity_at)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

fn encode_query(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                format!("{}", byte as char).into_bytes()
            }
            _ => format!("%{byte:02X}").into_bytes(),
        })
        .map(char::from)
        .collect()
}

fn encode_cursor(cursor: &str) -> String {
    encode_query(cursor)
}

fn item_ids(body: &serde_json::Value) -> Vec<Uuid> {
    body["data"]
        .as_array()
        .expect("list data array")
        .iter()
        .map(|item| Uuid::parse_str(item["id"].as_str().expect("conversation id")).unwrap())
        .collect()
}

fn conversation_statuses(body: &serde_json::Value) -> Vec<String> {
    body["data"]
        .as_array()
        .expect("list data array")
        .iter()
        .map(|item| {
            item["status"]
                .as_str()
                .expect("conversation status")
                .to_owned()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Inbox list helpers
// ---------------------------------------------------------------------------

async fn get_inbox_list(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    tenant_id: Uuid,
    query: &str,
) -> Response {
    send_get(
        pool,
        user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations?{query}"),
    )
    .await
}

async fn collect_pages(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    tenant_id: Uuid,
    extra_params: &[(&str, &str)],
) -> Vec<Uuid> {
    let mut cursor: Option<String> = None;
    let mut ids = Vec::new();
    loop {
        let mut params = vec!["limit=2".to_string()];
        for (key, value) in extra_params {
            params.push(format!("{}={}", encode_query(key), encode_query(value)));
        }
        if let Some(c) = cursor.take() {
            params.push(format!("cursor={}", encode_cursor(&c)));
        }
        let response = get_inbox_list(pool, user_id, tenant_id, &params.join("&")).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "inbox page should return 200"
        );
        let body = body_json(response).await;
        ids.extend(item_ids(&body));
        if !body["pagination"]["has_more"].as_bool().unwrap() {
            assert!(
                body["pagination"]["next_cursor"].is_null(),
                "next_cursor must be null when has_more is false"
            );
            break;
        }
        cursor = Some(
            body["pagination"]["next_cursor"]
                .as_str()
                .expect("next cursor when has_more")
                .to_owned(),
        );
    }
    ids
}

// ---------------------------------------------------------------------------
// User Story 1 — Inbox List
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn default_view_shows_only_open_conversations() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Default Open Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "default-open@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Default Open Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(10);
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        base + chrono::Duration::minutes(0),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "whatsapp",
        "open",
        None,
        base + chrono::Duration::minutes(10),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "pending",
        None,
        base + chrono::Duration::minutes(20),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "telegram",
        "resolved",
        None,
        base + chrono::Duration::minutes(30),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "closed",
        None,
        base + chrono::Duration::minutes(40),
    )
    .await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "").await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "inbox list must return 200 (Q2 default view)"
    );
    let body = body_json(response).await;
    let statuses = conversation_statuses(&body);
    assert_eq!(
        statuses,
        vec!["open"; 2],
        "default inbox must show only open conversations, got {statuses:?}"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn status_all_returns_every_status() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Status All Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "status-all@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Status All Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(5);
    for (i, status) in ["open", "pending", "resolved", "closed"].iter().enumerate() {
        seed_conversation(
            &pool,
            tenant_id,
            customer_id,
            "web_chat",
            status,
            None,
            base + chrono::Duration::minutes(i as i64 * 10),
        )
        .await;
    }

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "status=all").await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "status=all must return 200"
    );
    let body = body_json(response).await;
    let statuses = conversation_statuses(&body);
    assert_eq!(statuses.len(), 4, "status=all must return all 4 statuses");
    for s in ["open", "pending", "resolved", "closed"] {
        assert!(
            statuses.contains(&s.to_owned()),
            "status=all must include {s}, got {statuses:?}"
        );
    }
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn status_filter_returns_only_matching_status() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Status Filter Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "status-filter@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Status Filter Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(3);
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        base + chrono::Duration::minutes(0),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "pending",
        None,
        base + chrono::Duration::minutes(10),
    )
    .await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "status=pending").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let statuses = conversation_statuses(&body);
    assert_eq!(statuses, vec!["pending"], "only pending conversations");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn assignee_me_filter_returns_only_assigned_to_current_user() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Assignee Me Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "assignee-me@example.com").await;
    let other = seed_member(&pool, tenant_id, "other-agent@example.com", "agent").await;
    let customer_id = seed_customer(&pool, tenant_id, "Assignee Me Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(2);
    let my_conv = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        base + chrono::Duration::minutes(10),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "open",
        Some(other.membership_id),
        base + chrono::Duration::minutes(0),
    )
    .await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "assignee=me").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let ids = item_ids(&body);
    assert_eq!(
        ids,
        vec![my_conv],
        "assignee=me must return only conversations assigned to the current user"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn assignee_unassigned_returns_only_unassigned_conversations() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Assignee Unassigned Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "assignee-unassigned@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Unassigned Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(2);
    let unassigned = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        base + chrono::Duration::minutes(10),
    )
    .await;
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "open",
        Some(admin.membership_id),
        base + chrono::Duration::minutes(0),
    )
    .await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "assignee=unassigned").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let ids = item_ids(&body);
    assert_eq!(
        ids,
        vec![unassigned],
        "assignee=unassigned must return only conversations with no assignee"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn assignee_uuid_filter_returns_conversations_for_that_membership() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Assignee UUID Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "assignee-uuid@example.com").await;
    let other = seed_member(&pool, tenant_id, "target-agent@example.com", "agent").await;
    let customer_id = seed_customer(&pool, tenant_id, "UUID Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(2);
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        base + chrono::Duration::minutes(10),
    )
    .await;
    let target = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "open",
        Some(other.membership_id),
        base + chrono::Duration::minutes(0),
    )
    .await;

    let response = get_inbox_list(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("assignee={}", other.membership_id),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let ids = item_ids(&body);
    assert_eq!(
        ids,
        vec![target],
        "assignee=<uuid> must return only conversations for that membership"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn channel_filter_returns_only_conversations_on_that_channel() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Channel Filter Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "channel-filter@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Channel Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(2);
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        base + chrono::Duration::minutes(10),
    )
    .await;
    let email_conv = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "open",
        None,
        base + chrono::Duration::minutes(0),
    )
    .await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "channel=email").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let ids = item_ids(&body);
    assert_eq!(
        ids,
        vec![email_conv],
        "channel=email must return only email conversations"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn combined_filters_narrow_results_correctly() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Combined Filter Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "combined-filter@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Combined Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(4);
    // open + web_chat + unassigned
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        base + chrono::Duration::minutes(30),
    )
    .await;
    // pending + email + assigned to admin
    let target = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "pending",
        Some(admin.membership_id),
        base + chrono::Duration::minutes(20),
    )
    .await;
    // pending + web_chat + unassigned
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "pending",
        None,
        base + chrono::Duration::minutes(10),
    )
    .await;
    // pending + email + unassigned
    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "pending",
        None,
        base + chrono::Duration::minutes(0),
    )
    .await;

    let q = format!(
        "status=pending&channel=email&assignee={}",
        admin.membership_id
    );
    let response = get_inbox_list(&pool, admin.user_id, tenant_id, &q).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let ids = item_ids(&body);
    assert_eq!(
        ids,
        vec![target],
        "combined filters must narrow to one result, got {ids:?}"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn unknown_status_value_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Unknown Status Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "unknown-status@example.com").await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "status=invalid_status").await;
    let status = response.status();
    let headers = response.headers().clone();
    let body = body_json(response).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown status must yield 422"
    );
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_error_has_request_id(&headers, &body).await;
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn unknown_channel_value_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Unknown Channel Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "unknown-channel@example.com").await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "channel=signal").await;
    let status = response.status();
    let headers = response.headers().clone();
    let body = body_json(response).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown channel must yield 422"
    );
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_error_has_request_id(&headers, &body).await;
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn unknown_assignee_value_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Unknown Assignee Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "unknown-assignee@example.com").await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "assignee=unknown").await;
    let status = response.status();
    let headers = response.headers().clone();
    let body = body_json(response).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown assignee value must yield 422"
    );
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_error_has_request_id(&headers, &body).await;
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn keyset_pagination_has_more_and_no_duplicates() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Pagination Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "pagination@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Pagination Customer", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(5);
    let mut seeded = Vec::new();
    for i in 0..5 {
        let id = seed_conversation(
            &pool,
            tenant_id,
            customer_id,
            "web_chat",
            "open",
            None,
            base + chrono::Duration::minutes(i as i64 * 10),
        )
        .await;
        seeded.push(id);
    }
    // Newest last (largest last_activity_at) appears first.
    seeded.reverse();

    let all_ids = collect_pages(&pool, admin.user_id, tenant_id, &[]).await;
    assert_eq!(
        all_ids, seeded,
        "keyset pagination must return all items in order without duplicates"
    );
    let unique: std::collections::HashSet<Uuid> = all_ids.iter().copied().collect();
    assert_eq!(
        unique.len(),
        all_ids.len(),
        "no duplicate ids across pagination pages"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn empty_filter_match_returns_data_array_empty() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Empty Filter Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "empty-filter@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Empty Filter Customer", None, None).await;

    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(1),
    )
    .await;

    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "channel=email").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(
        body["data"],
        serde_json::json!([]),
        "no match must return empty data array"
    );
    assert!(
        !body["pagination"]["has_more"]
            .as_bool()
            .expect("has_more present"),
        "has_more must be false when no items match"
    );
    assert!(
        body["pagination"]["next_cursor"].is_null(),
        "next_cursor must be null when no items match"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn per_tenant_isolation_list_and_pagination() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Isolation A").await;
    let tenant_b = seed_tenant(&pool, "Isolation B").await;
    let admin_a = seed_admin(&pool, tenant_a, "isolation-a@example.com").await;
    let admin_b = seed_admin(&pool, tenant_b, "isolation-b@example.com").await;
    let customer_a = seed_customer(&pool, tenant_a, "Customer A", None, None).await;
    let customer_b = seed_customer(&pool, tenant_b, "Customer B", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(3);
    let mut a_ids = Vec::new();
    let mut b_ids = Vec::new();
    for i in 0..3 {
        a_ids.push(
            seed_conversation(
                &pool,
                tenant_a,
                customer_a,
                "web_chat",
                "open",
                None,
                base + chrono::Duration::minutes(i as i64 * 10),
            )
            .await,
        );
        b_ids.push(
            seed_conversation(
                &pool,
                tenant_b,
                customer_b,
                "email",
                "pending",
                None,
                base + chrono::Duration::minutes(i as i64 * 10),
            )
            .await,
        );
    }

    // Tenant A sees only A's conversations in both the list and pagination.
    let a_observed: std::collections::HashSet<Uuid> =
        collect_pages(&pool, admin_a.user_id, tenant_a, &[])
            .await
            .into_iter()
            .collect();
    assert_eq!(
        a_observed,
        a_ids.iter().copied().collect(),
        "tenant A must see all its conversations"
    );
    assert!(
        b_ids.iter().all(|id| !a_observed.contains(id)),
        "tenant A must never see tenant B's conversations"
    );

    // Tenant B sees only B's conversations. B's are `pending` and the inbox
    // default view is open-only, so ask for every status.
    let b_observed: std::collections::HashSet<Uuid> =
        collect_pages(&pool, admin_b.user_id, tenant_b, &[("status", "all")])
            .await
            .into_iter()
            .collect();
    assert_eq!(
        b_observed,
        b_ids.iter().copied().collect(),
        "tenant B must see all its conversations"
    );
    assert!(
        a_ids.iter().all(|id| !b_observed.contains(id)),
        "tenant B must never see tenant A's conversations"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn per_tenant_isolation_status_count_respects_boundaries() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Isolation Count A").await;
    let tenant_b = seed_tenant(&pool, "Isolation Count B").await;
    let admin_a = seed_admin(&pool, tenant_a, "count-isolation-a@example.com").await;
    let admin_b = seed_admin(&pool, tenant_b, "count-isolation-b@example.com").await;
    let customer_a = seed_customer(&pool, tenant_a, "Count A", None, None).await;

    // Only tenant A has conversations.
    seed_conversation(
        &pool,
        tenant_a,
        customer_a,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(1),
    )
    .await;

    // Tenant A sees the conversation.
    let a_body = body_json(get_inbox_list(&pool, admin_a.user_id, tenant_a, "").await).await;
    assert_eq!(
        a_body["data"].as_array().unwrap().len(),
        1,
        "tenant A must see its conversation"
    );

    // Tenant B sees nothing.
    let b_body =
        body_json(get_inbox_list(&pool, admin_b.user_id, tenant_b, "status=all").await).await;
    assert_eq!(
        b_body["data"].as_array().unwrap().len(),
        0,
        "tenant B must see zero conversations"
    );
}

// ---------------------------------------------------------------------------
// Inbox response shape validation
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn inbox_item_shape_includes_expected_fields() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Shape Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "shape@example.com").await;
    let customer_id = seed_customer(
        &pool,
        tenant_id,
        "Shape Customer",
        Some("shape@test.com"),
        None,
    )
    .await;

    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now() - chrono::Duration::hours(1),
    )
    .await;

    let body = body_json(get_inbox_list(&pool, admin.user_id, tenant_id, "").await).await;
    let item = &body["data"][0];
    assert!(item["id"].is_string(), "id must be a string");
    assert!(
        item["customer"]["id"].is_string(),
        "customer.id must be a string"
    );
    assert!(
        item["customer"]["display_name"].is_string(),
        "customer.display_name must be a string"
    );
    assert!(item["channel"].is_string(), "channel must be a string");
    assert!(item["status"].is_string(), "status must be a string");
    assert!(item["assignee"].is_object(), "assignee must be an object");
    assert!(
        item["assignee"]["membership_id"].is_string(),
        "assignee.membership_id must be a string"
    );
    assert!(
        item["assignee"]["display_name"].is_string(),
        "assignee.display_name must be a string"
    );
    assert!(
        item["assignee"]["active"].is_boolean(),
        "assignee.active must be a boolean"
    );
    assert!(
        item["last_activity_at"].is_string(),
        "last_activity_at must be a string"
    );
    assert!(
        item["created_at"].is_string(),
        "created_at must be a string"
    );
    // last_message is optional — may be null when no messages exist.
    assert!(
        item["last_message"].is_null() || item["last_message"].is_object(),
        "last_message must be null or an object"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn inbox_item_assignee_is_null_when_unassigned() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Null Assignee Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "null-assignee@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Null Assignee Customer", None, None).await;

    seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(1),
    )
    .await;

    let body = body_json(get_inbox_list(&pool, admin.user_id, tenant_id, "").await).await;
    assert!(
        body["data"][0]["assignee"].is_null(),
        "assignee must be null when conversation is unassigned"
    );
}

// ---------------------------------------------------------------------------
// Extended seed / request helpers (US2–US5)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn seed_message(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    conversation_id: Uuid,
    kind: &str,
    sender_membership_id: Option<Uuid>,
    logged_by_membership_id: Option<Uuid>,
    body: &str,
    created_at: chrono::DateTime<chrono::Utc>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO messages (tenant_id, conversation_id, kind, \
         sender_membership_id, logged_by_membership_id, body, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(kind)
    .bind(sender_membership_id)
    .bind(logged_by_membership_id)
    .bind(body)
    .bind(created_at)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_viewer(pool: &sqlx::PgPool, tenant_id: Uuid, email: &str) -> Uuid {
    let user_id = seed_user(pool, email).await;
    sqlx::query(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role, status) \
         VALUES ($1, $2, 'viewer', 'active')",
    )
    .bind(tenant_id)
    .bind(user_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    user_id
}

async fn seed_inactive_member(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    email: &str,
    role: &str,
) -> SeededMembership {
    let user_id = seed_user(pool, email).await;
    let membership_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role, status) \
         VALUES ($1, $2, $3, 'disabled') RETURNING id",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    SeededMembership {
        user_id,
        membership_id,
    }
}

fn json_post(uri: &str, user_id: Uuid, tenant_id: Uuid, body: serde_json::Value) -> Request<Body> {
    let bytes = serde_json::to_vec(&body).unwrap();
    Request::builder()
        .uri(uri)
        .method(Method::POST)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(bytes))
        .unwrap()
}

fn json_patch(uri: &str, user_id: Uuid, tenant_id: Uuid, body: serde_json::Value) -> Request<Body> {
    let mut body = body;
    if let Some(object) = body.as_object_mut() {
        object.entry("version").or_insert(serde_json::json!(1));
    }
    let bytes = serde_json::to_vec(&body).unwrap();
    Request::builder()
        .uri(uri)
        .method(Method::PATCH)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(bytes))
        .unwrap()
}

fn json_patch_without_version(
    uri: &str,
    user_id: Uuid,
    tenant_id: Uuid,
    body: serde_json::Value,
) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .method(Method::PATCH)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

async fn fetch_audit_count(_pool: &sqlx::PgPool, action: &str, resource_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_logs \
         WHERE action = $1 AND resource_id = $2",
    )
    .bind(action)
    .bind(resource_id.to_string())
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

fn message_ids(body: &serde_json::Value) -> Vec<Uuid> {
    body["data"]
        .as_array()
        .expect("timeline data array")
        .iter()
        .map(|item| Uuid::parse_str(item["id"].as_str().expect("message id")).unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// User Story 2 — Read a Conversation Timeline
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn detail_returns_conversation_and_participants() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Detail Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "detail@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Detail Customer", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now() - chrono::Duration::hours(1),
    )
    .await;
    seed_message(
        &pool,
        tenant_id,
        conv_id,
        "reply",
        Some(admin.membership_id),
        None,
        "Hello",
        Utc::now() - chrono::Duration::minutes(30),
    )
    .await;

    let response = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations/{conv_id}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let data = &body["data"];

    assert_eq!(data["legal_hold"], false);
    assert!(data["legal_hold_since"].is_null());

    assert_eq!(data["id"].as_str().unwrap(), conv_id.to_string());
    assert_eq!(
        data["customer"]["id"].as_str().unwrap(),
        customer_id.to_string()
    );
    assert_eq!(
        data["customer"]["display_name"].as_str().unwrap(),
        "Detail Customer"
    );
    assert_eq!(data["channel"].as_str().unwrap(), "web_chat");
    assert_eq!(data["version"], 1, "new conversation version starts at one");
    assert_eq!(data["status"].as_str().unwrap(), "open");
    assert_eq!(
        data["assignee"]["membership_id"].as_str().unwrap(),
        admin.membership_id.to_string()
    );

    let participants = data["participants"].as_array().expect("participants array");
    assert!(
        !participants.is_empty(),
        "participants must have at least the customer"
    );
    let customer_participant = participants
        .iter()
        .find(|p| p["id"].as_str() == Some(&customer_id.to_string()));
    assert!(
        customer_participant.is_some(),
        "participants must include the customer"
    );
    assert!(data["created_at"].is_string());
    assert!(data["last_activity_at"].is_string());

    sqlx::query(
        "UPDATE conversations SET legal_hold_at = now(),
             legal_hold_by_membership_id = $3, legal_hold_reason = 'read regression test'
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conv_id)
    .bind(admin.membership_id)
    .execute(&db::testing::seed_pool())
    .await
    .expect("seed legal hold");
    let held = body_json(
        send_get(
            &pool,
            admin.user_id,
            tenant_id,
            &format!("/api/v1/tenant/conversations/{conv_id}"),
        )
        .await,
    )
    .await;
    assert_eq!(held["data"]["legal_hold"], true);
    assert!(held["data"]["legal_hold_since"].is_string());
    assert!(held["data"].get("legal_hold_reason").is_none());
    assert!(held["data"].get("legal_hold_by_membership_id").is_none());
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn timeline_returns_messages_in_desc_order_paginated() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Timeline Order Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "timeline-order@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Timeline Customer", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(2),
    )
    .await;

    let base = Utc::now() - chrono::Duration::hours(1);
    let mut msg_ids = Vec::new();
    for i in 0..5 {
        let id = seed_message(
            &pool,
            tenant_id,
            conv_id,
            "reply",
            Some(admin.membership_id),
            None,
            &format!("Message {i}"),
            base + chrono::Duration::minutes(i as i64 * 10),
        )
        .await;
        msg_ids.push(id);
    }
    msg_ids.reverse(); // newest first

    // Collect all pages with limit=2
    let mut cursor: Option<String> = None;
    let mut collected = Vec::new();
    loop {
        let mut uri = format!("/api/v1/tenant/conversations/{conv_id}/messages?limit=2");
        if let Some(ref c) = cursor {
            uri.push_str(&format!("&cursor={}", encode_cursor(c)));
        }
        let response = send_get(&pool, admin.user_id, tenant_id, &uri).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        collected.extend(message_ids(&body));
        if !body["pagination"]["has_more"].as_bool().unwrap() {
            assert!(
                body["pagination"]["next_cursor"].is_null(),
                "next_cursor must be null when has_more is false"
            );
            break;
        }
        cursor = Some(
            body["pagination"]["next_cursor"]
                .as_str()
                .expect("next cursor")
                .to_owned(),
        );
    }

    assert_eq!(
        collected, msg_ids,
        "timeline must return messages in created_at DESC order without duplicates"
    );
    let unique: std::collections::HashSet<Uuid> = collected.iter().copied().collect();
    assert_eq!(
        unique.len(),
        collected.len(),
        "no duplicate messages across pages"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn timeline_tie_broken_by_seq() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Tiebreak Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "tiebreak@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Tiebreak Customer", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(1),
    )
    .await;

    let same_time = Utc::now() - chrono::Duration::minutes(30);
    let mut msg_ids = Vec::new();
    for i in 0..4 {
        let id = seed_message(
            &pool,
            tenant_id,
            conv_id,
            "reply",
            Some(admin.membership_id),
            None,
            &format!("Same time msg {i}"),
            same_time,
        )
        .await;
        msg_ids.push(id);
    }
    // seq is identity — later inserts have higher seq, so newest seq first
    msg_ids.reverse();

    let response = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations/{conv_id}/messages?limit=10"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let ids = message_ids(&body);
    assert_eq!(
        ids, msg_ids,
        "same-created_at messages must be tie-broken by seq DESC"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn load_older_never_reorders_or_duplicates() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Load Older Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "load-older@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Load Older Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(3),
    )
    .await;

    let base = Utc::now() - chrono::Duration::hours(2);
    for i in 0..8 {
        seed_message(
            &pool,
            tenant_id,
            conv_id,
            "reply",
            Some(admin.membership_id),
            None,
            &format!("Msg {i}"),
            base + chrono::Duration::minutes(i as i64 * 10),
        )
        .await;
    }

    // First page: newest 3
    let response = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations/{conv_id}/messages?limit=3"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page1 = body_json(response).await;
    let page1_ids: std::collections::HashSet<Uuid> = message_ids(&page1).into_iter().collect();
    let cursor = page1["pagination"]["next_cursor"]
        .as_str()
        .map(|c| c.to_owned());

    // Second page: load older
    if let Some(c) = cursor {
        let response2 = send_get(
            &pool,
            admin.user_id,
            tenant_id,
            &format!(
                "/api/v1/tenant/conversations/{conv_id}/messages?limit=3&cursor={}",
                encode_cursor(&c)
            ),
        )
        .await;
        assert_eq!(response2.status(), StatusCode::OK);
        let page2 = body_json(response2).await;
        let page2_ids: std::collections::HashSet<Uuid> = message_ids(&page2).into_iter().collect();

        // No overlap
        assert!(
            page1_ids.is_disjoint(&page2_ids),
            "load-older must not return messages already seen"
        );
    }
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn empty_timeline_shows_empty_list() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Empty Timeline Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "empty-timeline@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Empty Timeline Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let response = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(
        body["data"],
        serde_json::json!([]),
        "conversation with no messages must return empty data array"
    );
    assert!(!body["pagination"]["has_more"].as_bool().unwrap());
    assert!(body["pagination"]["next_cursor"].is_null());
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn cross_tenant_detail_timeline_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Cross Detail A").await;
    let tenant_b = seed_tenant(&pool, "Cross Detail B").await;
    let admin_b = seed_admin(&pool, tenant_b, "cross-detail-b@example.com").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cross Detail Cust A", None, None).await;
    let conv_a = seed_conversation(
        &pool,
        tenant_a,
        customer_a,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    // Detail — tenant B requests tenant A's conversation
    let detail_resp = send_get(
        &pool,
        admin_b.user_id,
        tenant_b,
        &format!("/api/v1/tenant/conversations/{conv_a}"),
    )
    .await;
    assert_eq!(
        detail_resp.status(),
        StatusCode::NOT_FOUND,
        "cross-tenant detail must return 404"
    );
    let detail_headers = detail_resp.headers().clone();
    let detail_body = body_json(detail_resp).await;
    assert_eq!(detail_body["error"]["code"], "not_found");
    assert_error_has_request_id(&detail_headers, &detail_body).await;

    // Timeline — tenant B requests tenant A's conversation messages
    let tl_resp = send_get(
        &pool,
        admin_b.user_id,
        tenant_b,
        &format!("/api/v1/tenant/conversations/{conv_a}/messages"),
    )
    .await;
    assert_eq!(
        tl_resp.status(),
        StatusCode::NOT_FOUND,
        "cross-tenant timeline must return 404"
    );
    let tl_headers = tl_resp.headers().clone();
    let tl_body = body_json(tl_resp).await;
    assert_eq!(tl_body["error"]["code"], "not_found");
    assert_error_has_request_id(&tl_headers, &tl_body).await;
}

// ---------------------------------------------------------------------------
// User Story 3 — Reply and Leave Internal Notes
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn reply_message_appended_correctly() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Reply Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "reply@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Reply Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({
        "kind": "reply",
        "body": "I am looking into this for you."
    });
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "reply should succeed with 200"
    );
    let body = body_json(response).await;

    let msg = &body["data"]["message"];
    assert_eq!(msg["kind"].as_str().unwrap(), "reply");
    assert_eq!(
        msg["body"].as_str().unwrap(),
        "I am looking into this for you."
    );
    assert_eq!(
        msg["sender"]["membership_id"].as_str().unwrap(),
        admin.membership_id.to_string()
    );
    assert!(msg["sender"]["display_name"].is_string());
    assert!(msg["created_at"].is_string());
    assert!(msg["id"].is_string());
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn note_message_appended_correctly() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Note Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "note@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Note Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "email",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({
        "kind": "note",
        "body": "Internal: customer mentioned billing issue."
    });
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let msg = &body["data"]["message"];
    assert_eq!(msg["kind"].as_str().unwrap(), "note");
    assert_eq!(
        msg["body"].as_str().unwrap(),
        "Internal: customer mentioned billing issue."
    );
    assert_eq!(
        msg["sender"]["membership_id"].as_str().unwrap(),
        admin.membership_id.to_string()
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn logged_customer_message_appended_correctly() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Logged Customer Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "logged-customer@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Logged Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "whatsapp",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({
        "kind": "customer",
        "body": "I need help with my order.",
        "logged_by_membership_id": admin.membership_id,
    });
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let msg = &body["data"]["message"];
    assert_eq!(msg["kind"].as_str().unwrap(), "customer");
    assert_eq!(msg["body"].as_str().unwrap(), "I need help with my order.");
    assert!(
        msg["logged_by"].is_object(),
        "logged-by actor must be present for customer-kind messages"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn last_activity_at_bumps_on_message() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Bump Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "bump@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Bump Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(2),
    )
    .await;

    let orig_activity: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT last_activity_at FROM conversations WHERE id = $1")
            .bind(conv_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();

    tokio::time::sleep(Duration::from_millis(10)).await;

    let payload = serde_json::json!({"kind": "reply", "body": "Bump!"});
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let new_activity: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT last_activity_at FROM conversations WHERE id = $1")
            .bind(conv_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert!(
        new_activity > orig_activity,
        "last_activity_at must be bumped after a new message"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn empty_whitespace_body_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Empty Body Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "empty-body@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Empty Body Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    for (label, body_val) in [("empty string", ""), ("whitespace", "   ")] {
        let payload = serde_json::json!({"kind": "reply", "body": body_val});
        let response = send(
            pool.clone(),
            json_post(
                &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
                admin.user_id,
                tenant_id,
                payload,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label} body should yield 422"
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "validation_failed");
        let details = body["error"]["details"].as_array().expect("details array");
        assert!(
            details.iter().any(|d| d["field"] == "body"),
            "{label} should report body field, got {details:?}"
        );
    }
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn over_10000_char_body_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Long Body Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "long-body@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Long Body Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let long_body = "x".repeat(10_001);
    let payload = serde_json::json!({"kind": "reply", "body": long_body});
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "body > 10,000 chars should yield 422"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"].as_array().expect("details array");
    assert!(
        details.iter().any(|d| d["field"] == "body"),
        "should report body field, got {details:?}"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn reply_on_resolved_reopens_and_audits() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Reopen Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "reopen@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Reopen Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "resolved",
        Some(admin.membership_id),
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"kind": "reply", "body": "Following up."});
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;

    // Response includes the updated conversation status
    assert_eq!(
        body["data"]["conversation"]["status"].as_str().unwrap(),
        "open",
        "reply on resolved conversation must auto-reopen to open"
    );
    assert!(body["data"]["conversation"]["version"].as_i64().unwrap() > 1);

    // Verify the DB row was updated
    let db_status: String = sqlx::query_scalar("SELECT status FROM conversations WHERE id = $1")
        .bind(conv_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert_eq!(db_status, "open", "DB row must reflect open status");

    // Audit row written
    let audit_count = fetch_audit_count(&pool, "conversation.status_changed", conv_id).await;
    assert_eq!(
        audit_count, 1,
        "status_changed audit must be written on auto-reopen"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn aggregate_versions_start_at_one_and_increment_for_every_update() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Aggregate Version Tenant").await;
    let customer_id = seed_customer(&pool, tenant_id, "Version Customer", None, None).await;
    let conversation_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let customer_version: i64 = sqlx::query_scalar("SELECT version FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    let conversation_version: i64 =
        sqlx::query_scalar("SELECT version FROM conversations WHERE id = $1")
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(customer_version, 1);
    assert_eq!(conversation_version, 1);

    for expected in 2..=4 {
        let version: i64 = sqlx::query_scalar(
            "UPDATE customers SET display_name = display_name WHERE id = $1 RETURNING version",
        )
        .bind(customer_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
        assert_eq!(version, expected);
    }

    for expected in 2..=6 {
        let version: i64 = match expected {
            2 => sqlx::query_scalar(
                "UPDATE conversations SET status = status WHERE id = $1 RETURNING version",
            )
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap(),
            3 => sqlx::query_scalar(
                "UPDATE conversations SET assigned_membership_id = NULL WHERE id = $1 RETURNING version",
            )
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap(),
            4 => sqlx::query_scalar(
                "UPDATE conversations SET escalated_at = NULL WHERE id = $1 RETURNING version",
            )
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap(),
            5 => sqlx::query_scalar(
                "UPDATE conversations SET ai_handling = ai_handling WHERE id = $1 RETURNING version",
            )
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap(),
            _ => sqlx::query_scalar(
                "UPDATE conversations SET last_activity_at = last_activity_at WHERE id = $1 RETURNING version",
            )
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap(),
        };
        assert_eq!(version, expected);
    }
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn reply_waiting_behind_resolve_reopens_the_newly_resolved_conversation() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Resolve Reply Race Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "resolve-reply-race@example.com").await;
    let customer_id =
        seed_customer(&pool, tenant_id, "Resolve Reply Race Customer", None, None).await;
    let conversation_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now(),
    )
    .await;

    let mut resolver = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let locked_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM conversations WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_one(resolver.conn())
    .await
    .unwrap();
    assert_eq!(locked_id, conversation_id);
    let resolver_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(resolver.conn())
        .await
        .unwrap();

    let reply_pool = pool.clone();
    let reply_user_id = admin.user_id;
    let reply = tokio::spawn(async move {
        send(
            reply_pool,
            json_post(
                &format!("/api/v1/tenant/conversations/{conversation_id}/messages"),
                reply_user_id,
                tenant_id,
                serde_json::json!({"kind": "reply", "body": "After resolve"}),
            ),
        )
        .await
    });
    let seed = db::testing::seed_pool();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                    SELECT 1 FROM pg_stat_activity
                    WHERE $1 = ANY(pg_blocking_pids(pid))
                )",
            )
            .bind(resolver_pid)
            .fetch_one(&seed)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reply request should block on the locked conversation row");

    let updated = sqlx::query(
        "UPDATE conversations SET status = 'resolved' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .execute(resolver.conn())
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    resolver.commit().await.unwrap();

    let response = reply.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["conversation"]["status"], "open");
    let response_version = body["data"]["conversation"]["version"].as_i64().unwrap();
    let (status, db_version): (String, i64) =
        sqlx::query_as("SELECT status, version FROM conversations WHERE id = $1")
            .bind(conversation_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(status, "open");
    assert_eq!(response_version, db_version);
    assert!(
        db_version >= 2,
        "the serialized resolve and reply must advance the version"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn note_never_changes_status() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Note No Reopen Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "note-no-reopen@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Note No Reopen Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "closed",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"kind": "note", "body": "Internal note on closed."});
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // Status must remain closed
    let db_status: String = sqlx::query_scalar("SELECT status FROM conversations WHERE id = $1")
        .bind(conv_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert_eq!(
        db_status, "closed",
        "note must not change conversation status"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn viewer_403_for_message_post() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Viewer Msg Tenant").await;
    let viewer_id = seed_viewer(&pool, tenant_id, "viewer-msg@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Viewer Msg Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"kind": "reply", "body": "Should be blocked."});
    let response = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conv_id}/messages"),
            viewer_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "viewer must receive 403 on message post"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn cross_tenant_message_post_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Cross Msg A").await;
    let tenant_b = seed_tenant(&pool, "Cross Msg B").await;
    let admin_b = seed_admin(&pool, tenant_b, "cross-msg-b@example.com").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cross Msg Cust A", None, None).await;
    let conv_a = seed_conversation(
        &pool,
        tenant_a,
        customer_a,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    for kind in ["reply", "note", "customer"] {
        let payload = serde_json::json!({"kind": kind, "body": "Cross tenant test"});
        let response = send(
            pool.clone(),
            json_post(
                &format!("/api/v1/tenant/conversations/{conv_a}/messages"),
                admin_b.user_id,
                tenant_b,
                payload,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "cross-tenant {kind} post must return 404"
        );
        let body = body_json(response).await;
        assert_eq!(
            body["error"]["code"], "not_found",
            "cross-tenant {kind} post error code"
        );
    }
}

// ---------------------------------------------------------------------------
// User Story 4 — Manage Status and Assignment
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn patch_status_any_to_any() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Patch Status Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "patch-status@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Patch Status Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let mut version = 1;
    for status in ["pending", "resolved", "closed", "open"] {
        let payload = serde_json::json!({"status": status, "version": version});
        let response = send(
            pool.clone(),
            json_patch(
                &format!("/api/v1/tenant/conversations/{conv_id}"),
                admin.user_id,
                tenant_id,
                payload,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "PATCH status to {status} should succeed"
        );
        let body = body_json(response).await;
        version = body["data"]["version"].as_i64().unwrap();
        assert_eq!(
            body["data"]["status"].as_str().unwrap(),
            status,
            "response status must be {status}"
        );

        let db_status: String =
            sqlx::query_scalar("SELECT status FROM conversations WHERE id = $1")
                .bind(conv_id)
                .fetch_one(&db::testing::seed_pool())
                .await
                .unwrap();
        assert_eq!(db_status, status, "DB status must be {status}");
    }
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn patch_assign_to_active_member() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Assign Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "assign@example.com").await;
    let agent = seed_member(&pool, tenant_id, "assign-agent@example.com", "agent").await;
    let customer_id = seed_customer(&pool, tenant_id, "Assign Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"assigned_membership_id": agent.membership_id});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(
        body["data"]["assignee"]["membership_id"].as_str().unwrap(),
        agent.membership_id.to_string(),
    );

    let db_assignee: Option<Uuid> =
        sqlx::query_scalar("SELECT assigned_membership_id FROM conversations WHERE id = $1")
            .bind(conv_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(db_assignee, Some(agent.membership_id));
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn patch_unassign() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Unassign Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "unassign@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Unassign Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"assigned_membership_id": null});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert!(
        body["data"]["assignee"].is_null(),
        "assignee must be null after unassignment"
    );

    let db_assignee: Option<Uuid> =
        sqlx::query_scalar("SELECT assigned_membership_id FROM conversations WHERE id = $1")
            .bind(conv_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(db_assignee, None, "DB assigned_membership_id must be null");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn patch_inactive_membership_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Inactive Assign Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "inactive-assign@example.com").await;
    let inactive = seed_inactive_member(&pool, tenant_id, "inactive@example.com", "agent").await;
    let customer_id = seed_customer(&pool, tenant_id, "Inactive Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"assigned_membership_id": inactive.membership_id});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"].as_array().expect("details array");
    assert!(
        details
            .iter()
            .any(|d| d["field"] == "assigned_membership_id"),
        "should report assigned_membership_id field, got {details:?}"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn patch_cross_tenant_membership_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Cross Assign A").await;
    let tenant_b = seed_tenant(&pool, "Cross Assign B").await;
    let admin_a = seed_admin(&pool, tenant_a, "cross-assign-a@example.com").await;
    let admin_b = seed_admin(&pool, tenant_b, "cross-assign-b@example.com").await;
    let customer_b = seed_customer(&pool, tenant_b, "Cross Assign Cust B", None, None).await;
    let conv_b = seed_conversation(
        &pool,
        tenant_b,
        customer_b,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    // Tenant B's conversation, but using tenant A's membership
    let payload = serde_json::json!({"assigned_membership_id": admin_a.membership_id});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_b}"),
            admin_b.user_id,
            tenant_b,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"].as_array().expect("details array");
    assert!(
        details
            .iter()
            .any(|d| d["field"] == "assigned_membership_id"),
        "should report assigned_membership_id field"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn status_changed_audit_row_written() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Audit Status Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "audit-status@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Audit Status Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"status": "resolved"});
    let _response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;

    let audit_count = fetch_audit_count(&pool, "conversation.status_changed", conv_id).await;
    assert_eq!(audit_count, 1, "status_changed audit must be written");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn assignment_changed_audit_row_written() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Audit Assign Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "audit-assign@example.com").await;
    let agent = seed_member(&pool, tenant_id, "audit-assign-agent@example.com", "agent").await;
    let customer_id = seed_customer(&pool, tenant_id, "Audit Assign Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"assigned_membership_id": agent.membership_id});
    let _response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;

    let audit_count = fetch_audit_count(&pool, "conversation.assignment_changed", conv_id).await;
    assert_eq!(audit_count, 1, "assignment_changed audit must be written");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn no_audit_on_noop_patch() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Noop Audit Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "noop-audit@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Noop Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now(),
    )
    .await;

    // PATCH with same status
    let payload = serde_json::json!({"status": "open"});
    let _response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;

    let status_audit = fetch_audit_count(&pool, "conversation.status_changed", conv_id).await;
    assert_eq!(status_audit, 0, "no status_changed audit on no-op");

    // PATCH with same assignee
    let payload = serde_json::json!({"assigned_membership_id": admin.membership_id});
    let _response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;

    let assign_audit = fetch_audit_count(&pool, "conversation.assignment_changed", conv_id).await;
    assert_eq!(assign_audit, 0, "no assignment_changed audit on no-op");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn missing_both_fields_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Missing Fields Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "missing-fields@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Missing Fields Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "empty PATCH body must yield 422"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn viewer_403_for_patch() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Viewer Patch Tenant").await;
    let viewer_id = seed_viewer(&pool, tenant_id, "viewer-patch@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Viewer Patch Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"status": "resolved"});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_id}"),
            viewer_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "viewer must receive 403 on PATCH"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn cross_tenant_patch_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Cross Patch A").await;
    let tenant_b = seed_tenant(&pool, "Cross Patch B").await;
    let admin_b = seed_admin(&pool, tenant_b, "cross-patch-b@example.com").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cross Patch Cust A", None, None).await;
    let conv_a = seed_conversation(
        &pool,
        tenant_a,
        customer_a,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let payload = serde_json::json!({"status": "resolved"});
    let response = send(
        pool.clone(),
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv_a}"),
            admin_b.user_id,
            tenant_b,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "cross-tenant PATCH must return 404"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "not_found");
}

// ---------------------------------------------------------------------------
// User Story 5 — Start a New Conversation
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn create_conversation_returns_open_unassigned_with_message() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Create Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "create@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Create Cust", None, None).await;

    let payload = serde_json::json!({
        "customer_id": customer_id,
        "channel": "web_chat",
        "message": {
            "body": "I need help with my account."
        }
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "create conversation should return 201"
    );
    let body = body_json(response).await;
    let data = &body["data"];

    assert_eq!(
        data["status"].as_str().unwrap(),
        "open",
        "new conversation must be open"
    );
    assert!(
        data["assignee"].is_null(),
        "new conversation must be unassigned"
    );
    assert_eq!(
        data["customer"]["id"].as_str().unwrap(),
        customer_id.to_string()
    );
    assert_eq!(data["channel"].as_str().unwrap(), "web_chat");
    assert_eq!(
        data["version"], 2,
        "the initial message update advances the new conversation version"
    );

    // For the create response, the first message may be in a `messages` field
    // or elsewhere; check at least one message exists
    let timeline_resp = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!(
            "/api/v1/tenant/conversations/{}/messages",
            data["id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(timeline_resp.status(), StatusCode::OK);
    let tl_body = body_json(timeline_resp).await;
    let tl_msgs = tl_body["data"].as_array().expect("timeline data");
    assert_eq!(tl_msgs.len(), 1, "timeline must have one message");
    assert_eq!(
        tl_msgs[0]["kind"].as_str().unwrap(),
        "reply",
        "first message kind must be reply"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn conversation_created_audit_row() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Create Audit Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "create-audit@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Create Audit Cust", None, None).await;

    let payload = serde_json::json!({
        "customer_id": customer_id,
        "channel": "email",
        "message": {"body": "Help"}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = body_json(response).await;
    let conv_id = Uuid::parse_str(body["data"]["id"].as_str().unwrap()).unwrap();

    let audit_count = fetch_audit_count(&pool, "conversation.created", conv_id).await;
    assert_eq!(audit_count, 1, "conversation.created audit must be written");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn create_missing_customer_id_channel_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Missing Fields Create Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "missing-create@example.com").await;

    // Missing customer_id
    let payload = serde_json::json!({
        "channel": "web_chat",
        "message": {"body": "Hello"}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"].as_array().expect("details array");
    assert!(
        details.iter().any(|d| d["field"] == "customer_id"),
        "should report missing customer_id, got {details:?}"
    );

    // Missing channel
    let payload = serde_json::json!({
        "customer_id": Uuid::new_v4(),
        "message": {"body": "Hello"}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    let details = body["error"]["details"].as_array().expect("details array");
    assert!(
        details.iter().any(|d| d["field"] == "channel"),
        "should report missing channel, got {details:?}"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn create_empty_message_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Empty Msg Create Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "empty-msg-create@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Empty Msg Cust", None, None).await;

    let payload = serde_json::json!({
        "customer_id": customer_id,
        "channel": "web_chat",
        "message": {"body": ""}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"].as_array().expect("details array");
    assert!(
        details.iter().any(|d| d["field"] == "message.body"
            || d["field"].as_str().is_some_and(|f| f.contains("message"))),
        "should report message validation, got {details:?}"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn create_unknown_customer_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Unknown Cust Create Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "unknown-cust@example.com").await;
    let unknown_id = Uuid::new_v4();

    let payload = serde_json::json!({
        "customer_id": unknown_id,
        "channel": "web_chat",
        "message": {"body": "Hello"}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "unknown customer_id must return 404"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn create_cross_tenant_customer_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_a = seed_tenant(&pool, "Cross Cust Create A").await;
    let tenant_b = seed_tenant(&pool, "Cross Cust Create B").await;
    let admin_b = seed_admin(&pool, tenant_b, "cross-cust-create@example.com").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cross Cust A", None, None).await;

    let payload = serde_json::json!({
        "customer_id": customer_a,
        "channel": "web_chat",
        "message": {"body": "Hello"}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin_b.user_id,
            tenant_b,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "cross-tenant customer_id must return 404 (FR-016)"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn second_concurrent_open_conversation_succeeds() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Dup Open Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "dup-open@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Dup Open Cust", None, None).await;

    // First conversation
    let payload = serde_json::json!({
        "customer_id": customer_id,
        "channel": "web_chat",
        "message": {"body": "First"}
    });
    let resp1 = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::CREATED);

    // Second concurrent open conversation — should succeed (Q3)
    let payload2 = serde_json::json!({
        "customer_id": customer_id,
        "channel": "web_chat",
        "message": {"body": "Second"}
    });
    let resp2 = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload2,
        ),
    )
    .await;
    assert_eq!(
        resp2.status(),
        StatusCode::CREATED,
        "second open conversation for same customer+channel must succeed"
    );
    let body2 = body_json(resp2).await;
    assert_ne!(
        body2["data"]["id"].as_str().unwrap(),
        body_json(resp1).await["data"]["id"].as_str().unwrap(),
        "second conversation must have a different id"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn new_conversation_appears_in_customer_history() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "History Appear Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "history-appear@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "History Appear Cust", None, None).await;

    let payload = serde_json::json!({
        "customer_id": customer_id,
        "channel": "web_chat",
        "message": {"body": "Appear in history"}
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            admin.user_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let conv_id = body_json(response).await["data"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Check that the conversation appears in customer history (FR-018)
    let history_resp = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("/api/v1/tenant/customers/{customer_id}/conversations"),
    )
    .await;
    assert_eq!(history_resp.status(), StatusCode::OK);
    let history_body = body_json(history_resp).await;
    let history_ids: Vec<&str> = history_body["data"]
        .as_array()
        .expect("history data array")
        .iter()
        .map(|item| item["id"].as_str().expect("conversation id"))
        .collect();
    assert!(
        history_ids.contains(&conv_id.as_str()),
        "new conversation must appear in customer history, got {history_ids:?}"
    );
}

// ---------------------------------------------------------------------------
// Seeded-volume performance checks (SC-002)
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
#[ignore]
async fn inbox_list_with_10k_conversations_stays_under_1s() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Volume Inbox Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "volume-inbox@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Volume Inbox Cust", None, None).await;

    let base = Utc::now() - chrono::Duration::hours(48);
    for i in 0..10_000 {
        seed_conversation(
            &pool,
            tenant_id,
            customer_id,
            "web_chat",
            "open",
            None,
            base + chrono::Duration::minutes(i as i64),
        )
        .await;
    }

    let start = std::time::Instant::now();
    let response = get_inbox_list(&pool, admin.user_id, tenant_id, "limit=50").await;
    let elapsed = start.elapsed();

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "inbox with 10k conversations must return 200"
    );

    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "inbox list with 10k conversations took {elapsed:?}, expected <1s (SC-002)"
    );

    if elapsed >= std::time::Duration::from_secs(1) {
        eprintln!(
            "SLOW INBOX (SC-002): {:?} — record query plan for diagnosis",
            elapsed
        );
    }
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
#[ignore]
async fn timeline_with_1k_messages_stays_under_1s() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Volume Timeline Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "volume-timeline@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Volume Timeline Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now() - chrono::Duration::hours(2),
    )
    .await;

    let base = Utc::now() - chrono::Duration::hours(1);
    for i in 0..1_000 {
        seed_message(
            &pool,
            tenant_id,
            conv_id,
            "reply",
            Some(admin.membership_id),
            None,
            &format!("Volume message {i}"),
            base + chrono::Duration::seconds(i as i64),
        )
        .await;
    }

    let start = std::time::Instant::now();
    let response = send_get(
        &pool,
        admin.user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations/{conv_id}/messages?limit=50"),
    )
    .await;
    let elapsed = start.elapsed();

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "timeline with 1k messages must return 200"
    );

    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "timeline with 1k messages took {elapsed:?}, expected <1s (SC-002)"
    );

    if elapsed >= std::time::Duration::from_secs(1) {
        eprintln!(
            "SLOW TIMELINE (SC-002): {:?} — record query plan for diagnosis",
            elapsed
        );
    }
}

// ---------------------------------------------------------------------------
// Concurrent status/assignment writers (T076)
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn two_members_update_status_and_assignment_concurrently() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Concurrent Update Tenant").await;
    let admin = seed_admin(&pool, tenant_id, "concurrent-admin@example.com").await;
    let agent = seed_member(&pool, tenant_id, "concurrent-agent@example.com", "agent").await;
    let customer_id = seed_customer(&pool, tenant_id, "Concurrent Cust", None, None).await;
    let conv_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;

    let pool1 = pool.clone();
    let pool2 = pool.clone();
    let conv_id1 = conv_id;
    let conv_id2 = conv_id;
    let tenant_id1 = tenant_id;
    let tenant_id2 = tenant_id;
    let admin_user_id1 = admin.user_id;
    let admin_user_id2 = admin.user_id;
    let _admin_membership_id1 = admin.membership_id;
    let agent_membership_id2 = agent.membership_id;

    let jh1 = tokio::spawn(async move {
        let payload = serde_json::json!({ "status": "pending" });
        send(
            pool1.clone(),
            json_patch(
                &format!("/api/v1/tenant/conversations/{conv_id1}"),
                admin_user_id1,
                tenant_id1,
                payload,
            ),
        )
        .await
    });

    let jh2 = tokio::spawn(async move {
        let payload = serde_json::json!({ "assigned_membership_id": agent_membership_id2 });
        send(
            pool2.clone(),
            json_patch(
                &format!("/api/v1/tenant/conversations/{conv_id2}"),
                admin_user_id2,
                tenant_id2,
                payload,
            ),
        )
        .await
    });

    let (r1, r2) = tokio::join!(jh1, jh2);
    let r1 = r1.expect("spawn 1 completed");
    let r2 = r2.expect("spawn 2 completed");

    let statuses = [r1.status(), r2.status()];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::CONFLICT)
            .count(),
        1
    );

    let db_status: String = sqlx::query_scalar("SELECT status FROM conversations WHERE id = $1")
        .bind(conv_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    let db_assignee: Option<Uuid> =
        sqlx::query_scalar("SELECT assigned_membership_id FROM conversations WHERE id = $1")
            .bind(conv_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();

    assert!(
        ["open", "pending", "resolved", "closed"].contains(&db_status.as_str()),
        "final status must be a valid value, got {db_status}"
    );
    assert!(
        db_assignee.is_none() || db_assignee == Some(agent.membership_id),
        "final assignee must be valid, got {db_assignee:?}"
    );

    let audit_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE resource_id = $1")
            .bind(conv_id.to_string())
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert!(
        audit_count >= 1,
        "at least one audit record must be preserved, got {audit_count}"
    );
}

// ---------------------------------------------------------------------------
// Viewer 403 for conversation creation (T077)
// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn viewer_403_for_create() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Viewer Create Tenant").await;
    let viewer_id = seed_viewer(&pool, tenant_id, "viewer-create@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Viewer Create Cust", None, None).await;

    let conv_count_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM conversations WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    let audit_count_before: i64 = // Denials are audited as tenant.access_denied by design; only conversation
    // actions must be absent.
    sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action LIKE 'conversation.%'")
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();

    let payload = serde_json::json!({
        "customer_id": customer_id,
        "channel": "web_chat",
        "message": { "body": "Viewer create attempt" }
    });
    let response = send(
        pool.clone(),
        json_post(
            "/api/v1/tenant/conversations",
            viewer_id,
            tenant_id,
            payload,
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "viewer must receive 403 on create"
    );

    let conv_count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM conversations WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    let audit_count_after: i64 = // Denials are audited as tenant.access_denied by design; only conversation
    // actions must be absent.
    sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action LIKE 'conversation.%'")
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();

    assert_eq!(
        conv_count_after, conv_count_before,
        "no conversation should be created by viewer"
    );
    assert_eq!(
        audit_count_after, audit_count_before,
        "no audit row should be written for viewer create attempt"
    );
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn conversation_patch_without_version_succeeds_during_deprecation_window() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Conversation Version Required").await;
    let admin = seed_admin(
        &pool,
        tenant_id,
        "conversation-version-required@example.com",
    )
    .await;
    let customer_id = seed_customer(&pool, tenant_id, "Version Required", None, None).await;
    let conversation_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        None,
        Utc::now(),
    )
    .await;
    let response = send(
        pool,
        json_patch_without_version(
            &format!("/api/v1/tenant/conversations/{conversation_id}"),
            admin.user_id,
            tenant_id,
            serde_json::json!({"status": "resolved"}),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["status"], "resolved");
    assert_eq!(body["data"]["version"], 2);
}

#[tokio::test]
#[serial_test::serial(conversations_db)]
async fn reply_then_resolve_with_latest_version_succeeds() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant_id = seed_tenant(&pool, "Reply Then Resolve Version").await;
    let admin = seed_admin(&pool, tenant_id, "reply-then-resolve-version@example.com").await;
    let customer_id = seed_customer(&pool, tenant_id, "Reply Then Resolve", None, None).await;
    let conversation_id = seed_conversation(
        &pool,
        tenant_id,
        customer_id,
        "web_chat",
        "open",
        Some(admin.membership_id),
        Utc::now(),
    )
    .await;
    let reply = send(
        pool.clone(),
        json_post(
            &format!("/api/v1/tenant/conversations/{conversation_id}/messages"),
            admin.user_id,
            tenant_id,
            serde_json::json!({"kind": "reply", "body": "One last update"}),
        ),
    )
    .await;
    assert_eq!(reply.status(), StatusCode::OK);
    let reply_body = body_json(reply).await;
    let version = reply_body["data"]["conversation"]["version"]
        .as_i64()
        .unwrap();
    let resolve = send(
        pool,
        json_patch(
            &format!("/api/v1/tenant/conversations/{conversation_id}"),
            admin.user_id,
            tenant_id,
            serde_json::json!({"status": "resolved", "version": version}),
        ),
    )
    .await;
    assert_eq!(resolve.status(), StatusCode::OK);
    let resolve_body = body_json(resolve).await;
    assert_eq!(resolve_body["data"]["status"], "resolved");
}
