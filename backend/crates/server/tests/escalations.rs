#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::Response;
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
    let escalations = escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(1));
    AppState {
        config: Arc::new(test_config()),
        db: pool.clone(),
        cache: Arc::new(
            cache::Cache::new(
                &std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into()),
            )
            .unwrap(),
        ),
        health_checks: vec![],
        escalations,
        ai: ai::AiService::from_config(pool.clone(), &test_config()).unwrap(),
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
            eprintln!("skipping escalations live tests: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping escalations live tests: DATABASE_URL is unreachable");
        return None;
    }
    Some(pool)
}

async fn setup(_pool: &sqlx::PgPool) {
    db::testing::migrate().await;
    sqlx::query(
        "TRUNCATE TABLE escalations, routing_settings, agent_availability, agent_skills, skills, \
         messages, customer_channel_identifiers, customers, conversations, \
         outbox_events, audit_chain_links, audit_chain_heads, audit_logs, tenant_invitations, tenant_memberships, tenants, users \
         RESTART IDENTITY CASCADE",
    )
    .execute(&db::testing::owner_pool())
    .await
    .expect("failed to reset test tables");
}

async fn send(state: &AppState, request: Request<Body>) -> Response {
    router::app_with_test_routes(state.clone())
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

#[allow(dead_code)]
async fn assert_error_has_request_id(headers: &HeaderMap, body: &serde_json::Value) {
    let request_id_header = headers
        .get("X-Request-Id")
        .and_then(|v| v.to_str().ok())
        .expect("X-Request-Id header must be present");
    let request_id_body = body["error"]["request_id"]
        .as_str()
        .expect("error body must contain request_id");
    assert!(!request_id_header.is_empty());
    assert!(!request_id_body.is_empty());
    assert_eq!(request_id_header, request_id_body);
}

async fn send_get(state: &AppState, user_id: Uuid, tenant_id: Uuid, uri: &str) -> Response {
    send(state, authenticated_request(uri, user_id, tenant_id)).await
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

fn json_put(uri: &str, user_id: Uuid, tenant_id: Uuid, body: serde_json::Value) -> Request<Body> {
    let bytes = serde_json::to_vec(&body).unwrap();
    Request::builder()
        .uri(uri)
        .method(Method::PUT)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(bytes))
        .unwrap()
}

fn json_patch(uri: &str, user_id: Uuid, tenant_id: Uuid, body: serde_json::Value) -> Request<Body> {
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

async fn current_conversation_version(tenant_id: Uuid, conversation_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT version FROM conversations WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap()
}

fn json_delete(uri: &str, user_id: Uuid, tenant_id: Uuid) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .method(Method::DELETE)
        .header("X-Dev-User-Id", user_id.to_string())
        .header("X-Tenant-ID", tenant_id.to_string())
        .body(Body::empty())
        .unwrap()
}

async fn send_post(
    state: &AppState,
    user_id: Uuid,
    tenant_id: Uuid,
    uri: &str,
    body: &serde_json::Value,
) -> Response {
    send(state, json_post(uri, user_id, tenant_id, body.clone())).await
}

async fn send_put(
    state: &AppState,
    user_id: Uuid,
    tenant_id: Uuid,
    uri: &str,
    body: &serde_json::Value,
) -> Response {
    send(state, json_put(uri, user_id, tenant_id, body.clone())).await
}

async fn send_delete(state: &AppState, user_id: Uuid, tenant_id: Uuid, uri: &str) -> Response {
    send(state, json_delete(uri, user_id, tenant_id)).await
}

// ---------------------------------------------------------------------------
// Presence helper
// ---------------------------------------------------------------------------

struct PresenceGuard {
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for PresenceGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(());
        }
    }
}

/// The reconnect drain in `/tenant/events` runs in a spawned task, so wait
/// (briefly) for the queue to settle at the expected number of entries.
async fn wait_for_queued_count(_pool: &sqlx::PgPool, tenant_id: Uuid, expected: i64) {
    for _ in 0..50 {
        let queued: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM escalations WHERE tenant_id = $1 AND status = 'queued'",
        )
        .bind(tenant_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
        if queued == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn connect_presence(state: &AppState, user_id: Uuid, tenant_id: Uuid) -> PresenceGuard {
    let request = authenticated_request("/api/v1/tenant/events", user_id, tenant_id);
    let response = send(state, request).await;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _body = response.into_body();
        let _ = rx.await;
    });
    PresenceGuard { cancel: Some(tx) }
}

// ---------------------------------------------------------------------------
// Seed helpers
// ---------------------------------------------------------------------------

struct SeededMembership {
    user_id: Uuid,
    membership_id: Uuid,
}

