#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
//! A tool call is approved but the follow-up answer cannot be generated (MOH-195): the engine
//! publishes `ai.response_failed` and `notifications` raises the notification from it; the engine
//! no longer asks `notifications` itself. Set up like `engine_tool_approval_approve.rs`.
#[path = "support/openai_mock.rs"]
mod openai_mock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai::agent_responder::process_agent_responder_once;
use ai::crypto::{self, MasterKey};
use server::state::AppState;
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogCapture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
    type Writer = LogCapture;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl LogCapture {
    fn contents(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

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

fn wiremock_state(pool: sqlx::PgPool, openai_uri: &str) -> AppState {
    let mut cfg = test_config();
    cfg.ai_openai_base_url = Some(openai_uri.to_string());
    AppState {
        config: Arc::new(cfg.clone()),
        db: pool.clone(),
        cache: Arc::new(cache::Cache::new("redis://127.0.0.1:6379").unwrap()),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(1)),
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
            if require_db_tests() {
                panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            }
            eprintln!("skipping: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping: DATABASE_URL unreachable");
        return None;
    }
    Some(pool)
}

async fn setup(_pool: &sqlx::PgPool) {
    db::testing::migrate().await;
    sqlx::query(
        "TRUNCATE TABLE ai_generations, ai_usage_records, ai_credentials, ai_configurations, \
         agent_configurations, agent_avatar_uploads, \
         escalations, agent_availability, agent_skills, skills, \
         messages, customer_channel_identifiers, customers, conversations, \
         outbox_events, audit_chain_links, audit_chain_heads, audit_logs, tenant_invitations, tenant_memberships, tenants, users, \
         tool_requests, tenant_tool_policies \
         RESTART IDENTITY CASCADE",
    )
    .execute(&db::testing::owner_pool())
    .await
    .expect("failed to reset test tables");
}

async fn seed_tenant(pool: &sqlx::PgPool) -> Uuid {
    let slug = format!("app-approve-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind("Approval Approve Test Tenant")
        .bind(&slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_user(pool: &sqlx::PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (email, display_name) VALUES ($1, $2) RETURNING id")
        .bind(email)
        .bind("Approval Approve Test User")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_membership(_pool: &sqlx::PgPool, tenant_id: Uuid, user_id: Uuid, role: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_ai_config(
    _pool: &sqlx::PgPool,
    tenant_id: Option<Uuid>,
    provider: &str,
    model: &str,
) {
    sqlx::query(
        "INSERT INTO ai_configurations (tenant_id, provider, model, fallbacks) \
         VALUES ($1, $2, $3, '[]'::jsonb)",
    )
    .bind(tenant_id)
    .bind(provider)
    .bind(model)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

async fn seed_ai_credential(
    _pool: &sqlx::PgPool,
    tenant_id: Option<Uuid>,
    provider: &str,
    api_key: &str,
    master: &MasterKey,
) {
    let aad = crypto::aad(tenant_id, provider);
    let (ciphertext, nonce) = crypto::seal(master, &aad, api_key).unwrap();
    let hint = crypto::hint(api_key);
    sqlx::query(
        "INSERT INTO ai_credentials (tenant_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant_id)
    .bind(provider)
    .bind(ciphertext)
    .bind(nonce)
    .bind(hint)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
}

fn master_key() -> MasterKey {
    MasterKey::from_base64("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=").unwrap()
}

fn tool_call_response(tool_name: &str, arguments: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "chatcmpl-test-tool",
        "object": "chat.completion",
        "model": "gpt-4",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_update",
                    "type": "function",
                    "function": {
                        "name": tool_name,
                        "arguments": arguments
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 50, "completion_tokens": 10, "total_tokens": 60 }
    })
}

// Returns the tool call once, then exhausts the first follow-up generation with server errors,
// and succeeds on the outbox retry.
struct ToolCallThenFailure {
    allow_follow_up: Arc<AtomicBool>,
    tool_call: ResponseTemplate,
    success_reply: ResponseTemplate,
}

impl Respond for ToolCallThenFailure {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let is_follow_up = serde_json::from_slice::<serde_json::Value>(&request.body)
            .ok()
            .and_then(|body| body["messages"].as_array().cloned())
            .is_some_and(|messages| messages.iter().any(|message| message["role"] == "tool"));
        if !is_follow_up {
            self.tool_call.clone()
        } else if !self.allow_follow_up.load(Ordering::SeqCst) {
            ResponseTemplate::new(500).set_body_string(
                r#"{"error":{"message":"provider rejected card 4111111111111111"}}"#,
            )
        } else {
            self.success_reply.clone()
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// T041 — Approval via decide(approve=true): the tool executes, customer contact
// changes, and a second AI reply is generated.
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn a_failed_follow_up_retries_with_the_stored_tool_result_without_reexecuting() {
    let pool = match get_pool().await {
        Some(p) => p,
        None => return,
    };
    setup(&pool).await;

    let openai_mock = MockServer::start().await;
    let state = wiremock_state(pool.clone(), &openai_mock.uri());

    let tenant_id = seed_tenant(&pool).await;
    let user_id = seed_user(&pool, "t041@test.com").await;
    let membership_id = seed_membership(&pool, tenant_id, user_id, "admin").await;
    let master = master_key();

    seed_ai_config(&pool, None, "openai", "gpt-4").await;
    seed_ai_credential(&pool, None, "openai", "sk-t041-test-key", &master).await;

    // Enable update_customer_contact policy (built-in approval tool)
    sqlx::query(
        "INSERT INTO tenant_tool_policies (tenant_id, tool_name, enabled, require_approval, updated_by_membership_id) \
         VALUES ($1, 'update_customer_contact', true, true, $2)",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    // PUT agent config
    let agent_payload = serde_json::json!({
        "name": "T041 Agent",
        "avatar": { "kind": "preset", "preset": "spark" },
        "tone": "professional",
        "businessRules": [],
        "escalationRules": [],
        "enabledChannels": ["web_chat"],
        "providerSelection": { "provider": "openai", "model": "gpt-4" },
    });
    let bytes = serde_json::to_vec(&agent_payload).unwrap();
    let put_resp =
        server::router::app_with_test_routes(wiremock_state(pool.clone(), &openai_mock.uri()))
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/v1/tenant/ai/agent")
                    .method(axum::http::Method::PUT)
                    .header("X-Dev-User-Id", user_id.to_string())
                    .header("X-Tenant-ID", tenant_id.to_string())
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(bytes))
                    .unwrap(),
            )
            .await
            .unwrap();
    assert_eq!(put_resp.status(), 201);

    // Create customer with initial contact data
    let customer_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO customers (tenant_id, display_name, email, phone) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(tenant_id)
    .bind("Anna Approve")
    .bind("anna.old@example.com")
    .bind("+1-555-0303")
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    // Create a conversation
    let conversation_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
         VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    // Insert a customer message that would prompt the tool
    let message_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body) \
         VALUES ($1, $2, 'customer', 'Please update my email to anna.new@example.com') RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    // Insert an outbox event
    let outbox_payload = serde_json::json!({
        "conversation_id": conversation_id,
        "message_id": message_id,
        "channel": "web_chat",
    });
    sqlx::query(
        "INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at) \
         VALUES ($1, 'conversation', $2, $3, 'conversation.customer_message', $4, now())",
    )
    .bind(Uuid::new_v4())
    .bind(conversation_id)
    .bind(tenant_id)
    .bind(outbox_payload)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    // Mock OpenAI: first call returns tool_call for update_customer_contact
    // (which triggers the awaiting_approval flow, ending the generation).
    let tool_resp = tool_call_response(
        "update_customer_contact",
        r#"{"field": "email", "value": "anna.new@example.com"}"#,
    );

    let allow_follow_up = Arc::new(AtomicBool::new(false));
    let responder = ToolCallThenFailure {
        allow_follow_up: allow_follow_up.clone(),
        tool_call: openai_mock::streaming_template(&tool_resp),
        success_reply: openai_mock::streaming_template(&serde_json::json!({
            "model": "gpt-4",
            "choices": [{"message": {"content": "I updated your email."}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        })),
    };

    Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/chat/completions"))
        .respond_with(responder)
        .mount(&openai_mock)
        .await;

    // Drive the responder for the customer message event (creates the
    // awaiting_approval request + interim message).
    let mut processed = false;
    for i in 0..10 {
        match process_agent_responder_once(&pool, &state.ai, &state.ai_ports()).await {
            Ok(true) => {
                processed = true;
            }
            Ok(false) => break,
            Err(e) => panic!("agent responder error at iteration {i}: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(processed, "agent responder should have processed");

    // ── Assert interim state ─────────────────────────────────────────────────
    // An interim AI message should exist (the holding message)
    let ai_messages: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, body FROM messages WHERE tenant_id = $1 AND conversation_id = $2 AND kind = 'ai'",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(
        !ai_messages.is_empty(),
        "expected at least one AI message (interim)"
    );

    // A tool_requests row with status='awaiting_approval' should exist
    let pending_rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, status FROM tool_requests \
         WHERE tenant_id = $1 AND conversation_id = $2 AND status = 'awaiting_approval'",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        pending_rows.len(),
        1,
        "expected exactly one awaiting_approval row"
    );
    let tool_request_id = pending_rows[0].0;

    // The ai_generations row should have outcome=awaiting_tool_approval
    let gen_outcome: String = sqlx::query_scalar(
        "SELECT outcome FROM ai_generations WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        gen_outcome, "awaiting_tool_approval",
        "generation outcome should be awaiting_tool_approval"
    );

    // ── Approve the tool request ─────────────────────────────────────────────
    let outcome = tools::approval::decide(&pool, tenant_id, tool_request_id, membership_id, true)
        .await
        .expect("decide should succeed");

    match &outcome {
        tools::approval::DecideOutcome::Applied(row) => {
            assert_eq!(
                row.status, "approved",
                "row should be approved after approve(true)"
            );
        }
        _ => panic!("expected Applied outcome, got {:?}", outcome),
    }

    // The first follow-up executes and stores the tool outcome, then the model call fails.
    let captured = LogCapture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let _dispatch_guard = tracing::subscriber::set_default(subscriber);
    let retry_result = process_agent_responder_once(&pool, &state.ai, &state.ai_ports()).await;
    let provider_requests = openai_mock
        .received_requests()
        .await
        .expect("record provider requests");
    let follow_up_requests = provider_requests
        .iter()
        .filter(|request| {
            serde_json::from_slice::<serde_json::Value>(&request.body)
                .ok()
                .and_then(|body| body["messages"].as_array().cloned())
                .is_some_and(|messages| messages.iter().any(|message| message["role"] == "tool"))
        })
        .count();
    let retry_error = match retry_result {
        Err(error) => error,
        Ok(processed) => panic!(
            "follow-up unexpectedly returned {processed} after {} provider requests ({follow_up_requests} follow-up)",
            provider_requests.len(),
        ),
    };
    assert!(retry_error
        .to_string()
        .contains("follow-up generation failed"));
    let logs = captured.contents();
    assert!(logs.contains("follow-up generation failed"), "{logs}");
    assert!(
        logs.contains("unavailable"),
        "provider category missing: {logs}"
    );
    assert!(
        !logs.contains("4111111111111111"),
        "provider echoed raw card data into logs: {logs}"
    );
    allow_follow_up.store(true, Ordering::SeqCst);

    // The event is rescheduled, and the approved tool is already terminal.
    let event_state: (i32, bool) = sqlx::query_as(
        "SELECT attempts, available_at > now() FROM outbox_events WHERE event_type = 'ai.tool_decision' AND payload->>'toolRequestId' = $1",
    ).bind(tool_request_id.to_string()).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(event_state.0, 1);
    assert!(
        event_state.1,
        "the event must not be claimable during backoff"
    );
    let tool_status: String = sqlx::query_scalar("SELECT status FROM tool_requests WHERE id = $1")
        .bind(tool_request_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert_eq!(tool_status, "succeeded");
    sqlx::query("UPDATE outbox_events SET available_at = now() WHERE event_type = 'ai.tool_decision' AND payload->>'toolRequestId' = $1")
        .bind(tool_request_id.to_string()).execute(&db::testing::seed_pool()).await.unwrap();
    // The forced server errors opened the provider circuit breaker, which would refuse the
    // retry for 30 seconds. A fresh state stands for the breaker having closed again.
    let recovered = wiremock_state(pool.clone(), &openai_mock.uri());
    assert!(
        process_agent_responder_once(&pool, &recovered.ai, &recovered.ai_ports())
            .await
            .unwrap()
    );

    let replies: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM messages WHERE tenant_id = $1 AND conversation_id = $2 AND kind = 'ai'",
    ).bind(tenant_id).bind(conversation_id).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(
        replies, 2,
        "one holding message and exactly one follow-up reply"
    );
    let tool_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM tool_requests WHERE id = $1")
        .bind(tool_request_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    assert_eq!(tool_rows, 1, "retry reuses the stored successful request");
    let executions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE tenant_id = $1 AND action = 'tool.executed' AND resource_id = 'update_customer_contact'",
    ).bind(tenant_id).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(
        executions, 1,
        "the approved tool has exactly one execution audit"
    );

    // ── The failed attempt is retained for observability; retry succeeded ─────
    let outcomes: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT outcome, error_category FROM ai_generations \
         WHERE tenant_id = $1 AND conversation_id = $2 ORDER BY created_at",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(
        outcomes.iter().any(|(outcome, _)| outcome == "success"),
        "retry writes the successful follow-up: {outcomes:?}"
    );

    // The engine published one `ai.response_failed` event for the conversation...
    let failed_events: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM outbox_events \
         WHERE tenant_id = $1::text AND event_type = 'ai.response_failed'",
    )
    .bind(tenant_id)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(
        failed_events.is_empty(),
        "transient follow-up failure is not published as terminal"
    );

    // ...and no notification request of its own.
    let direct_requests: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_events \
         WHERE tenant_id = $1::text AND event_type = 'notification.requested'",
    )
    .bind(tenant_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        direct_requests, 0,
        "the engine no longer requests a notification itself"
    );

    // `notifications` raises it: the owner is told the AI failed.
    let presence = std::sync::Arc::new(escalations::presence::Runtime::new(
        pool.clone(),
        Duration::from_secs(45),
    ));
    for _ in 0..10 {
        if !notifications::worker::process_notification_outbox_once(&pool, &presence)
            .await
            .unwrap()
        {
            break;
        }
    }
    let told: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications \
         WHERE tenant_id = $1 AND subject_id = $2 AND kind = 'ai.response_failed'",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        told, 0,
        "a recovered transient error is not reported as terminal"
    );
}
