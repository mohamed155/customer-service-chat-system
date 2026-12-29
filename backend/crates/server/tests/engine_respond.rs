#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
#[path = "support/openai_mock.rs"]
mod openai_mock;
use std::sync::Arc;
use std::time::Duration;

use ai::agent_responder::process_agent_responder_once;
use ai::crypto::{self, MasterKey};
use ai::ports::{KnowledgeRetrieval, RetrievedChunk};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use server::router;
use server::state::AppState;
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::{header as wm_header, method as wm_method, path as wm_path};
use wiremock::{Mock, MockServer};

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
            eprintln!("skipping engine_respond tests: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping engine_respond tests: DATABASE_URL is unreachable");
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
         outbox_events, audit_chain_links, audit_chain_heads, audit_logs, tenant_invitations, tenant_memberships, tenants, users \
         RESTART IDENTITY CASCADE",
    )
    .execute(&db::testing::owner_pool())
    .await
    .expect("failed to reset test tables");
}

async fn seed_tenant(pool: &sqlx::PgPool) -> Uuid {
    let slug = format!("engine-respond-tenant-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind("Engine Respond Test Tenant")
        .bind(&slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_user(pool: &sqlx::PgPool, email: &str, _role: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (email, display_name) VALUES ($1, $2) RETURNING id")
        .bind(email)
        .bind("Engine Respond Test User")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_membership(_pool: &sqlx::PgPool, tenant_id: Uuid, user_id: Uuid, role: &str) {
    sqlx::query("INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, $3)")
        .bind(tenant_id)
        .bind(user_id)
        .bind(role)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
}

async fn seed_ai_config(
    _pool: &sqlx::PgPool,
    tenant_id: Option<Uuid>,
    provider: &str,
    model: &str,
    fallbacks: serde_json::Value,
) {
    sqlx::query(
        "INSERT INTO ai_configurations (tenant_id, provider, model, fallbacks) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant_id)
    .bind(provider)
    .bind(model)
    .bind(fallbacks)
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

fn openai_response(content: &str) -> serde_json::Value {
    serde_json::json!({
        "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
        "model": "gpt-4",
        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
    })
}

async fn mock_openai(mock: &MockServer, api_key: &str, body: serde_json::Value) {
    Mock::given(wm_method("POST"))
        .and(wm_path("/v1/chat/completions"))
        .and(wm_header("Authorization", format!("Bearer {}", api_key)))
        .respond_with(openai_mock::OpenAiReply::new(body))
        .mount(mock)
        .await;
}

#[derive(Clone)]
struct FixedKnowledge(Vec<RetrievedChunk>);

#[async_trait]
impl KnowledgeRetrieval for FixedKnowledge {
    async fn search(
        &self,
        _pool: &sqlx::PgPool,
        _tenant_id: Uuid,
        _question: &str,
        _query_embedding: &[f32],
        _top_k: i32,
        _threshold: f32,
    ) -> sqlx::Result<Vec<RetrievedChunk>> {
        Ok(self.0.clone())
    }
}

// ── HTTP Helpers ───────────────────────────────────────────────────────────────

async fn send(state: &AppState, request: Request<Body>) -> axum::response::Response {
    router::app_with_test_routes(state.clone())
        .oneshot(request)
        .await
        .expect("request should complete")
}

#[allow(dead_code)]
async fn body_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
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

// ═══════════════════════════════════════════════════════════════════════════════
// T006 — Agent responder processes customer message, stores AI reply, and
// records a generation row with outcome='success'.
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn engine_respond_generates_ai_reply_and_generation_record() {
    respond_on_channel("web_chat").await;
}

// MOH-51: the website widget starts conversations on the `widget` channel, while the
// agent configuration only offers `web_chat`. An agent with `web_chat` enabled must
// answer widget conversations too (before the fix the channel gate dropped them).
#[tokio::test]
async fn engine_respond_answers_widget_conversations_when_web_chat_is_enabled() {
    respond_on_channel("widget").await;
}

#[tokio::test]
async fn engine_respond_uses_highest_retrieval_similarity_for_confidence() {
    respond_on_channel_with_retrieval(
        "web_chat",
        Some(vec![retrieved_chunk(0.2), retrieved_chunk(0.9)]),
        Some((Some(0.9), 0.35 + 0.45 * 0.9 + 0.10 * (2.0 / 3.0))),
    )
    .await;
}

#[tokio::test]
async fn engine_respond_records_zero_confidence_grounding_without_passages() {
    respond_on_channel_with_retrieval("web_chat", Some(vec![]), Some((None, 0.35))).await;
}

fn retrieved_chunk(similarity: f64) -> RetrievedChunk {
    RetrievedChunk {
        chunk_id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        tenant_id: Uuid::nil(),
        content: "Relevant support passage".into(),
        content_hash: "test-content-hash".into(),
        similarity,
        item_title: "Support".into(),
    }
}

// Both tests reset the same tables (`setup` truncates them), so they must not overlap when
// `cargo test` runs them on separate threads.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn respond_on_channel(channel: &str) {
    respond_on_channel_with_retrieval(channel, None, None).await;
}

async fn respond_on_channel_with_retrieval(
    channel: &str,
    retrieved_chunks: Option<Vec<RetrievedChunk>>,
    expected_metrics: Option<(Option<f32>, f32)>,
) {
    let _serial = DB_LOCK.lock().await;
    let pool = match get_pool().await {
        Some(p) => p,
        None => return,
    };
    setup(&pool).await;

    let openai_mock = MockServer::start().await;
    let state = wiremock_state(pool.clone(), &openai_mock.uri());

    let tenant_id = seed_tenant(&pool).await;
    let user_id = seed_user(&pool, "t006@test.com", "admin").await;
    seed_membership(&pool, tenant_id, user_id, "admin").await;
    let master = master_key();

    // Seed platform AI config + credential so the AI layer resolves
    seed_ai_config(&pool, None, "openai", "gpt-4", serde_json::json!([])).await;
    seed_ai_credential(&pool, None, "openai", "sk-t006-test-key", &master).await;

    // PUT agent config with enabled web_chat and a resolvable provider
    let agent_payload = serde_json::json!({
        "name": "T006 Agent",
        "avatar": { "kind": "preset", "preset": "spark" },
        "tone": "professional",
        "businessRules": [],
        "escalationRules": [],
        "enabledChannels": ["web_chat"],
        "providerSelection": { "provider": "openai", "model": "gpt-4" },
    });

    let put_resp = send(
        &state,
        json_put("/api/v1/tenant/ai/agent", user_id, tenant_id, agent_payload),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::CREATED);

    // Mock OpenAI to return a reply
    mock_openai(
        &openai_mock,
        "sk-t006-test-key",
        openai_response("Hello! I'm your AI assistant. How can I help you today?"),
    )
    .await;
    if retrieved_chunks.is_some() {
        sqlx::query(
            "UPDATE ai_configurations SET embedding_model = 'text-embedding-3-small' \
             WHERE tenant_id IS NULL AND deleted_at IS NULL",
        )
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
        Mock::given(wm_method("POST"))
            .and(wm_path("/v1/embeddings"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "data": [{"embedding": vec![0.0_f32; 1536], "index": 0}],
                    "model": "text-embedding-3-small",
                    "usage": {"prompt_tokens": 1, "total_tokens": 1}
                })),
            )
            .mount(&openai_mock)
            .await;
    }

    // Create a customer for the conversation
    let customer_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, $2) RETURNING id",
    )
    .bind(tenant_id)
    .bind("T006 Customer")
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    // Create a conversation
    let conversation_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
         VALUES ($1, $2, $3, 'open') RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(channel)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();

    // Insert a customer message
    let message_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body) \
         VALUES ($1, $2, 'customer', 'I need help') RETURNING id",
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
        "channel": channel,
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

    // Run process_agent_responder_once until idle (max 20 iterations)
    let mut processed = false;
    let mut ports = state.ai_ports();
    if let Some(chunks) = retrieved_chunks {
        ports.knowledge = Arc::new(FixedKnowledge(chunks));
    }
    for i in 0..20 {
        match process_agent_responder_once(&pool, &state.ai, &ports).await {
            Ok(true) => {
                processed = true;
            }
            Ok(false) => break,
            Err(e) => panic!("agent responder error at iteration {i}: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        processed,
        "agent responder should have processed at least one event"
    );

    // Assert at least one AI message was stored in the conversation
    let ai_messages: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, body FROM messages WHERE tenant_id = $1 AND conversation_id = $2 AND kind = 'ai'",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(!ai_messages.is_empty(), "expected at least one AI reply");
    let (ai_message_id, ai_body) = &ai_messages[0];
    assert_eq!(
        ai_body,
        "Hello! I'm your AI assistant. How can I help you today?"
    );

    // Assert exactly one ai_generations row with outcome='success'
    let gen_rows: Vec<(Uuid, String, Uuid, i32)> = sqlx::query_as(
        "SELECT id, outcome, response_message_id, latency_ms FROM ai_generations \
         WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(gen_rows.len(), 1, "expected exactly one ai_generations row");
    let (_gen_id, outcome, response_message_id, latency_ms) = &gen_rows[0];
    assert_eq!(outcome, "success");
    assert_eq!(
        *response_message_id, *ai_message_id,
        "response_message_id should match the stored ai message id"
    );
    assert!(*latency_ms >= 0, "latency_ms should be non-negative");
    if let Some((expected_top_similarity, expected_confidence)) = expected_metrics {
        let metrics: (Option<f32>, Option<f32>) = sqlx::query_as(
            "SELECT retrieval_top_similarity, confidence_score FROM ai_generations \
             WHERE tenant_id = $1 AND conversation_id = $2",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
        assert_eq!(metrics.0, expected_top_similarity);
        let recorded_confidence = metrics.1.expect("generation confidence is recorded");
        assert!((recorded_confidence - expected_confidence).abs() < 0.00001);
        let message_confidence: Option<f32> =
            sqlx::query_scalar("SELECT ai_confidence_score FROM messages WHERE id = $1")
                .bind(ai_message_id)
                .fetch_one(&db::testing::seed_pool())
                .await
                .unwrap();
        assert!(
            (message_confidence.expect("message confidence is recorded") - expected_confidence)
                .abs()
                < 0.00001
        );
    }
}
