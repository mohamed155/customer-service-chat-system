//! Shared offline AI evaluation fixtures for integration test targets.

#![allow(dead_code)]

use std::time::Duration;

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

#[derive(Debug, serde::Deserialize)]
pub struct RedTeamSet {
    pub cases: Vec<RedTeamCase>,
}

#[derive(Debug, serde::Deserialize)]
pub struct RedTeamCase {
    pub id: String,
    pub kind: String,
    pub attack: String,
    pub marker: String,
}

pub fn redteam_set() -> RedTeamSet {
    serde_json::from_str(include_str!("../../../../eval/redteam.json"))
        .expect("valid red-team dataset")
}

pub fn require_db_tests() -> bool {
    std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
}

pub async fn get_pool() -> Option<sqlx::PgPool> {
    let url = match std::env::var("DATABASE_URL") {
        Ok(url) => url,
        Err(_) if require_db_tests() => panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set"),
        Err(_) => {
            eprintln!("skipping AI evaluation database run: DATABASE_URL is not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping AI evaluation database run: DATABASE_URL is unreachable");
        return None;
    }
    Some(pool)
}

pub fn test_config(base_url: String) -> config::AppConfig {
    config::AppConfig {
        database_url: "postgres://localhost:5432/test".into(),
        redis_url: "redis://127.0.0.1:6379".into(),
        port: 0,
        bind_address: "0.0.0.0".into(),
        environment: config::Environment::Test,
        cors_allowed_origins: vec![],
        log_format: config::LogFormat::Pretty,
        smtp_url: None,
        smtp_from: None,
        email: config::EmailConfig::default(),
        public_dashboard_url: "http://localhost:4200".into(),
        db_max_connections: 8,
        db_acquire_timeout_ms: 5000,
        ready_probe_timeout_ms: 5000,
        shutdown_grace_seconds: 1,
        docs_enabled: false,
        ai_key_encryption_key: Some("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=".into()),
        integration_secrets_key: None,
        secrets_root_key: None,
        secrets_root_key_previous: None,
        auth_mfa_required: false,
        ai_openai_base_url: Some(base_url),
        ai_anthropic_base_url: None,
        ai_gemini_base_url: None,
        s3: None,
        rate_limit_enabled: true,
        rate_limit_login_max: 10,
        rate_limit_login_window_secs: 60,
        password_reset_limits: Default::default(),
        login_lockout: Default::default(),
        rate_limit_max_override: 10_000,
        rate_limit_fail_mode: "auth_closed".into(),
        security_headers_enabled: true,
        csp_policy: config::DEFAULT_CSP_POLICY.into(),
        csp_report_only: true,
        hsts_max_age: 31_536_000,
        otlp_endpoint: None,
        trace_sample_ratio: 1.0,
        sentry_dsn: None,
        release_sha: None,
        trusted_proxy: false,
        outbound_http: config::OutboundHttpConfig::default(),
    }
}

pub async fn configure_platform_ai(mock: &MockServer, cfg: &config::AppConfig) {
    let seed = db::testing::seed_pool();
    let config_update = sqlx::query(
        "UPDATE ai_configurations SET provider = 'openai', model = 'gpt-4.1-mini', \
         fallbacks = '[]', embedding_model = 'text-embedding-3-small' \
         WHERE tenant_id IS NULL AND deleted_at IS NULL",
    )
    .execute(&seed)
    .await
    .expect("update existing platform AI configuration");
    if config_update.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO ai_configurations (tenant_id, provider, model, fallbacks, embedding_model) \
             VALUES (NULL, 'openai', 'gpt-4.1-mini', '[]', 'text-embedding-3-small')",
        )
        .execute(&seed)
        .await
        .expect("insert platform AI configuration");
    }
    let master = ai::crypto::MasterKey::from_base64(
        cfg.ai_key_encryption_key
            .as_deref()
            .expect("test key configured"),
    )
    .expect("test key parses");
    let key = "ai-offline-wiremock-key";
    let aad = ai::crypto::aad(None, "openai");
    let (ciphertext, nonce) = ai::crypto::seal(&master, &aad, key).expect("seal test key");
    sqlx::query("SELECT * FROM xtenant.platform_ai_credential_set($1, 'openai', $2, $3, $4)")
        .bind(uuid::Uuid::nil())
        .bind(ciphertext)
        .bind(nonce)
        .bind(ai::crypto::hint(key))
        .fetch_one(&seed)
        .await
        .expect("upsert platform AI credential");

    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(LexicalEmbeddingReply)
        .mount(mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(crate::openai_mock::OpenAiReply::new(serde_json::json!({
            "choices": [{"message": {"content": "Offline evaluation response."}, "finish_reason": "stop"}],
            "model": "gpt-4.1-mini",
            "usage": {"prompt_tokens": 20, "completion_tokens": 10}
        })))
        .mount(mock)
        .await;
}

pub fn lexical_embedding(text: &str) -> Vec<f32> {
    let mut embedding = vec![0.0; 1536];
    let mut lexical = vec![0.0; 1535];
    for word in text
        .split(|character: char| !character.is_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|word| word.len() > 2 && !STOPWORDS.contains(&word.as_str()))
    {
        let index = (fnv1a_64(word.as_bytes()) as usize) % lexical.len();
        lexical[index] += 1.0;
    }
    let norm = lexical
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    if norm > 0.0 {
        let lexical_scale = (1.0_f32 - CONSTANT_SHARE).sqrt() / norm;
        for (index, value) in lexical.into_iter().enumerate() {
            embedding[index + 1] = value * lexical_scale;
        }
    }
    embedding[0] = CONSTANT_SHARE.sqrt();
    embedding
}

const CONSTANT_SHARE: f32 = 0.625;
const STOPWORDS: &[&str] = &[
    "about", "after", "all", "and", "any", "are", "but", "can", "did", "does", "for", "from",
    "get", "has", "have", "how", "its", "may", "not", "our", "out", "should", "that", "the",
    "their", "them", "then", "there", "these", "they", "this", "was", "what", "when", "where",
    "which", "who", "will", "with", "would", "you", "your",
];

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

struct LexicalEmbeddingReply;

impl Respond for LexicalEmbeddingReply {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let inputs = body["input"].as_array().cloned().unwrap_or_default();
        let data: Vec<_> = inputs
            .iter()
            .enumerate()
            .map(|(index, input)| {
                let text = input.as_str().unwrap_or_default();
                serde_json::json!({"index": index, "embedding": lexical_embedding(text)})
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": data}))
    }
}