async fn seed_tenant(pool: &sqlx::PgPool, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind(name)
        .bind(format!("esc-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_user(pool: &sqlx::PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (email, display_name) VALUES ($1, $2) RETURNING id")
        .bind(email)
        .bind("Escalations Test User")
        .fetch_one(pool)
        .await
        .unwrap()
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
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, \
         assigned_membership_id, last_activity_at) \
         VALUES ($1, $2, $3, $4, $5, now()) RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(channel)
    .bind(status)
    .bind(assigned_membership_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_skill(_pool: &sqlx::PgPool, tenant_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO skills (tenant_id, name) VALUES ($1, $2) RETURNING id")
        .bind(tenant_id)
        .bind(name)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap()
}

async fn seed_agent_skill(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
    skill_id: Uuid,
) {
    sqlx::query(
        "INSERT INTO agent_skills (tenant_id, membership_id, skill_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .bind(skill_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

async fn seed_availability(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
    state: &str,
) {
    sqlx::query(
        "INSERT INTO agent_availability (tenant_id, membership_id, state) \
         VALUES ($1, $2, $3) \
         ON CONFLICT (tenant_id, membership_id) \
         DO UPDATE SET state = $3, state_changed_at = now()",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .bind(state)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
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

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[allow(dead_code)]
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

#[allow(dead_code)]
fn encode_cursor(cursor: &str) -> String {
    encode_query(cursor)
}

fn escalation_ids(body: &serde_json::Value) -> Vec<Uuid> {
    body["data"]
        .as_array()
        .expect("queue data array")
        .iter()
        .map(|item| {
            Uuid::parse_str(item["escalation"]["id"].as_str().expect("escalation id")).unwrap()
        })
        .collect()
}

async fn get_queue_list(state: &AppState, user_id: Uuid, tenant_id: Uuid, query: &str) -> Response {
    send_get(
        state,
        user_id,
        tenant_id,
        &format!("/api/v1/tenant/escalations/queue?{query}"),
    )
    .await
}

async fn collect_queue_pages(state: &AppState, user_id: Uuid, tenant_id: Uuid) -> Vec<Uuid> {
    let mut cursor: Option<String> = None;
    let mut ids = Vec::new();
    loop {
        let mut params = vec!["limit=2".to_string()];
        if let Some(c) = cursor.take() {
            params.push(format!("cursor={}", c));
        }
        let response = get_queue_list(state, user_id, tenant_id, &params.join("&")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        ids.extend(escalation_ids(&body));
        if !body["pagination"]["hasMore"].as_bool().unwrap() {
            break;
        }
        cursor = Some(
            body["pagination"]["nextCursor"]
                .as_str()
                .expect("next cursor when hasMore")
                .to_owned(),
        );
    }
    ids
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn queue_first_page_without_cursor_is_complete_and_tie_safe() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "queue-no-cursor").await;
    let other_tenant = seed_tenant(&pool, "queue-other-tenant").await;
    let agent = seed_member(&pool, tenant, "agent@queue-no-cursor.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let other_customer = seed_customer(&pool, other_tenant, "Other", None, None).await;
    let convs = [
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(
            &pool,
            other_tenant,
            other_customer,
            "web_chat",
            "open",
            None,
        )
        .await,
    ];
    let seed = db::testing::seed_pool();
    let tied_at = chrono::DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let later_at = tied_at + chrono::Duration::seconds(1);
    let mut expected = Vec::new();
    for (index, conv) in convs.iter().enumerate() {
        let escalation_id: Uuid = sqlx::query_scalar(
            "INSERT INTO escalations (tenant_id, conversation_id, reason, status, escalated_at) \
             VALUES ($1, $2, 'queue regression', 'queued', $3) RETURNING id",
        )
        .bind(if index == 3 { other_tenant } else { tenant })
        .bind(conv)
        .bind(if index < 2 { tied_at } else { later_at })
        .fetch_one(&seed)
        .await
        .unwrap();
        if index < 3 {
            expected.push((if index < 2 { tied_at } else { later_at }, escalation_id));
        }
    }
    expected.sort_by_key(|(at, id)| (*at, *id));
    let expected_ids: Vec<Uuid> = expected.into_iter().map(|(_, id)| id).collect();

    let first = get_queue_list(&state, agent.user_id, tenant, "limit=2").await;
    assert_eq!(first.status(), StatusCode::OK);
    let body = body_json(first).await;
    assert_eq!(escalation_ids(&body), expected_ids[..2]);
    assert_eq!(body["pagination"]["hasMore"], true);
    let cursor = body["pagination"]["nextCursor"]
        .as_str()
        .expect("next cursor on first page");
    let second = get_queue_list(
        &state,
        agent.user_id,
        tenant,
        &format!("limit=2&cursor={cursor}"),
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    let body = body_json(second).await;
    assert_eq!(escalation_ids(&body), expected_ids[2..]);
    assert_eq!(body["pagination"]["hasMore"], false);
    let all: Vec<Uuid> = [expected_ids[..2].to_vec(), escalation_ids(&body)].concat();
    assert_eq!(
        all, expected_ids,
        "pages must preserve ordered ids without duplicates"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn queue_list_rejects_malformed_cursors() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "queue-bad-cursor").await;
    let agent = seed_member(&pool, tenant, "agent@queue-bad-cursor.test", "agent").await;

    for cursor in ["not-hex", "616263"] {
        let response =
            get_queue_list(&state, agent.user_id, tenant, &format!("cursor={cursor}")).await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "cursor={cursor}"
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "invalid_request");
        assert_eq!(body["error"]["message"], "Invalid cursor");
    }
}

async fn get_conversation(
    state: &AppState,
    user_id: Uuid,
    tenant_id: Uuid,
    id: Uuid,
) -> serde_json::Value {
    let resp = send_get(
        state,
        user_id,
        tenant_id,
        &format!("/api/v1/tenant/conversations/{id}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // The detail endpoint returns the `{ data: … }` envelope.
    body_json(resp).await["data"].clone()
}

async fn process_outbox(state: &AppState) {
    let pool = &state.db;
    let runtime = &state.escalations;
    for _ in 0..20 {
        if !escalations::events::process_escalation_outbox_once(pool, runtime)
            .await
            .expect("outbox processing failed")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn fetch_audit_count(_pool: &sqlx::PgPool, action: &str, resource_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action = $1 AND resource_id = $2")
        .bind(action)
        .bind(resource_id.to_string())
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap()
}

// ===========================================================================
// T016: Escalation Routing (US1)
// ===========================================================================

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn skill_match_routes_to_correct_agent() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "skill-match").await;
    let agent = seed_member(&pool, tenant, "agent@skill-match.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let billing = seed_skill(&pool, tenant, "billing").await;
    seed_agent_skill(&pool, tenant, agent.membership_id, billing).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "billing issue", "requiredSkillIds": [billing]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(body["routing"]["reason"], "skill_match");
    assert_eq!(body["routing"]["matchedSkills"][0], "billing");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn lower_load_wins() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "lower-load").await;
    let agent_a = seed_member(&pool, tenant, "agent-a@load.test", "agent").await;
    let agent_b = seed_member(&pool, tenant, "agent-b@load.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    // Agent A has one conversation (higher load)
    let _assigned_conv = seed_conversation(
        &pool,
        tenant,
        customer,
        "web_chat",
        "open",
        Some(agent_a.membership_id),
    )
    .await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let billing = seed_skill(&pool, tenant, "billing").await;
    seed_agent_skill(&pool, tenant, agent_a.membership_id, billing).await;
    seed_agent_skill(&pool, tenant, agent_b.membership_id, billing).await;
    seed_availability(&pool, tenant, agent_a.membership_id, "available").await;
    seed_availability(&pool, tenant, agent_b.membership_id, "available").await;
    let _guard_a = connect_presence(&state, agent_a.user_id, tenant).await;
    let _guard_b = connect_presence(&state, agent_b.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent_a.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "issue", "requiredSkillIds": [billing]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(
        body["routing"]["assignedMembershipId"],
        agent_b.membership_id.to_string()
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn two_skill_match_prefers_agent_with_both_skills() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "two-skill").await;
    let agent_a = seed_member(&pool, tenant, "agent-a@skill.test", "agent").await;
    let agent_b = seed_member(&pool, tenant, "agent-b@skill.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let skill1 = seed_skill(&pool, tenant, "support").await;
    let skill2 = seed_skill(&pool, tenant, "billing").await;
    seed_agent_skill(&pool, tenant, agent_a.membership_id, skill1).await;
    seed_agent_skill(&pool, tenant, agent_b.membership_id, skill1).await;
    seed_agent_skill(&pool, tenant, agent_b.membership_id, skill2).await;
    seed_availability(&pool, tenant, agent_a.membership_id, "available").await;
    seed_availability(&pool, tenant, agent_b.membership_id, "available").await;
    let _guard_a = connect_presence(&state, agent_a.user_id, tenant).await;
    let _guard_b = connect_presence(&state, agent_b.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent_a.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "complex", "requiredSkillIds": [skill1, skill2]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(
        body["routing"]["assignedMembershipId"],
        agent_b.membership_id.to_string()
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn no_matching_agent_fallback_to_load_fallback() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "no-match").await;
    let agent = seed_member(&pool, tenant, "agent@no-match.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    // Agent has no skills; escalation requires "billing"
    let billing = seed_skill(&pool, tenant, "billing").await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "issue", "requiredSkillIds": [billing]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(body["routing"]["reason"], "load_fallback");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn no_required_skills_fallback_to_load_fallback() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "no-req").await;
    let agent = seed_member(&pool, tenant, "agent@no-req.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "general help"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(body["routing"]["reason"], "load_fallback");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn no_agent_present_or_available_queues_escalation() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "no-agent").await;
    let _agent = seed_member(&pool, tenant, "agent@no-agent.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    let resp = send_post(
        &state,
        // Use the admin as the escalating user
        seed_admin(&pool, tenant, "admin@no-agent.test")
            .await
            .user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "help"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "queued");
    assert!(body["routing"].is_null());
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn duplicate_escalation_returns_409() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "dup-esc").await;
    let agent = seed_member(&pool, tenant, "agent@dup.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let uri = format!("/api/v1/tenant/conversations/{conv}/escalate");
    let payload = serde_json::json!({"reason": "help"});
    let r1 = send_post(&state, agent.user_id, tenant, &uri, &payload).await;
    assert_eq!(r1.status(), StatusCode::CREATED);

    let r2 = send_post(&state, agent.user_id, tenant, &uri, &payload).await;
    assert_eq!(r2.status(), StatusCode::CONFLICT);
    let body = body_json(r2).await;
    assert_eq!(body["error"]["code"], "conflict");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn closed_conversation_escalation_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "closed-esc").await;
    let admin = seed_admin(&pool, tenant, "admin@closed.test").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "closed", None).await;

    let resp = send_post(
        &state,
        admin.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "help"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn unknown_tenant_skill_id_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "unknown-skill").await;
    let admin = seed_admin(&pool, tenant, "admin@unknown-skill.test").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let fake_id = Uuid::new_v4();

    let resp = send_post(
        &state,
        admin.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "help", "requiredSkillIds": [fake_id]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn cross_tenant_conversation_returns_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant_a = seed_tenant(&pool, "tenant-a-404").await;
    let tenant_b = seed_tenant(&pool, "tenant-b-404").await;
    let admin_a = seed_admin(&pool, tenant_a, "admin@a.test").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cust", None, None).await;
    let conv_a = seed_conversation(&pool, tenant_a, customer_a, "web_chat", "open", None).await;

    let _ = admin_a;
    // A legitimate tenant_b admin reaching for tenant_a's conversation must get
    // 404 (spec 014: cross-tenant never confirms existence). A non-member of
    // tenant_b would be stopped earlier by the tenancy middleware with 403.
    let admin_b = seed_admin(&pool, tenant_b, "admin@b.test").await;
    let resp = send_post(
        &state,
        admin_b.user_id,
        tenant_b,
        &format!("/api/v1/tenant/conversations/{conv_a}/escalate"),
        &serde_json::json!({"reason": "help"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn audit_escalation_created_and_assigned() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "audit-esc").await;
    let agent = seed_member(&pool, tenant, "agent@audit.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "audit test"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    let escalation_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();

    let created_count = fetch_audit_count(&pool, "escalation.created", escalation_id).await;
    let assigned_count = fetch_audit_count(&pool, "escalation.assigned", escalation_id).await;
    assert_eq!(created_count, 1, "escalation.created must be recorded");
    assert_eq!(assigned_count, 1, "escalation.assigned must be recorded");
    let details: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT details FROM audit_logs WHERE tenant_id = $1 AND resource_id = $2",
    )
    .bind(tenant)
    .bind(escalation_id.to_string())
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(details.contains(&serde_json::json!({
        "conversation_id": conv,
        "reason_length": "audit test".len(),
        "required_skill_ids": [],
    })));
    assert!(details
        .iter()
        .all(|detail| !detail.to_string().contains("audit test")));
    assert!(details
        .iter()
        .all(|detail| detail.get("matched_skills").is_none()));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn tenant_isolation_routes_to_correct_tenant() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant_a = seed_tenant(&pool, "iso-a").await;
    let tenant_b = seed_tenant(&pool, "iso-b").await;
    let agent_a = seed_member(&pool, tenant_a, "agent@iso-a.test", "agent").await;
    let agent_b = seed_member(&pool, tenant_b, "agent@iso-b.test", "agent").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cust A", None, None).await;
    let conv_a = seed_conversation(&pool, tenant_a, customer_a, "web_chat", "open", None).await;
    let skill_a = seed_skill(&pool, tenant_a, "support").await;
    let skill_b = seed_skill(&pool, tenant_b, "support").await;
    seed_agent_skill(&pool, tenant_a, agent_a.membership_id, skill_a).await;
    seed_agent_skill(&pool, tenant_b, agent_b.membership_id, skill_b).await;
    seed_availability(&pool, tenant_a, agent_a.membership_id, "available").await;
    seed_availability(&pool, tenant_b, agent_b.membership_id, "available").await;
    let _guard_a = connect_presence(&state, agent_a.user_id, tenant_a).await;
    let _guard_b = connect_presence(&state, agent_b.user_id, tenant_b).await;

    let resp = send_post(
        &state,
        agent_a.user_id,
        tenant_a,
        &format!("/api/v1/tenant/conversations/{conv_a}/escalate"),
        &serde_json::json!({"reason": "help", "requiredSkillIds": [skill_a]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(
        body["routing"]["assignedMembershipId"],
        agent_a.membership_id.to_string()
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn escalated_at_set_on_conversation() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "esc-at").await;
    let agent = seed_member(&pool, tenant, "agent@esc-at.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "set flag"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);

    let escalated_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT escalated_at FROM conversations WHERE id = $1")
            .bind(conv)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert!(escalated_at.is_some(), "escalated_at must be set");
}

// ===========================================================================
// T017: Inbox Filter (FR-001a)
// ===========================================================================

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn escalated_conversations_filter() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "inbox-esc").await;
    let agent = seed_member(&pool, tenant, "agent@inbox.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv_esc = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let conv_normal = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    // Escalate conv_esc
    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_esc}/escalate"),
        &serde_json::json!({"reason": "filter test"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);

    let resp = send_get(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/conversations?escalated=true",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    let ids: Vec<Uuid> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().parse().unwrap())
        .collect();
    assert!(ids.contains(&conv_esc));
    assert!(!ids.contains(&conv_normal));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn escalated_filter_combinable_with_status() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "inbox-combo").await;
    let agent = seed_member(&pool, tenant, "agent@combo.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv_open = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let conv_pending =
        seed_conversation(&pool, tenant, customer, "web_chat", "pending", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_open}/escalate"),
        &serde_json::json!({"reason": "combo"}),
    )
    .await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_pending}/escalate"),
        &serde_json::json!({"reason": "combo"}),
    )
    .await;

    let resp = send_get(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/conversations?escalated=true&status=open",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    let ids: Vec<Uuid> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().parse().unwrap())
        .collect();
    assert!(ids.contains(&conv_open));
    assert!(!ids.contains(&conv_pending));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn no_escalated_conversations_returns_empty() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "inbox-empty").await;
    let agent = seed_member(&pool, tenant, "agent@empty.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    let resp = send_get(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/conversations?escalated=true",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert!(body["data"].as_array().unwrap().is_empty());
}

// ===========================================================================
// T022: Queue + Claim (US2)
// ===========================================================================

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn queue_list_oldest_first_keyset_paginated() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "queue-pages").await;
    let agent = seed_member(&pool, tenant, "agent@queue.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    // No agent present/available → escalations go to queued
    let conv1 = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let conv2 = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let conv3 = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv1}/escalate"),
        &serde_json::json!({"reason": "q1"}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv2}/escalate"),
        &serde_json::json!({"reason": "q2"}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv3}/escalate"),
        &serde_json::json!({"reason": "q3"}),
    )
    .await;

    let ids = collect_queue_pages(&state, agent.user_id, tenant).await;
    assert_eq!(ids.len(), 3);
    // Oldest first
    let detail1 = get_conversation(&state, agent.user_id, tenant, conv1).await;
    let detail2 = get_conversation(&state, agent.user_id, tenant, conv2).await;
    let detail3 = get_conversation(&state, agent.user_id, tenant, conv3).await;
    let t1 = detail1["escalation"]["escalatedAt"]
        .as_str()
        .unwrap()
        .to_string();
    let t2 = detail2["escalation"]["escalatedAt"]
        .as_str()
        .unwrap()
        .to_string();
    let t3 = detail3["escalation"]["escalatedAt"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        t1 < t2 && t2 < t3,
        "escalations must be ordered by escalated_at ASC"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn claim_assigns_and_audits() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "claim-test").await;
    let agent = seed_member(&pool, tenant, "agent@claim.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    // Create queued escalation (no available agent)
    let esc_resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "claim me"}),
    )
    .await;
    assert_eq!(esc_resp.status(), StatusCode::CREATED);
    let esc_id: Uuid = body_json(esc_resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Claim it
    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/escalations/{esc_id}/claim"),
        &serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["status"], "assigned");
    assert_eq!(body["routing"]["reason"], "manual_claim");

    // Spec 014 rest-api.md: a manual claim is audited as `escalation.claimed`.
    let audit_count = fetch_audit_count(&pool, "escalation.claimed", esc_id).await;
    assert_eq!(audit_count, 1);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn concurrent_claims_one_succeeds_one_409() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "concurrent-claim").await;
    let agent_a = seed_member(&pool, tenant, "agent-a@conclaim.test", "agent").await;
    let agent_b = seed_member(&pool, tenant, "agent-b@conclaim.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    let esc_resp = send_post(
        &state,
        agent_a.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "concurrent"}),
    )
    .await;
    let esc_id: Uuid = body_json(esc_resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let state1 = state.clone();
    let state2 = state.clone();
    let jh1 = tokio::spawn(async move {
        send_post(
            &state1,
            agent_a.user_id,
            tenant,
            &format!("/api/v1/tenant/escalations/{esc_id}/claim"),
            &serde_json::json!({}),
        )
        .await
    });
    let jh2 = tokio::spawn(async move {
        send_post(
            &state2,
            agent_b.user_id,
            tenant,
            &format!("/api/v1/tenant/escalations/{esc_id}/claim"),
            &serde_json::json!({}),
        )
        .await
    });

    let (r1, r2) = tokio::join!(jh1, jh2);
    let statuses = [r1.unwrap().status(), r2.unwrap().status()];
    assert!(statuses.contains(&StatusCode::OK));
    assert!(statuses.contains(&StatusCode::CONFLICT));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn away_agent_can_claim() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "away-claim").await;
    let agent = seed_member(&pool, tenant, "agent@away-claim.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    let esc_resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "away claim"}),
    )
    .await;
    let esc_id: Uuid = body_json(esc_resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Agent is away by default, not seeded as available
    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/escalations/{esc_id}/claim"),
        &serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn skill_aware_drain_picks_correct_entry() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "skill-drain").await;
    let agent = seed_member(&pool, tenant, "agent@drain.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let arabic = seed_skill(&pool, tenant, "arabic").await;
    let billing = seed_skill(&pool, tenant, "billing").await;
    seed_agent_skill(&pool, tenant, agent.membership_id, billing).await;

    // Older queued escalation requires "arabic" (agent doesn't have it)
    let conv_old = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_old}/escalate"),
        &serde_json::json!({"reason": "arabic help", "requiredSkillIds": [arabic]}),
    )
    .await;

    tokio::time::sleep(Duration::from_millis(10)).await;

    // Newer queued escalation requires "billing" (agent has it)
    let conv_new = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_new}/escalate"),
        &serde_json::json!({"reason": "billing help", "requiredSkillIds": [billing]}),
    )
    .await;

    // Agent becomes available+present → drain should pick the newer billing entry
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;
    wait_for_queued_count(&pool, tenant, 1).await;
    // Trigger drain by toggling availability
    let put_resp = send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "available"}),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::OK);

    let detail = get_conversation(&state, agent.user_id, tenant, conv_new).await;
    assert_eq!(detail["escalation"]["status"], "assigned");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn agent_matching_neither_gets_oldest_entry() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "no-match-drain").await;
    let agent = seed_member(&pool, tenant, "agent@nodrain.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let arabic = seed_skill(&pool, tenant, "arabic").await;

    let conv_old = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_old}/escalate"),
        &serde_json::json!({"reason": "old"}),
    )
    .await;

    tokio::time::sleep(Duration::from_millis(10)).await;

    let conv_new = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv_new}/escalate"),
        &serde_json::json!({"reason": "new", "requiredSkillIds": [arabic]}),
    )
    .await;

    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;
    let put_resp = send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "available"}),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::OK);

    let detail = get_conversation(&state, agent.user_id, tenant, conv_old).await;
    assert_eq!(detail["escalation"]["status"], "assigned");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn three_queued_one_agent_assigns_exactly_one() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "three-queue").await;
    let agent = seed_member(&pool, tenant, "agent@three.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;

    let convs = [
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
    ];
    for (i, conv) in convs.iter().enumerate() {
        send_post(
            &state,
            agent.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conv}/escalate"),
            &serde_json::json!({"reason": format!("q{i}")}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;
    wait_for_queued_count(&pool, tenant, 2).await;

    let remaining = collect_queue_pages(&state, agent.user_id, tenant).await;
    assert_eq!(
        remaining.len(),
        2,
        "one should be assigned, two remain queued"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn resolve_queued_removes_from_queue() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "resolve-queue").await;
    let agent = seed_member(&pool, tenant, "agent@resolve.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "resolve me"}),
    )
    .await;

    // Resolve the conversation
    let version = current_conversation_version(tenant, conv).await;
    let patch_resp = send(
        &state,
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv}"),
            agent.user_id,
            tenant,
            serde_json::json!({"status": "resolved", "version": version}),
        ),
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);

    // Process outbox to close the escalation
    process_outbox(&state).await;

    let remaining = collect_queue_pages(&state, agent.user_id, tenant).await;
    assert!(remaining.is_empty(), "queued escalation should be closed");

    let escalation_status: String = sqlx::query_scalar(
        "SELECT status FROM escalations \
         WHERE tenant_id = $1 AND conversation_id = $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(escalation_status, "closed");
}

// ===========================================================================
// T043: Availability (US3)
// ===========================================================================

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn get_me_availability_defaults_to_away() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "avail-default").await;
    let agent = seed_member(&pool, tenant, "agent@avail.test", "agent").await;

    let resp = send_get(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["state"], "away");
    assert!(body["stateChangedAt"].is_null());
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn put_available_get_reflects() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "avail-toggle").await;
    let agent = seed_member(&pool, tenant, "agent@toggle.test", "agent").await;

    let put_resp = send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "available"}),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_body = body_json(put_resp).await;
    assert_eq!(put_body["state"], "available");
    assert!(put_body["stateChangedAt"].is_string());

    let get_resp = send_get(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
    )
    .await;
    let get_body = body_json(get_resp).await;
    assert_eq!(get_body["state"], "available");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn toggle_available_drains_queue() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "drain-on").await;
    let agent = seed_member(&pool, tenant, "agent@drain-on.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    let esc_resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "drain on"}),
    )
    .await;
    assert_eq!(
        esc_resp.status(),
        StatusCode::CREATED,
        "escalate failed: {:?}",
        body_json(esc_resp).await
    );

    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let put_resp = send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "available"}),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::OK);

    let detail = get_conversation(&state, agent.user_id, tenant, conv).await;
    assert_eq!(detail["escalation"]["status"], "assigned");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn toggle_away_does_not_unassign() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "away-no-unassign").await;
    let agent = seed_member(&pool, tenant, "agent@away-nu.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    // Escalate → assigned
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "stay assigned"}),
    )
    .await;

    // Toggle to away
    send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "away"}),
    )
    .await;

    let detail = get_conversation(&state, agent.user_id, tenant, conv).await;
    assert_eq!(detail["escalation"]["status"], "assigned");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn away_agent_still_claims_after_toggle() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "away-claim2").await;
    let agent = seed_member(&pool, tenant, "agent@away-claim2.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    // Create queued escalation
    let esc_resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "away claim2"}),
    )
    .await;
    let esc_id: Uuid = body_json(esc_resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Set to away explicitly
    send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "away"}),
    )
    .await;

    let resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/escalations/{esc_id}/claim"),
        &serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn presence_timeout_reverts_to_away() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "pres-timeout").await;
    let agent = seed_member(&pool, tenant, "agent@timeout.test", "agent").await;

    // Connect presence
    let guard = connect_presence(&state, agent.user_id, tenant).await;
    // Set available
    send_put(
        &state,
        agent.user_id,
        tenant,
        "/api/v1/tenant/availability/me",
        &serde_json::json!({"state": "available"}),
    )
    .await;

    // Drop presence guard → timer starts
    drop(guard);

    // Wait for grace period (1s) + buffer
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Verify DB state is away
    let db_state: Option<String> = sqlx::query_scalar(
        "SELECT state FROM agent_availability \
         WHERE tenant_id = $1 AND membership_id = $2",
    )
    .bind(tenant)
    .bind(agent.membership_id)
    .fetch_optional(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(db_state.as_deref(), Some("away"));

    // Verify audit log
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_logs \
         WHERE action = 'availability.changed' AND details->>'cause' = 'presence_timeout'",
    )
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(audit_count, 1, "presence_timeout must be audited");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn deactivated_member_treated_as_unavailable() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "deactivated").await;
    let deactivated = seed_inactive_member(&pool, tenant, "deactivated@test.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;

    seed_availability(&pool, tenant, deactivated.membership_id, "available").await;
    // Can't connect presence for deactivated (no SSE membership lookup), but that's fine
    // because the member is not even a candidate

    let resp = send_post(
        &state,
        seed_admin(&pool, tenant, "admin@deact.test").await.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "deactivated test"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(
        body["status"], "queued",
        "deactivated member not selectable"
    );
}

// ===========================================================================
// T054: Skills (US4)
// ===========================================================================

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn create_rename_delete_skill() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "crud-skill").await;
    let member = seed_member(&pool, tenant, "member@crud.test", "admin").await;

    // Create
    let create_resp = send_post(
        &state,
        member.user_id,
        tenant,
        "/api/v1/tenant/skills",
        &serde_json::json!({"name": "support"}),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let skill_id: Uuid = body_json(create_resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // List
    let list_resp = send_get(&state, member.user_id, tenant, "/api/v1/tenant/skills").await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let names: Vec<String> = body_json(list_resp).await["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"support".to_string()));

    // Rename
    let rename_resp = send(
        &state,
        json_patch(
            &format!("/api/v1/tenant/skills/{skill_id}"),
            member.user_id,
            tenant,
            serde_json::json!({"name": "premium-support"}),
        ),
    )
    .await;
    assert_eq!(rename_resp.status(), StatusCode::OK);

    // Delete
    let del_resp = send_delete(
        &state,
        member.user_id,
        tenant,
        &format!("/api/v1/tenant/skills/{skill_id}"),
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

    let list_resp2 = send_get(&state, member.user_id, tenant, "/api/v1/tenant/skills").await;
    let names2: Vec<String> = body_json(list_resp2).await["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!names2.contains(&"premium-support".to_string()));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn case_insensitive_duplicate_skill_409() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "dup-skill").await;
    let member = seed_member(&pool, tenant, "member@dupskill.test", "admin").await;

    let r1 = send_post(
        &state,
        member.user_id,
        tenant,
        "/api/v1/tenant/skills",
        &serde_json::json!({"name": "Billing"}),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::CREATED);

    let r2 = send_post(
        &state,
        member.user_id,
        tenant,
        "/api/v1/tenant/skills",
        &serde_json::json!({"name": "billing"}),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn delete_skill_removes_agent_skills_and_queue_refs() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "del-skill-refs").await;
    let agent = seed_member(&pool, tenant, "agent@delref.test", "admin").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let skill = seed_skill(&pool, tenant, "obsolete").await;
    seed_agent_skill(&pool, tenant, agent.membership_id, skill).await;

    // Create queued escalation referencing the skill
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "ref test", "requiredSkillIds": [skill]}),
    )
    .await;

    // Delete the skill
    let del_resp = send_delete(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/skills/{skill}"),
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

    // agent_skills should be cleaned by CASCADE
    let agent_skill_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agent_skills WHERE skill_id = $1")
            .bind(skill)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(agent_skill_count, 0);

    let escalation_exists: bool = sqlx::query_scalar(
        "SELECT COUNT(*) > 0 FROM escalations \
         WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(
        escalation_exists,
        "escalation row must still exist after skill delete"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn put_member_skills_idempotent() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "put-skills").await;
    let agent = seed_member(&pool, tenant, "agent@putskills.test", "admin").await;
    let skill_a = seed_skill(&pool, tenant, "a").await;
    let skill_b = seed_skill(&pool, tenant, "b").await;

    let put_resp = send_put(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/members/{}/skills", agent.membership_id),
        &serde_json::json!({"skillIds": [skill_a, skill_b]}),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::OK);

    // Idempotent second call
    let put_resp2 = send_put(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/members/{}/skills", agent.membership_id),
        &serde_json::json!({"skillIds": [skill_a, skill_b]}),
    )
    .await;
    assert_eq!(put_resp2.status(), StatusCode::OK);

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agent_skills WHERE tenant_id = $1 AND membership_id = $2",
    )
    .bind(tenant)
    .bind(agent.membership_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn unknown_skill_id_on_member_skills_returns_422() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "unknown-mem-skills").await;
    let agent = seed_member(&pool, tenant, "agent@unknown.test", "admin").await;
    let fake_id = Uuid::new_v4();

    let resp = send_put(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/members/{}/skills", agent.membership_id),
        &serde_json::json!({"skillIds": [fake_id]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn without_members_manage_returns_403_for_skill_management() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "403-skills").await;
    let viewer = seed_member(&pool, tenant, "viewer@403.test", "viewer").await;
    let skill = seed_skill(&pool, tenant, "test").await;

    // Viewer tries to delete a skill
    let resp = send_delete(
        &state,
        viewer.user_id,
        tenant,
        &format!("/api/v1/tenant/skills/{skill}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Viewer tries to set member skills
    let resp = send_put(
        &state,
        viewer.user_id,
        tenant,
        &format!("/api/v1/tenant/members/{}/skills", viewer.membership_id),
        &serde_json::json!({"skillIds": []}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn tenant_isolation_skills() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant_a = seed_tenant(&pool, "iso-skills-a").await;
    let tenant_b = seed_tenant(&pool, "iso-skills-b").await;
    let member_a = seed_member(&pool, tenant_a, "member@iso-a.test", "admin").await;
    let _member_b = seed_member(&pool, tenant_b, "member@iso-b.test", "agent").await;
    let _skill_a = seed_skill(&pool, tenant_a, "unique-a").await;
    let _skill_b = seed_skill(&pool, tenant_b, "unique-b").await;

    let list_a =
        body_json(send_get(&state, member_a.user_id, tenant_a, "/api/v1/tenant/skills").await)
            .await;
    let names_a: Vec<String> = list_a["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names_a.contains(&"unique-a".to_string()));
    assert!(!names_a.contains(&"unique-b".to_string()));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn each_skill_mutation_writes_audit() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "audit-skills").await;
    let member = seed_member(&pool, tenant, "member@audit-skill.test", "admin").await;

    let audit_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs")
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();

    let create_resp = send_post(
        &state,
        member.user_id,
        tenant,
        "/api/v1/tenant/skills",
        &serde_json::json!({"name": "audited-skill"}),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let skill_id: Uuid = body_json(create_resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    send(
        &state,
        json_patch(
            &format!("/api/v1/tenant/skills/{skill_id}"),
            member.user_id,
            tenant,
            serde_json::json!({"name": "renamed-skill"}),
        ),
    )
    .await;

    send_delete(
        &state,
        member.user_id,
        tenant,
        &format!("/api/v1/tenant/skills/{skill_id}"),
    )
    .await;

    let audit_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs")
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert!(
        audit_after >= audit_before + 3,
        "create+rename+delete should write 3+ audit rows"
    );
}

// ===========================================================================
// T067: Escalation Banner (US5)
// ===========================================================================

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn get_conversation_embeds_escalation() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "embed-esc").await;
    let agent = seed_member(&pool, tenant, "agent@embed.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    // Not escalated → null
    let detail = get_conversation(&state, agent.user_id, tenant, conv).await;
    assert!(
        detail["escalation"].is_null(),
        "never-escalated must be null"
    );

    // Escalate
    let esc_resp = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "embed test"}),
    )
    .await;
    assert_eq!(
        esc_resp.status(),
        StatusCode::CREATED,
        "escalate failed: {:?}",
        body_json(esc_resp).await
    );

    // Now has escalation
    let detail2 = get_conversation(&state, agent.user_id, tenant, conv).await;
    assert!(
        detail2["escalation"].is_object(),
        "escalated must have escalation object"
    );
    assert_eq!(detail2["escalation"]["status"], "assigned");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn patch_assignee_escalated_conversation_relabels() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "patch-relabel").await;
    let agent_a = seed_member(&pool, tenant, "agent-a@relabel.test", "agent").await;
    let agent_b = seed_member(&pool, tenant, "agent-b@relabel.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent_a.membership_id, "available").await;
    seed_availability(&pool, tenant, agent_b.membership_id, "available").await;
    let _guard_a = connect_presence(&state, agent_a.user_id, tenant).await;
    let _guard_b = connect_presence(&state, agent_b.user_id, tenant).await;

    // Escalate
    let esc_resp = send_post(
        &state,
        agent_a.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "relabel test"}),
    )
    .await;
    assert_eq!(esc_resp.status(), StatusCode::CREATED);
    let esc_body = body_json(esc_resp).await;
    let original_assignee = esc_body["routing"]["assignedMembershipId"]
        .as_str()
        .unwrap()
        .to_string();

    // PATCH assignee to the other agent
    let target = if original_assignee == agent_a.membership_id.to_string() {
        agent_b.membership_id
    } else {
        agent_a.membership_id
    };
    let version = current_conversation_version(tenant, conv).await;
    let patch_resp = send(
        &state,
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv}"),
            agent_a.user_id,
            tenant,
            serde_json::json!({"assigned_membership_id": target, "version": version}),
        ),
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);

    // Process outbox
    process_outbox(&state).await;

    // Check escalation relabeled
    let routing_reason: Option<String> = sqlx::query_scalar(
        "SELECT routing_reason FROM escalations \
         WHERE tenant_id = $1 AND conversation_id = $2 AND status = 'assigned' \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_optional(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(routing_reason.as_deref(), Some("manual_reassignment"));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn successive_manual_reassignments_update_assignee_and_clock_once() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "successive-reassignment").await;
    let b = seed_member(&pool, tenant, "b@successive.test", "agent").await;
    let c = seed_member(&pool, tenant, "c@successive.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Customer", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    let response = send_post(
        &state,
        b.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "reassignment"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let id: Uuid = body_json(response).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let event = |old, new| {
        serde_json::json!({"tenantId": tenant, "conversationId": conv,
        "oldMembershipId": old, "newMembershipId": new})
    };
    insert_escalation_event(
        tenant,
        conv,
        "conversation.assignment_changed",
        event(None, Some(b.membership_id)),
    )
    .await;
    process_outbox(&state).await;
    let count = fetch_audit_count(&pool, "escalation.assigned", id).await;
    let payload = event(Some(b.membership_id), Some(c.membership_id));
    insert_escalation_event(
        tenant,
        conv,
        "conversation.assignment_changed",
        payload.clone(),
    )
    .await;
    process_outbox(&state).await;
    let assigned: Uuid = sqlx::query_scalar(
        "SELECT assigned_membership_id FROM escalations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(assigned, c.membership_id);
    let clock: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT last_assigned_at FROM agent_availability WHERE tenant_id = $1 AND membership_id = $2")
        .bind(tenant).bind(c.membership_id).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(
        fetch_audit_count(&pool, "escalation.assigned", id).await,
        count + 1
    );
    insert_escalation_event(tenant, conv, "conversation.assignment_changed", payload).await;
    process_outbox(&state).await;
    let replay_clock: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT last_assigned_at FROM agent_availability WHERE tenant_id = $1 AND membership_id = $2")
        .bind(tenant).bind(c.membership_id).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(clock, replay_clock);
    assert_eq!(
        fetch_audit_count(&pool, "escalation.assigned", id).await,
        count + 1
    );
    insert_escalation_event(
        tenant,
        conv,
        "conversation.assignment_changed",
        event(Some(c.membership_id), None),
    )
    .await;
    process_outbox(&state).await;
    let assigned_after_null: Uuid = sqlx::query_scalar(
        "SELECT assigned_membership_id FROM escalations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(assigned_after_null, c.membership_id);
    assert_eq!(
        fetch_audit_count(&pool, "escalation.assigned", id).await,
        count + 1
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn manual_claim_acquires_routing_lock_before_updating() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let tenant = seed_tenant(&pool, "claim-routing-lock").await;
    let mut holder = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    escalations::queries::take_tenant_routing_lock_in_tx(&mut holder, tenant)
        .await
        .unwrap();
    let mut claimant = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("SET LOCAL lock_timeout = '300ms'")
        .execute(&mut **claimant)
        .await
        .unwrap();
    let result = escalations::routing::claim_in_tx(
        &mut claimant,
        tenant,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    )
    .await;
    assert!(
        matches!(result, Err(escalations::routing::ClaimError::Internal(_))),
        "claim must wait for the tenant lock: {result:?}"
    );
    drop(claimant);
    holder.commit().await.unwrap();
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn resolved_outbox_consumer_waits_for_routing_lock_before_closing_claimed_escalation() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "moh204-close-order").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation =
        seed_conversation(&seed, tenant, customer, "web_chat", "resolved", None).await;
    let escalation: Uuid = sqlx::query_scalar(
        "INSERT INTO escalations (tenant_id, conversation_id, status, reason) \
         VALUES ($1, $2, 'queued', 'MOH-204') RETURNING id",
    )
    .bind(tenant)
    .bind(conversation)
    .fetch_one(&seed)
    .await
    .unwrap();
    insert_escalation_event(
        tenant,
        conversation,
        "conversation.status_changed",
        serde_json::json!({"conversationId": conversation, "oldStatus": "open", "newStatus": "resolved"}),
    )
    .await;

    let claimant = seed_user(&seed, "moh204-close-claimant@test").await;
    let membership_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role, status) \
         VALUES ($1, $2, 'agent', 'active') RETURNING id",
    )
    .bind(tenant)
    .bind(claimant)
    .fetch_one(&seed)
    .await
    .unwrap();

    let mut holder = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    escalations::queries::take_tenant_routing_lock_in_tx(&mut holder, tenant)
        .await
        .unwrap();
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(holder.conn())
        .await
        .unwrap();
    let state = app_state(pool.clone());
    let consumer = tokio::spawn(async move {
        escalations::events::process_escalation_outbox_once(&state.db, &state.escalations).await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(holder_pid)
            .fetch_one(&pool)
            .await
            .unwrap();
            if blocked { break; }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("closure consumer should block on the routing lock");

    let result =
        escalations::routing::claim_in_tx(&mut holder, tenant, escalation, membership_id, claimant)
            .await;
    assert!(result.is_ok(), "claim failed: {result:?}");
    holder.commit().await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(5), consumer)
        .await
        .expect("closure consumer should finish after routing lock release")
        .unwrap()
        .unwrap());
    let status: String =
        sqlx::query_scalar("SELECT status FROM escalations WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(escalation)
            .fetch_one(&seed)
            .await
            .unwrap();
    assert_eq!(status, "closed");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn routing_engine_origin_does_not_relabel() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "no-relabel").await;
    let agent = seed_member(&pool, tenant, "agent@norelabel.test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Cust", None, None).await;
    let conv = seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    // Escalate (origin = "escalations")
    send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{conv}/escalate"),
        &serde_json::json!({"reason": "no relabel"}),
    )
    .await;

    // Process outbox
    process_outbox(&state).await;

    // Routing reason should still be skill_match (or load_fallback), NOT manual_reassignment
    let routing_reason: String = sqlx::query_scalar(
        "SELECT routing_reason FROM escalations \
         WHERE tenant_id = $1 AND conversation_id = $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_ne!(routing_reason, "manual_reassignment");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn cross_tenant_conversation_detail_404() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant_a = seed_tenant(&pool, "detail-404-a").await;
    let tenant_b = seed_tenant(&pool, "detail-404-b").await;
    let admin_a = seed_admin(&pool, tenant_a, "admin@detail-a.test").await;
    let customer_a = seed_customer(&pool, tenant_a, "Cust", None, None).await;
    let conv_a = seed_conversation(&pool, tenant_a, customer_a, "web_chat", "open", None).await;

    let _ = admin_a;
    // tenant_b's admin looks up tenant_a's conversation -> 404 (see above).
    let admin_b = seed_admin(&pool, tenant_b, "admin@detail-b.test").await;
    let resp = send_get(
        &state,
        admin_b.user_id,
        tenant_b,
        &format!("/api/v1/tenant/conversations/{conv_a}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn routing_capacity_api_validates_authorizes_isolates_and_audits() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant_a = seed_tenant(&pool, "capacity-api-a").await;
    let tenant_b = seed_tenant(&pool, "capacity-api-b").await;
    let admin_a = seed_admin(&pool, tenant_a, "capacity-admin-a@test").await;
    let admin_b = seed_admin(&pool, tenant_b, "capacity-admin-b@test").await;
    let agent_a = seed_member(&pool, tenant_a, "capacity-agent-a@test", "agent").await;
    let viewer = seed_member(&pool, tenant_a, "capacity-viewer@test", "viewer").await;
    let base = "/api/v1/tenant/routing/capacity";

    let response = send_get(&state, admin_a.user_id, tenant_a, base).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["default_capacity"], 10);
    let listed = body["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .find(|agent| agent["membership_id"] == agent_a.membership_id.to_string())
        .expect("active agent listed");
    assert_eq!(listed["display_name"], "Escalations Test User");
    assert_eq!(listed["override"], serde_json::Value::Null);
    assert_eq!(listed["effective"], 10);
    assert_eq!(listed["open_load"], 0);

    let response = send_get(&state, viewer.user_id, tenant_a, base).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = send_put(
        &state,
        viewer.user_id,
        tenant_a,
        &format!("{base}/default"),
        &serde_json::json!({"default_capacity": 3}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    for invalid in [0, -1, 201] {
        let response = send_put(
            &state,
            admin_a.user_id,
            tenant_a,
            &format!("{base}/default"),
            &serde_json::json!({"default_capacity": invalid}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = send_put(
        &state,
        admin_a.user_id,
        tenant_a,
        &format!("{base}/default"),
        &serde_json::json!({"default_capacity": 3}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["default_capacity"], 3);

    for invalid in [-1, 201] {
        let response = send_put(
            &state,
            admin_a.user_id,
            tenant_a,
            &format!("{base}/agents/{}", agent_a.membership_id),
            &serde_json::json!({"capacity": invalid}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = send_put(
        &state,
        admin_a.user_id,
        tenant_a,
        &format!("{base}/agents/{}", agent_a.membership_id),
        &serde_json::json!({"capacity": 0}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let listed = body["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .find(|agent| agent["membership_id"] == agent_a.membership_id.to_string())
        .expect("active agent listed");
    assert_eq!(listed["override"], 0);
    assert_eq!(listed["effective"], 0);

    let response = send_put(
        &state,
        admin_a.user_id,
        tenant_a,
        &format!("{base}/agents/{}", agent_a.membership_id),
        &serde_json::json!({"capacity": null}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let listed = body["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .find(|agent| agent["membership_id"] == agent_a.membership_id.to_string())
        .expect("active agent listed");
    assert_eq!(listed["override"], serde_json::Value::Null);
    assert_eq!(listed["effective"], 3);

    let missing = Uuid::new_v4();
    let response = send_put(
        &state,
        admin_a.user_id,
        tenant_a,
        &format!("{base}/agents/{missing}"),
        &serde_json::json!({"capacity": 4}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = send_put(
        &state,
        admin_b.user_id,
        tenant_b,
        &format!("{base}/agents/{}", agent_a.membership_id),
        &serde_json::json!({"capacity": 4}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let audit_rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT resource_id, details FROM audit_logs \
         WHERE tenant_id = $1 AND action = 'routing.capacity_changed' ORDER BY created_at",
    )
    .bind(tenant_a)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(audit_rows.len(), 3);
    assert!(audit_rows.iter().all(
        |(resource_id, details)| resource_id == &tenant_a.to_string()
            || resource_id == &agent_a.membership_id.to_string()
                && details["membership_id"] == agent_a.membership_id.to_string()
    ));
    let audit_text =
        serde_json::Value::Array(audit_rows.into_iter().map(|(_, details)| details).collect())
            .to_string();
    assert!(!audit_text.contains("Escalations Test User"));
    assert!(!audit_text.contains("capacity-agent-a@test"));
}

async fn insert_escalation_event(
    tenant_id: Uuid,
    conversation_id: Uuid,
    event_type: &str,
    payload: serde_json::Value,
) {
    sqlx::query(
        "INSERT INTO outbox_events \
         (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at) \
         VALUES ($1, 'conversation', $2, $3, $4, $5, now())",
    )
    .bind(Uuid::new_v4())
    .bind(conversation_id.to_string())
    .bind(tenant_id)
    .bind(event_type)
    .bind(payload)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn capacity_increase_and_freed_load_drain_queue_in_order_without_loss() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "capacity-drain").await;
    let admin = seed_admin(&pool, tenant, "capacity-drain-admin@test").await;
    let agent = seed_member(&pool, tenant, "capacity-drain-agent@test", "agent").await;
    let reassignment_target =
        seed_member(&pool, tenant, "capacity-drain-target@test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Capacity customer", None, None).await;
    let initial_conversation = seed_conversation(
        &pool,
        tenant,
        customer,
        "web_chat",
        "open",
        Some(agent.membership_id),
    )
    .await;
    let queued_conversations = [
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
    ];
    let third_conversation =
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await;
    sqlx::query("INSERT INTO routing_settings (tenant_id, default_capacity) VALUES ($1, 1)")
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_availability (tenant_id, membership_id, state, capacity_override) \
         VALUES ($1, $2, 'available', 1)",
    )
    .bind(tenant)
    .bind(agent.membership_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    seed_availability(&pool, tenant, reassignment_target.membership_id, "away").await;
    let _guard = connect_presence(&state, agent.user_id, tenant).await;

    let mut created_ids = Vec::new();
    for conversation_id in queued_conversations {
        let response = send_post(
            &state,
            agent.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conversation_id}/escalate"),
            &serde_json::json!({"reason": "full agent"}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = body_json(response).await;
        assert_eq!(body["status"], "queued");
        created_ids.push(body["id"].as_str().unwrap().parse::<Uuid>().unwrap());
    }

    let response = send_put(
        &state,
        admin.user_id,
        tenant,
        &format!(
            "/api/v1/tenant/routing/capacity/agents/{}",
            agent.membership_id
        ),
        &serde_json::json!({"capacity": 2}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let agent_capacity = body["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .find(|capacity| capacity["membership_id"] == agent.membership_id.to_string())
        .expect("updated agent capacity listed");
    assert_eq!(agent_capacity["open_load"], 2);
    let statuses: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, status FROM escalations WHERE tenant_id = $1 \
         AND conversation_id = ANY($2) ORDER BY escalated_at ASC, id ASC",
    )
    .bind(tenant)
    .bind(queued_conversations.to_vec())
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses[0], (created_ids[0], "assigned".to_owned()));
    assert_eq!(statuses[1], (created_ids[1], "queued".to_owned()));
    let totals: (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE status = 'assigned'), \
                COUNT(*) FILTER (WHERE status = 'queued'), COUNT(*) \
         FROM escalations WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(totals, (1, 1, 2));

    sqlx::query("UPDATE conversations SET status = 'resolved' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(initial_conversation)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    insert_escalation_event(
        tenant,
        initial_conversation,
        "conversation.status_changed",
        serde_json::json!({
            "tenantId": tenant,
            "conversationId": initial_conversation,
            "oldStatus": "open",
            "newStatus": "resolved"
        }),
    )
    .await;
    process_outbox(&state).await;
    let second_status: String =
        sqlx::query_scalar("SELECT status FROM escalations WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(created_ids[1])
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(second_status, "assigned");

    let response = send_post(
        &state,
        agent.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{third_conversation}/escalate"),
        &serde_json::json!({"reason": "wait for reassignment"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let third_body = body_json(response).await;
    assert_eq!(third_body["status"], "queued");
    let third_id = Uuid::parse_str(third_body["id"].as_str().unwrap()).unwrap();

    let first_assigned_conversation: Uuid = sqlx::query_scalar(
        "SELECT conversation_id FROM escalations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(created_ids[0])
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET assigned_membership_id = $1 \
         WHERE tenant_id = $2 AND id = $3",
    )
    .bind(reassignment_target.membership_id)
    .bind(tenant)
    .bind(first_assigned_conversation)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    insert_escalation_event(
        tenant,
        first_assigned_conversation,
        "conversation.assignment_changed",
        serde_json::json!({
            "tenantId": tenant,
            "conversationId": first_assigned_conversation,
            "oldMembershipId": agent.membership_id,
            "newMembershipId": reassignment_target.membership_id
        }),
    )
    .await;
    process_outbox(&state).await;
    let third_status: String =
        sqlx::query_scalar("SELECT status FROM escalations WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(third_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(third_status, "assigned");
    let assignments: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, status, assigned_membership_id FROM escalations WHERE tenant_id = $1 \
         ORDER BY escalated_at ASC, id ASC",
    )
    .bind(tenant)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(assignments.len(), 3);
    assert!(assignments
        .iter()
        .all(|(_, status, _)| status == "assigned"));
    assert_eq!(assignments[0].2, Some(reassignment_target.membership_id));
    assert_eq!(assignments[1].2, Some(agent.membership_id));
    assert_eq!(assignments[2].2, Some(agent.membership_id));
    let current_load: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM conversations WHERE tenant_id = $1 \
         AND assigned_membership_id = $2 AND status IN ('open', 'pending') AND deleted_at IS NULL",
    )
    .bind(tenant)
    .bind(agent.membership_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(current_load, 2, "the original member must stop at capacity");
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn concurrent_escalations_respect_each_agent_capacity_and_preserve_queue_total() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let state = app_state(pool.clone());
    let tenant = seed_tenant(&pool, "capacity-concurrent").await;
    let agent_a = seed_member(&pool, tenant, "capacity-concurrent-a@test", "agent").await;
    let agent_b = seed_member(&pool, tenant, "capacity-concurrent-b@test", "agent").await;
    let customer = seed_customer(&pool, tenant, "Concurrent capacity", None, None).await;
    let conversations = [
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
        seed_conversation(&pool, tenant, customer, "web_chat", "open", None).await,
    ];
    sqlx::query("INSERT INTO routing_settings (tenant_id, default_capacity) VALUES ($1, 1)")
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_availability (tenant_id, membership_id, state, capacity_override) \
         VALUES ($1, $2, 'available', 2)",
    )
    .bind(tenant)
    .bind(agent_b.membership_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    seed_availability(&pool, tenant, agent_a.membership_id, "available").await;
    let _guard_a = connect_presence(&state, agent_a.user_id, tenant).await;
    let _guard_b = connect_presence(&state, agent_b.user_id, tenant).await;

    let state_ref = &state;
    let user_id = agent_a.user_id;
    let requests = conversations.map(|conversation_id| async move {
        let uri = format!("/api/v1/tenant/conversations/{conversation_id}/escalate");
        let payload = serde_json::json!({"reason": "concurrent capacity"});
        send_post(state_ref, user_id, tenant, &uri, &payload).await
    });
    let responses = futures::future::join_all(requests).await;
    let mut created_ids = Vec::new();
    for response in responses {
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = body_json(response).await;
        created_ids.push(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap());
    }

    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE status = 'assigned'), \
                COUNT(*) FILTER (WHERE status = 'queued'), COUNT(*) \
         FROM escalations WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(counts, (3, 1, 4));

    let loads: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT assigned_membership_id, COUNT(*)::bigint FROM conversations \
         WHERE tenant_id = $1 AND assigned_membership_id = ANY($2) \
           AND status IN ('open', 'pending') AND deleted_at IS NULL \
         GROUP BY assigned_membership_id",
    )
    .bind(tenant)
    .bind(vec![agent_a.membership_id, agent_b.membership_id])
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    for (membership_id, load) in &loads {
        let cap = if *membership_id == agent_b.membership_id {
            2
        } else {
            1
        };
        assert!(
            *load <= cap,
            "member {membership_id} has load {load} > {cap}"
        );
    }
    assert_eq!(loads.iter().map(|(_, load)| load).sum::<i64>(), 3);
    assert_eq!(
        i64::try_from(created_ids.len()).unwrap(),
        counts.0 + counts.1
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_settings_validate_permissions_audit_and_snapshot_deadlines() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "SLA").await;
    let other = seed_tenant(&seed, "Other SLA").await;
    let admin = seed_admin(&seed, tenant, "sla-admin@example.test").await;
    let agent = seed_member(&seed, tenant, "sla-agent@example.test", "agent").await;
    let state = app_state(pool.clone());
    let settings = serde_json::json!({"first_response_target_seconds": 60, "resolution_target_seconds": 120, "pause_while_waiting_on_customer": true});
    assert_eq!(
        send_get(&state, agent.user_id, tenant, "/api/v1/tenant/sla")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        send_put(
            &state,
            agent.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &settings
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for target in ["first_response_target_seconds", "resolution_target_seconds"] {
        for invalid in [0, 59, 2_592_001] {
            let mut bad = settings.clone();
            bad[target] = invalid.into();
            assert_eq!(
                send_put(&state, admin.user_id, tenant, "/api/v1/tenant/sla", &bad)
                    .await
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }
    assert_eq!(
        send_put(
            &state,
            admin.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &settings
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_ne!(
        send_get(&state, admin.user_id, other, "/api/v1/tenant/sla")
            .await
            .status(),
        StatusCode::OK
    );
    let customer = seed_customer(&seed, tenant, "SLA customer", None, None).await;
    let conv = seed_conversation(&seed, tenant, customer, "widget", "open", None).await;
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conv}/escalate"),
            &serde_json::json!({"reason":"help"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let row: (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>, bool) = sqlx::query_as("SELECT escalated_at, first_response_due_at, resolution_due_at, sla_pause_enabled FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(conv).fetch_one(&seed).await.unwrap();
    assert_eq!((row.1 - row.0).num_seconds(), 60);
    assert_eq!((row.2 - row.0).num_seconds(), 120);
    assert!(row.3);
    let off = serde_json::json!({"first_response_target_seconds":null,"resolution_target_seconds":null,"pause_while_waiting_on_customer":false});
    assert_eq!(
        send_put(&state, admin.user_id, tenant, "/api/v1/tenant/sla", &off)
            .await
            .status(),
        StatusCode::OK
    );
    let unchanged: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT first_response_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(unchanged, row.1);
    seed_availability(&pool, tenant, agent.membership_id, "available").await;
    let _presence = connect_presence(&state, agent.user_id, tenant).await;
    let off_conv = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let response = send_post(
        &state,
        admin.user_id,
        tenant,
        &format!("/api/v1/tenant/conversations/{off_conv}/escalate"),
        &serde_json::json!({"reason":"off"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(body_json(response).await["status"], "assigned");
    let off_due: (Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as("SELECT first_response_due_at,resolution_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(off_conv).fetch_one(&seed).await.unwrap();
    assert_eq!(off_due, (None, None));
    let changed = serde_json::json!({"first_response_target_seconds":120,"resolution_target_seconds":240,"pause_while_waiting_on_customer":false});
    assert_eq!(
        send_put(
            &state,
            admin.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &changed
        )
        .await
        .status(),
        StatusCode::OK
    );
    let next = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{next}/escalate"),
            &serde_json::json!({"reason":"changed"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let next_due: (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) = sqlx::query_as("SELECT escalated_at, first_response_due_at, resolution_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(next).fetch_one(&seed).await.unwrap();
    assert_eq!((next_due.1 - next_due.0).num_seconds(), 120);
    assert_eq!((next_due.2 - next_due.0).num_seconds(), 240);
    let audit: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT details FROM audit_logs WHERE tenant_id=$1 AND action='sla.settings_changed'",
    )
    .bind(tenant)
    .fetch_all(&seed)
    .await
    .unwrap();
    assert_eq!(audit.len(), 3);
    assert!(!format!("{audit:?}").contains("SLA customer"));
}

async fn seed_sla_row(
    seed: &sqlx::PgPool,
    tenant: Uuid,
    conversation: Uuid,
    status: &str,
    first_seconds: Option<i64>,
    resolution_seconds: Option<i64>,
    paused: bool,
) -> Uuid {
    let assigned = if status == "assigned" {
        Some(
            seed_member(
                seed,
                tenant,
                &format!("sla-agent-{}@test", Uuid::new_v4()),
                "agent",
            )
            .await
            .membership_id,
        )
    } else {
        None
    };
    sqlx::query_scalar("INSERT INTO escalations (tenant_id, conversation_id, reason, status, assigned_membership_id, routing_reason, assigned_at, first_response_due_at, resolution_due_at, sla_paused_at) VALUES ($1,$2,'sla test',$3,$4,CASE WHEN $4::uuid IS NULL THEN NULL ELSE 'manual_claim' END,CASE WHEN $4::uuid IS NULL THEN NULL ELSE now() END, CASE WHEN $5::bigint IS NULL THEN NULL ELSE now() + ($5 * interval '1 second') END, CASE WHEN $6::bigint IS NULL THEN NULL ELSE now() + ($6 * interval '1 second') END, CASE WHEN $7 THEN now() ELSE NULL END) RETURNING id")
        .bind(tenant).bind(conversation).bind(status).bind(assigned).bind(first_seconds).bind(resolution_seconds).bind(paused).fetch_one(seed).await.unwrap()
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_returns_only_active_escalations_with_deadlines() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla list active").await;
    let admin = seed_admin(&seed, tenant, "sla-active@test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let active = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let absent = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let closed = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let active_id = seed_sla_row(&seed, tenant, active, "assigned", Some(3600), None, false).await;
    seed_sla_row(&seed, tenant, absent, "assigned", None, None, false).await;
    seed_sla_row(&seed, tenant, closed, "closed", Some(3600), None, false).await;
    let response = send_get(
        &app_state(pool),
        admin.user_id,
        tenant,
        "/api/v1/tenant/escalations/sla",
    )
    .await;
    let status = response.status();
    let body = body_json(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["escalationId"], active_id.to_string());
    let pagination = body["pagination"].as_object().unwrap();
    assert_eq!(pagination.len(), 2);
    assert!(pagination.contains_key("nextCursor"));
    assert!(pagination.contains_key("hasMore"));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_filters_by_conversation_ids_and_ignores_other_tenants() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla filter").await;
    let other = seed_tenant(&seed, "sla filter other").await;
    let admin = seed_admin(&seed, tenant, "sla-filter@test").await;
    let c = seed_customer(&seed, tenant, "c", None, None).await;
    let own = seed_conversation(&seed, tenant, c, "web_chat", "open", None).await;
    seed_sla_row(&seed, tenant, own, "assigned", Some(600), None, false).await;
    let oc = seed_customer(&seed, other, "o", None, None).await;
    let foreign = seed_conversation(&seed, other, oc, "web_chat", "open", None).await;
    seed_sla_row(&seed, other, foreign, "assigned", Some(600), None, false).await;
    let state = app_state(pool);
    let url = format!("/api/v1/tenant/escalations/sla?conversationIds={own},{foreign}");
    let body = body_json(send_get(&state, admin.user_id, tenant, &url).await).await;
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["conversation"]["id"], own.to_string());
    let body = body_json(
        send_get(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/escalations/sla?conversationIds={foreign}"),
        )
        .await,
    )
    .await;
    assert_eq!(body["data"].as_array().unwrap().len(), 0);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_rejects_malformed_or_too_many_conversation_ids() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla bad ids").await;
    let admin = seed_admin(&seed, tenant, "sla-bad@test").await;
    let state = app_state(pool);
    for query in [
        "conversationIds=nope",
        &format!(
            "conversationIds={}",
            (0..101)
                .map(|_| Uuid::new_v4().to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
    ] {
        let response = send_get(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/escalations/sla?{query}"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert!(body.get("type").is_some() || body.get("error").is_some());
    }
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_orders_by_nearest_deadline_and_pages_every_row_once() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla pages").await;
    let admin = seed_admin(&seed, tenant, "sla-pages@test").await;
    let c = seed_customer(&seed, tenant, "c", None, None).await;
    let mut expected = Vec::new();
    for (seconds, paused, status) in [
        (300, false, "assigned"),
        (100, false, "assigned"),
        (100, false, "queued"),
        (500, false, "assigned"),
        (200, false, "assigned"),
        (400, false, "assigned"),
        (50, true, "queued"),
    ] {
        let conv = seed_conversation(&seed, tenant, c, "web_chat", "open", None).await;
        expected.push((
            seed_sla_row(&seed, tenant, conv, status, Some(seconds), None, paused).await,
            seconds,
            paused,
        ));
    }
    sqlx::query("UPDATE escalations SET first_response_due_at = now() + interval '100 seconds' WHERE id = ANY($1)")
        .bind(vec![expected[1].0, expected[2].0]).execute(&seed).await.unwrap();
    let mut tie_ids = [expected[1].0, expected[2].0];
    tie_ids.sort();
    let expected_order = vec![
        tie_ids[0],
        tie_ids[1],
        expected[4].0,
        expected[0].0,
        expected[5].0,
        expected[3].0,
        expected[6].0,
    ];
    let state = app_state(pool);
    let mut cursor: Option<String> = None;
    let mut actual = Vec::new();
    loop {
        let mut url = "/api/v1/tenant/escalations/sla?limit=2".to_string();
        if let Some(c) = cursor {
            url.push_str("&cursor=");
            url.push_str(&c);
        }
        let body = body_json(send_get(&state, admin.user_id, tenant, &url).await).await;
        actual.extend(
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| Uuid::parse_str(v["escalationId"].as_str().unwrap()).unwrap()),
        );
        if !body["pagination"]["hasMore"].as_bool().unwrap() {
            break;
        }
        cursor = Some(
            body["pagination"]["nextCursor"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert_eq!(
        actual, expected_order,
        "SLA pages must order by deadline then id, with paused rows last"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_reports_ok_at_risk_breached_and_paused_states() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla states").await;
    let admin = seed_admin(&seed, tenant, "sla-states@test").await;
    let c = seed_customer(&seed, tenant, "c", None, None).await;
    let mut ids = Vec::new();
    for (seconds, paused, status, has_breach) in [
        (3600, false, "assigned", false),
        (600, false, "queued", false),
        (0, false, "assigned", true),
        (3600, true, "assigned", false),
        (3600, true, "queued", true),
        (-60, false, "assigned", false),
    ] {
        let conv = seed_conversation(&seed, tenant, c, "web_chat", "open", None).await;
        let id = seed_sla_row(&seed, tenant, conv, status, Some(seconds), None, paused).await;
        if has_breach {
            sqlx::query("INSERT INTO sla_breaches (id,tenant_id,escalation_id,conversation_id,kind,due_at,breached_at) SELECT $1,$2,$3,$4,'first_response',now()-interval '1 minute',now() ").bind(Uuid::new_v4()).bind(tenant).bind(id).bind(conv).execute(&seed).await.unwrap();
        }
        ids.push(id);
    }
    let body = body_json(
        send_get(
            &app_state(pool),
            admin.user_id,
            tenant,
            "/api/v1/tenant/escalations/sla?limit=10",
        )
        .await,
    )
    .await;
    let states: std::collections::HashMap<String, String> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["escalationId"].as_str().unwrap().to_string(),
                v["state"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(states[&ids[0].to_string()], "ok");
    assert_eq!(states[&ids[1].to_string()], "at_risk");
    assert_eq!(states[&ids[2].to_string()], "breached");
    assert_eq!(states[&ids[3].to_string()], "paused");
    assert_eq!(
        states[&ids[4].to_string()],
        "breached",
        "a recorded breach takes precedence over paused"
    );
    assert_eq!(
        states[&ids[5].to_string()],
        "breached",
        "elapsed deadlines breach before the sweeper runs"
    );
    assert_eq!(
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["escalationId"] == ids[3].to_string())
            .unwrap()["paused"],
        true
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_requires_authentication_and_tenant_membership() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla auth").await;
    let other = seed_tenant(&seed, "sla auth other").await;
    let outsider = seed_member(&seed, other, "sla-outsider@test", "viewer").await;
    let member = seed_member(&seed, tenant, "sla-member@test", "viewer").await;
    let state = app_state(pool);
    let req = Request::builder()
        .uri("/api/v1/tenant/escalations/sla")
        .method(Method::GET)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&state, req).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        send_get(
            &state,
            outsider.user_id,
            tenant,
            "/api/v1/tenant/escalations/sla"
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let response = send_get(
        &state,
        member.user_id,
        tenant,
        "/api/v1/tenant/escalations/sla",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_list_never_leaks_another_tenants_escalations() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let a = seed_tenant(&seed, "sla tenant a").await;
    let b = seed_tenant(&seed, "sla tenant b").await;
    let admin = seed_admin(&seed, b, "sla-b-admin@test").await;
    let c = seed_customer(&seed, a, "c", None, None).await;
    let conv = seed_conversation(&seed, a, c, "web_chat", "open", None).await;
    seed_sla_row(&seed, a, conv, "assigned", Some(600), None, false).await;
    let body = body_json(
        send_get(
            &app_state(pool),
            admin.user_id,
            b,
            "/api/v1/tenant/escalations/sla",
        )
        .await,
    )
    .await;
    assert_eq!(body["data"].as_array().unwrap().len(), 0);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_replies_and_resolution_clear_their_deadlines() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "reply SLA").await;
    let admin = seed_admin(&seed, tenant, "sla-reply@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conv = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let state = app_state(pool.clone());
    let settings = serde_json::json!({"first_response_target_seconds":60,"resolution_target_seconds":120,"pause_while_waiting_on_customer":false});
    assert_eq!(
        send_put(
            &state,
            admin.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &settings
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conv}/escalate"),
            &serde_json::json!({"reason":"help"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    for kind in ["note", "reply"] {
        assert_eq!(
            send_post(
                &state,
                admin.user_id,
                tenant,
                &format!("/api/v1/tenant/conversations/{conv}/messages"),
                &serde_json::json!({"kind":kind,"body":"hello"})
            )
            .await
            .status(),
            StatusCode::OK
        );
        process_outbox(&state).await;
        let row: (Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as("SELECT first_response_due_at, first_response_met_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(conv).fetch_one(&seed).await.unwrap();
        assert_eq!(row.0.is_none(), kind == "reply");
        assert_eq!(row.1.is_some(), kind == "reply");
    }
    let version = current_conversation_version(tenant, conv).await;
    let response = send(
        &state,
        json_patch(
            &format!("/api/v1/tenant/conversations/{conv}"),
            admin.user_id,
            tenant,
            serde_json::json!({"status":"resolved", "version": version}),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    process_outbox(&state).await;
    let due: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT resolution_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(due.is_none());
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_sweeper_is_idempotent_across_concurrent_runs_and_restart() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sweep SLA").await;
    let manager = seed_admin(&seed, tenant, "sla-manager@example.test").await;
    let agent = seed_member(&seed, tenant, "sla-assignee@example.test", "agent").await;
    let viewer = seed_member(&seed, tenant, "sla-viewer@example.test", "viewer").await;
    let other = seed_tenant(&seed, "other SLA").await;
    let other_admin = seed_admin(&seed, other, "sla-other@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conv = seed_conversation(
        &seed,
        tenant,
        customer,
        "web_chat",
        "open",
        Some(viewer.membership_id),
    )
    .await;
    let escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id, conversation_id, reason, status, assigned_membership_id, routing_reason, assigned_at, first_response_due_at, resolution_due_at) VALUES ($1,$2,'help','assigned',$3,'manual_claim',now(),now()-interval '1 minute',now()-interval '1 minute') RETURNING id").bind(tenant).bind(conv).bind(agent.membership_id).fetch_one(&seed).await.unwrap();
    let (a, b) = tokio::join!(
        escalations::sla_sweeper::sweep(&pool),
        escalations::sla_sweeper::sweep(&pool)
    );
    a.unwrap();
    b.unwrap();
    escalations::sla_sweeper::sweep(&pool).await.unwrap();
    // A replay with stale deadline markers models recovery from duplicated work. The unique
    // breach record must still prevent another event and notification request.
    sqlx::query("UPDATE escalations SET first_response_breached_at = NULL, resolution_breached_at = NULL WHERE tenant_id = $1 AND id = $2")
        .bind(tenant).bind(escalation).execute(&seed).await.unwrap();
    escalations::sla_sweeper::sweep(&pool).await.unwrap();
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sla_breaches WHERE tenant_id=$1 AND escalation_id=$2",
    )
    .bind(tenant)
    .bind(escalation)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(rows, 2);
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox_events WHERE tenant_id=$1 AND event_type='sla.breached' AND aggregate_id=$2").bind(tenant.to_string()).bind(escalation.to_string()).fetch_one(&seed).await.unwrap();
    assert_eq!(events, 2);
    let state = app_state(pool.clone());
    while notifications::worker::process_notification_outbox_once(&pool, &state.escalations)
        .await
        .unwrap()
    {}
    let recipients: Vec<Uuid> = sqlx::query_scalar("SELECT recipient_membership_id FROM notifications WHERE tenant_id=$1 AND kind='sla.breached' ORDER BY recipient_membership_id").bind(tenant).fetch_all(&seed).await.unwrap();
    assert_eq!(recipients.len(), 4);
    assert_eq!(
        recipients
            .iter()
            .filter(|id| **id == manager.membership_id)
            .count(),
        2
    );
    assert_eq!(
        recipients
            .iter()
            .filter(|id| **id == viewer.membership_id)
            .count(),
        2
    );
    assert!(!recipients.contains(&agent.membership_id));
    assert!(!recipients.contains(&other_admin.membership_id));
    let sla_subject_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM notifications WHERE tenant_id=$1 AND subject_type='conversation' AND subject_id=$2 AND kind='sla.breached'")
        .bind(tenant).bind(conv).fetch_one(&seed).await.unwrap();
    assert_eq!(sla_subject_rows, 4);
    let unrelated_notification: Uuid = sqlx::query_scalar("INSERT INTO notifications (tenant_id,recipient_membership_id,kind,title,subject_type,subject_id,dedupe_key) VALUES ($1,$2,'escalation.new','Other conversation alert','conversation',$3,$4) RETURNING id")
        .bind(tenant).bind(manager.membership_id).bind(conv).bind(format!("unrelated:{conv}")).fetch_one(&seed).await.unwrap();
    let version = current_conversation_version(tenant, conv).await;
    assert_eq!(
        send(
            &state,
            json_patch(
                &format!("/api/v1/tenant/conversations/{conv}"),
                manager.user_id,
                tenant,
                serde_json::json!({"status":"resolved", "version": version})
            )
        )
        .await
        .status(),
        StatusCode::OK
    );
    process_outbox(&state).await;
    while notifications::worker::process_notification_outbox_once(&pool, &state.escalations)
        .await
        .unwrap()
    {}
    let states: Vec<(String, String)> = sqlx::query_as("SELECT kind,state FROM notifications WHERE tenant_id=$1 AND subject_type='conversation' AND subject_id=$2")
        .bind(tenant).bind(conv).fetch_all(&seed).await.unwrap();
    assert!(states
        .iter()
        .filter(|(kind, _)| kind == "sla.breached")
        .all(|(_, state)| state == "resolved"));
    let unrelated_state: String =
        sqlx::query_scalar("SELECT state FROM notifications WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(unrelated_notification)
            .fetch_one(&seed)
            .await
            .unwrap();
    assert_eq!(unrelated_state, "unread");
    let queued_conv = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let _queued: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id, conversation_id, reason, status, resolution_due_at) VALUES ($1,$2,'help','queued',now()-interval '1 minute') RETURNING id").bind(tenant).bind(queued_conv).fetch_one(&seed).await.unwrap();
    escalations::sla_sweeper::sweep(&pool).await.unwrap();
    while notifications::worker::process_notification_outbox_once(&pool, &state.escalations)
        .await
        .unwrap()
    {}
    let queued_recipients: Vec<Uuid> = sqlx::query_scalar("SELECT recipient_membership_id FROM notifications WHERE tenant_id=$1 AND subject_type='conversation' AND subject_id=$2 AND kind='sla.breached'").bind(tenant).bind(queued_conv).fetch_all(&seed).await.unwrap();
    assert_eq!(queued_recipients, vec![manager.membership_id]);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_breach_outbox_is_broadcast_and_removed() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "broadcast SLA breach").await;
    let admin = seed_admin(&seed, tenant, "sla-broadcast@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id,conversation_id,reason,status,first_response_due_at) VALUES ($1,$2,'help','queued',now()-interval '1 second') RETURNING id")
        .bind(tenant).bind(conversation).fetch_one(&seed).await.unwrap();
    let state = app_state(pool.clone());
    let (_guard, mut events) = state.escalations.connect(tenant, admin.membership_id);

    assert_eq!(escalations::sla_sweeper::sweep(&pool).await.unwrap(), 1);
    let event_id: Uuid = sqlx::query_scalar("SELECT id FROM outbox_events WHERE tenant_id=$1 AND event_type='sla.breached' AND aggregate_id=$2")
        .bind(tenant.to_string()).bind(escalation.to_string()).fetch_one(&seed).await.unwrap();
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );

    match events.try_recv().unwrap() {
        escalations::presence::Event::SlaBreached(payload) => {
            assert_eq!(payload["tenantId"], tenant.to_string());
            assert_eq!(payload["escalationId"], escalation.to_string());
            assert_eq!(payload["conversationId"], conversation.to_string());
            assert_eq!(payload["kind"], "first_response");
        }
        other => panic!("expected SLA breach event, got {other:?}"),
    }
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox_events WHERE id=$1")
        .bind(event_id)
        .fetch_one(&seed)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_sweeper_skips_busy_conversation_and_breaches_another() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "skip busy SLA conversation").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let busy = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let free = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let busy_escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id,conversation_id,reason,status,first_response_due_at) VALUES ($1,$2,'busy','queued',now()-interval '1 minute') RETURNING id")
        .bind(tenant).bind(busy).fetch_one(&seed).await.unwrap();
    let free_escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id,conversation_id,reason,status,first_response_due_at) VALUES ($1,$2,'free','queued',now()-interval '1 minute') RETURNING id")
        .bind(tenant).bind(free).fetch_one(&seed).await.unwrap();
    let mut blocker = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    assert!(
        conversations::directory::lock_for_update(blocker.conn(), tenant, busy)
            .await
            .unwrap()
    );

    assert_eq!(escalations::sla_sweeper::sweep(&pool).await.unwrap(), 1);
    let breached: Vec<Uuid> = sqlx::query_scalar(
        "SELECT escalation_id FROM sla_breaches WHERE tenant_id=$1 ORDER BY escalation_id",
    )
    .bind(tenant)
    .fetch_all(&seed)
    .await
    .unwrap();
    assert_eq!(breached, vec![free_escalation]);
    blocker.rollback().await.unwrap();
    let still_due: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT first_response_due_at FROM escalations WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(busy_escalation)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(still_due.is_some());
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn human_reply_timestamp_is_after_escalation_when_waiting_on_conversation_lock() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "reply waits for conversation lock").await;
    let admin = seed_admin(&seed, tenant, "sla-reply-lock@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id,conversation_id,reason,status) VALUES ($1,$2,'reply lock','queued') RETURNING id")
        .bind(tenant).bind(conversation).fetch_one(&seed).await.unwrap();
    let mut blocker = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    assert!(
        conversations::directory::lock_for_update(blocker.conn(), tenant, conversation)
            .await
            .unwrap()
    );

    let reply_pool = pool.clone();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let membership_id = admin.membership_id;
    let user_id = admin.user_id;
    let reply = tokio::spawn(async move {
        let mut tx = db::UnitOfWork::begin_for_tenant(&reply_pool, tenant)
            .await
            .unwrap();
        let transaction_started: chrono::DateTime<chrono::Utc> =
            sqlx::query_scalar("SELECT transaction_timestamp()")
                .fetch_one(tx.conn())
                .await
                .unwrap();
        started_tx.send(transaction_started).unwrap();
        let (message, _) = conversations::queries::add_message_in_tx(
            &mut tx,
            tenant,
            conversation,
            "reply",
            "The customer reply arrived after the escalation.",
            Some(membership_id),
            None,
            conversations::queries::ConversationActor::Staff {
                user_id,
                membership_id,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        message.created_at
    });
    let transaction_started = started_rx.await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let escalated_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("UPDATE escalations SET first_response_due_at=clock_timestamp()-interval '1 second',escalated_at=clock_timestamp() WHERE tenant_id=$1 AND id=$2 RETURNING escalated_at")
        .bind(tenant).bind(escalation).fetch_one(&seed).await.unwrap();
    assert!(escalated_at > transaction_started);
    blocker.commit().await.unwrap();
    let sent_at = reply.await.unwrap();
    assert!(sent_at >= escalated_at);

    let state = app_state(pool.clone());
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    let met: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT first_response_met_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(tenant)
    .bind(conversation)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(met, Some(sent_at));
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_pause_extends_deadlines_and_suppresses_sweeps() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "pause SLA").await;
    let admin = seed_admin(&seed, tenant, "sla-pause@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conv = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let state = app_state(pool.clone());
    let settings = serde_json::json!({"first_response_target_seconds":60,"resolution_target_seconds":120,"pause_while_waiting_on_customer":true});
    assert_eq!(
        send_put(
            &state,
            admin.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &settings
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conv}/escalate"),
            &serde_json::json!({"reason":"help"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let deadline: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT first_response_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&seed)
    .await
    .unwrap();
    let version = current_conversation_version(tenant, conv).await;
    assert_eq!(
        send(
            &state,
            json_patch(
                &format!("/api/v1/tenant/conversations/{conv}"),
                admin.user_id,
                tenant,
                serde_json::json!({"status":"pending", "version": version})
            )
        )
        .await
        .status(),
        StatusCode::OK
    );
    process_outbox(&state).await;
    let paused: bool = sqlx::query_scalar("SELECT sla_paused_at IS NOT NULL FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(conv).fetch_one(&seed).await.unwrap();
    assert!(paused);
    sqlx::query("UPDATE escalations SET sla_paused_at = sla_paused_at - interval '90 seconds', first_response_due_at = now() - interval '1 second' WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(conv).execute(&seed).await.unwrap();
    assert_eq!(escalations::sla_sweeper::sweep(&pool).await.unwrap(), 0);
    let version = current_conversation_version(tenant, conv).await;
    assert_eq!(
        send(
            &state,
            json_patch(
                &format!("/api/v1/tenant/conversations/{conv}"),
                admin.user_id,
                tenant,
                serde_json::json!({"status":"open", "version": version})
            )
        )
        .await
        .status(),
        StatusCode::OK
    );
    process_outbox(&state).await;
    let after: (Option<chrono::DateTime<chrono::Utc>>, chrono::DateTime<chrono::Utc>) = sqlx::query_as("SELECT sla_paused_at, first_response_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(conv).fetch_one(&seed).await.unwrap();
    assert!(after.0.is_none());
    assert!(after.1 > deadline);
    assert_eq!(escalations::sla_sweeper::sweep(&pool).await.unwrap(), 0);
    let without_pause = serde_json::json!({"first_response_target_seconds":60,"resolution_target_seconds":null,"pause_while_waiting_on_customer":false});
    assert_eq!(
        send_put(
            &state,
            admin.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &without_pause
        )
        .await
        .status(),
        StatusCode::OK
    );
    let second = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{second}/escalate"),
            &serde_json::json!({"reason":"without pause"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT first_response_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(tenant)
    .bind(second)
    .fetch_one(&seed)
    .await
    .unwrap();
    let version = current_conversation_version(tenant, second).await;
    assert_eq!(
        send(
            &state,
            json_patch(
                &format!("/api/v1/tenant/conversations/{second}"),
                admin.user_id,
                tenant,
                serde_json::json!({"status":"pending", "version": version})
            )
        )
        .await
        .status(),
        StatusCode::OK
    );
    process_outbox(&state).await;
    let unchanged: (Option<chrono::DateTime<chrono::Utc>>, chrono::DateTime<chrono::Utc>) = sqlx::query_as("SELECT sla_paused_at,first_response_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(second).fetch_one(&seed).await.unwrap();
    assert_eq!(unchanged, (None, before));
    sqlx::query("UPDATE escalations SET first_response_due_at=now()-interval '1 second' WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(second).execute(&seed).await.unwrap();
    assert_eq!(escalations::sla_sweeper::sweep(&pool).await.unwrap(), 1);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_concurrent_status_changes_are_processed_in_commit_order() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "sla commit order").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id,conversation_id,reason,status,first_response_due_at,sla_pause_enabled,sla_paused_at) VALUES ($1,$2,'ordered','queued',now()+interval '1 hour',true,NULL) RETURNING id").bind(tenant).bind(conversation).fetch_one(&seed).await.unwrap();
    let mut tx_a = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let mut tx_b = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    assert!(
        conversations::directory::lock_for_update(tx_b.conn(), tenant, conversation)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE conversations SET status='pending' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(conversation)
        .execute(tx_b.conn())
        .await
        .unwrap();
    sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at) VALUES ($1,'conversation',$2,$3,'conversation.status_changed',$4,clock_timestamp())").bind(Uuid::new_v4()).bind(conversation.to_string()).bind(tenant.to_string()).bind(serde_json::json!({"conversationId":conversation,"oldStatus":"open","newStatus":"pending"})).execute(tx_b.conn()).await.unwrap();
    tx_b.commit().await.unwrap();
    assert!(
        conversations::directory::lock_for_update(tx_a.conn(), tenant, conversation)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(conversation)
        .execute(tx_a.conn())
        .await
        .unwrap();
    sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at) VALUES ($1,'conversation',$2,$3,'conversation.status_changed',$4,clock_timestamp())").bind(Uuid::new_v4()).bind(conversation.to_string()).bind(tenant.to_string()).bind(serde_json::json!({"conversationId":conversation,"oldStatus":"pending","newStatus":"open"})).execute(tx_a.conn()).await.unwrap();
    tx_a.commit().await.unwrap();
    let state = app_state(pool.clone());
    process_outbox(&state).await;
    let paused: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT sla_paused_at FROM escalations WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(escalation)
            .fetch_one(&seed)
            .await
            .unwrap();
    assert!(
        paused.is_none(),
        "the later reopen must resume the SLA clock"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn dead_lettered_earlier_event_blocks_neither_sweep_nor_later_events() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "dead letter order").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let escalation: Uuid = sqlx::query_scalar("INSERT INTO escalations (tenant_id,conversation_id,reason,status,resolution_due_at) VALUES ($1,$2,'ordered','queued',now()-interval '1 minute') RETURNING id").bind(tenant).bind(conversation).fetch_one(&seed).await.unwrap();
    sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at,dead_lettered_at) VALUES ($1,'conversation',$2,$3,'conversation.status_changed',$4,now()-interval '2 minutes',now())").bind(Uuid::new_v4()).bind(conversation.to_string()).bind(tenant.to_string()).bind(serde_json::json!({"conversationId":conversation,"oldStatus":"open","newStatus":"pending"})).execute(&seed).await.unwrap();
    assert_eq!(escalations::sla_sweeper::sweep(&pool).await.unwrap(), 1);
    let later = Uuid::new_v4();
    sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at) VALUES ($1,'conversation',$2,$3,'conversation.human_reply',$4,clock_timestamp())").bind(later).bind(conversation.to_string()).bind(tenant.to_string()).bind(serde_json::json!({"conversationId":conversation,"sentAt":chrono::Utc::now().to_rfc3339()})).execute(&seed).await.unwrap();
    let state = app_state(pool.clone());
    while escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
        .await
        .unwrap()
    {}
    let later_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM outbox_events WHERE id=$1)")
            .bind(later)
            .fetch_one(&seed)
            .await
            .unwrap();
    let breached: bool = sqlx::query_scalar(
        "SELECT resolution_breached_at IS NOT NULL FROM escalations WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(escalation)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(!later_exists);
    assert!(breached);
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn escalation_consumer_dead_letters_the_twentieth_handler_failure() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "dead letter retry").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    sqlx::query("INSERT INTO escalations (tenant_id,conversation_id,reason,status) VALUES ($1,$2,'retry','queued')").bind(tenant).bind(conversation).execute(&seed).await.unwrap();
    let event_id = Uuid::new_v4();
    sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at,attempts) VALUES ($1,'conversation',$2,$3,'conversation.assignment_changed',$4,clock_timestamp(),19)")
        .bind(event_id).bind(conversation.to_string()).bind(tenant.to_string()).bind(serde_json::json!({"conversationId":conversation,"newMembershipId":Uuid::new_v4()})).execute(&seed).await.unwrap();
    let state = app_state(pool.clone());
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .is_err()
    );
    let row: (Option<chrono::DateTime<chrono::Utc>>, i32, Option<Uuid>) = sqlx::query_as(
        "SELECT dead_lettered_at,attempts,claim_token FROM outbox_events WHERE id=$1",
    )
    .bind(event_id)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(row.0.is_some());
    assert_eq!(row.1, 20);
    assert!(row.2.is_none());
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_late_reply_records_a_breach_before_clearing_deadline() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "late reply SLA").await;
    let admin = seed_admin(&seed, tenant, "sla-late@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conv = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let state = app_state(pool.clone());
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conv}/escalate"),
            &serde_json::json!({"reason":"help"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    sqlx::query("UPDATE escalations SET first_response_due_at=now()-interval '1 second' WHERE tenant_id=$1 AND conversation_id=$2").bind(tenant).bind(conv).execute(&seed).await.unwrap();
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conv}/messages"),
            &serde_json::json!({"kind":"reply","body":"late"})
        )
        .await
        .status(),
        StatusCode::OK
    );
    process_outbox(&state).await;
    let breaches: i64 = sqlx::query_scalar("SELECT count(*) FROM sla_breaches WHERE tenant_id=$1 AND conversation_id=$2 AND kind='first_response'").bind(tenant).bind(conv).fetch_one(&seed).await.unwrap();
    assert_eq!(breaches, 1);
    let due: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT first_response_due_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(tenant)
    .bind(conv)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(due.is_none());
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_consumer_skips_blocked_conversation_and_processes_other_tenant() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let blocked_tenant = seed_tenant(&seed, "blocked SLA").await;
    let other_tenant = seed_tenant(&seed, "independent SLA").await;
    let blocked_customer =
        seed_customer(&seed, blocked_tenant, "blocked customer", None, None).await;
    let blocked_conv = seed_conversation(
        &seed,
        blocked_tenant,
        blocked_customer,
        "web_chat",
        "open",
        None,
    )
    .await;
    let other_customer = seed_customer(&seed, other_tenant, "other customer", None, None).await;
    let other_conv = seed_conversation(
        &seed,
        other_tenant,
        other_customer,
        "web_chat",
        "open",
        None,
    )
    .await;
    for (tenant, conversation) in [(blocked_tenant, blocked_conv), (other_tenant, other_conv)] {
        sqlx::query("INSERT INTO escalations (tenant_id, conversation_id, reason, status, first_response_due_at, sla_pause_enabled) VALUES ($1,$2,'help','queued',now()+interval '1 minute',true)")
            .bind(tenant).bind(conversation).execute(&seed).await.unwrap();
    }
    insert_escalation_event(blocked_tenant, blocked_conv, "conversation.status_changed", serde_json::json!({"tenantId":blocked_tenant,"conversationId":blocked_conv,"oldStatus":"open","newStatus":"pending"})).await;
    let claim_token = Uuid::new_v4();
    let claimed: Uuid = sqlx::query_scalar("SELECT id FROM xtenant.outbox_claim($1,$2)")
        .bind(&["conversation.status_changed"][..])
        .bind(claim_token)
        .fetch_one(&pool)
        .await
        .unwrap();
    insert_escalation_event(blocked_tenant, blocked_conv, "conversation.human_reply", serde_json::json!({"tenantId":blocked_tenant,"conversationId":blocked_conv,"messageId":Uuid::new_v4(),"sentAt":chrono::Utc::now()})).await;
    insert_escalation_event(other_tenant, other_conv, "conversation.status_changed", serde_json::json!({"tenantId":other_tenant,"conversationId":other_conv,"oldStatus":"open","newStatus":"pending"})).await;
    let state = app_state(pool.clone());
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    let states: (bool, bool) = sqlx::query_as(
        "SELECT (SELECT sla_paused_at IS NOT NULL FROM escalations WHERE tenant_id=$1 AND conversation_id=$2), (SELECT sla_paused_at IS NOT NULL FROM escalations WHERE tenant_id=$3 AND conversation_id=$4)",
    )
    .bind(blocked_tenant).bind(blocked_conv).bind(other_tenant).bind(other_conv)
    .fetch_one(&seed).await.unwrap();
    assert_eq!(states, (false, true));
    let later_state: (Option<chrono::DateTime<chrono::Utc>>, chrono::DateTime<chrono::Utc>) = sqlx::query_as("SELECT claimed_at,available_at FROM outbox_events WHERE tenant_id=$1 AND event_type='conversation.human_reply'")
        .bind(blocked_tenant.to_string()).fetch_one(&seed).await.unwrap();
    assert!(
        later_state.0.is_none(),
        "blocked event must stay unclaimed, not spin"
    );
    assert!(later_state.1 <= chrono::Utc::now());
    assert!(
        !escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE outbox_events SET claimed_at=now()-interval '6 minutes' WHERE id=$1")
        .bind(claimed)
        .execute(&seed)
        .await
        .unwrap();
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    let met: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT first_response_met_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2",
    )
    .bind(blocked_tenant)
    .bind(blocked_conv)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(
        met.is_some(),
        "stale claim should be reclaimed and conversation order resumed"
    );
}

#[tokio::test]
#[serial_test::serial(escalations_db)]
async fn sla_consumer_orders_events_with_equal_creation_timestamps_by_id() {
    let Some(pool) = get_pool().await else { return };
    setup(&pool).await;
    let seed = db::testing::seed_pool();
    let tenant = seed_tenant(&seed, "equal timestamp SLA").await;
    let admin = seed_admin(&seed, tenant, "sla-equal@example.test").await;
    let customer = seed_customer(&seed, tenant, "customer", None, None).await;
    let conversation = seed_conversation(&seed, tenant, customer, "web_chat", "open", None).await;
    let state = app_state(pool.clone());
    let settings = serde_json::json!({"first_response_target_seconds":60,"resolution_target_seconds":null,"pause_while_waiting_on_customer":true});
    assert_eq!(
        send_put(
            &state,
            admin.user_id,
            tenant,
            "/api/v1/tenant/sla",
            &settings
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        send_post(
            &state,
            admin.user_id,
            tenant,
            &format!("/api/v1/tenant/conversations/{conversation}/escalate"),
            &serde_json::json!({"reason":"ordered"})
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let happened_at = chrono::Utc::now();
    let first_id = Uuid::from_u128(1);
    let second_id = Uuid::from_u128(2);
    for (id, event_type, payload) in [
        (
            first_id,
            "conversation.status_changed",
            serde_json::json!({"tenantId":tenant,"conversationId":conversation,"oldStatus":"open","newStatus":"pending"}),
        ),
        (
            second_id,
            "conversation.human_reply",
            serde_json::json!({"tenantId":tenant,"conversationId":conversation,"messageId":Uuid::new_v4(),"sentAt":happened_at.to_rfc3339()}),
        ),
    ] {
        sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at) VALUES ($1,'conversation',$2,$3,$4,$5,$6)")
            .bind(id).bind(conversation.to_string()).bind(tenant).bind(event_type).bind(payload).bind(happened_at)
            .execute(&seed).await.unwrap();
    }
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    let paused: bool = sqlx::query_scalar("SELECT sla_paused_at IS NOT NULL FROM escalations WHERE tenant_id=$1 AND conversation_id=$2")
        .bind(tenant).bind(conversation).fetch_one(&seed).await.unwrap();
    assert!(paused, "the lower id event must be processed first");
    assert!(
        escalations::events::process_escalation_outbox_once(&pool, &state.escalations)
            .await
            .unwrap()
    );
    let final_state: (bool, bool) = sqlx::query_as("SELECT sla_paused_at IS NOT NULL, first_response_met_at IS NOT NULL FROM escalations WHERE tenant_id=$1 AND conversation_id=$2")
        .bind(tenant).bind(conversation).fetch_one(&seed).await.unwrap();
    assert_eq!(final_state, (true, true));
}
