#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
use std::collections::VecDeque;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use serde_json::json;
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

async fn get_pool() -> Option<sqlx::PgPool> {
    let pool = if let Ok(url) = std::env::var("DATABASE_URL") {
        let pool = db::lazy_pool(&url, 2, Duration::from_secs(5));
        sqlx::query("SELECT 1")
            .execute(&pool)
            .await
            .ok()
            .map(|_| pool)
    } else {
        None
    };
    if pool.is_none() {
        assert_ne!(
            std::env::var("REQUIRE_DB_TESTS").as_deref(),
            Ok("1"),
            "test PostgreSQL is required"
        );
        eprintln!("skipping: test PostgreSQL unavailable");
    }
    pool
}

fn test_app_state(pool: sqlx::PgPool) -> AppState {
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

async fn send_request(pool: sqlx::PgPool, req: Request<Body>) -> axum::response::Response {
    let state = test_app_state(pool);
    let app = router::app(state);
    app.oneshot(req).await.expect("request should succeed")
}

async fn seed_user(pool: &sqlx::PgPool, platform_role: Option<&str>) -> Uuid {
    let email = format!("test_{}@example.com", Uuid::new_v4());
    match platform_role {
        Some(role) => sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO users (email, display_name, platform_role) \
                 VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(&email)
        .bind("Seed User")
        .bind(role)
        .fetch_one(pool)
        .await
        .expect("seed user with platform_role"),
        None => sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO users (email, display_name) VALUES ($1, $2) RETURNING id",
        )
        .bind(&email)
        .bind("Seed User")
        .fetch_one(pool)
        .await
        .expect("seed user"),
    }
}

async fn seed_tenant(pool: &sqlx::PgPool, status: Option<&str>) -> Uuid {
    let slug = format!(
        "tenant-{}",
        Uuid::new_v4().to_string().split('-').next().unwrap()
    );
    let status = status.unwrap_or("active");
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO tenants (name, slug, status) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind("Seed Tenant")
    .bind(&slug)
    .bind(status)
    .fetch_one(pool)
    .await
    .expect("seed tenant")
}

async fn seed_membership(_pool: &sqlx::PgPool, tenant_id: Uuid, user_id: Uuid, role: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) \
         VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(&db::testing::seed_pool())
    .await
    .expect("seed membership")
}

async fn body_bytes(res: &mut axum::response::Response) -> Vec<u8> {
    use http_body_util::BodyExt;
    BodyExt::collect(res.body_mut())
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

async fn body_json(res: &mut axum::response::Response) -> serde_json::Value {
    serde_json::from_slice(&body_bytes(res).await).unwrap()
}

// Helper: seed tenant-defined tool in the DB with a credential sealed using the test key.
async fn seed_tenant_tool(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    name: &str,
    endpoint_url: &str,
    membership_id: Uuid,
    classification: &str,
    credential_value: Option<&str>,
) -> Uuid {
    let credential_ciphertext = if let Some(cred) = credential_value {
        let master = ai_providers::crypto::MasterKey::from_base64(
            "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
        )
        .unwrap();
        let scope = ai_providers::crypto::aad(Some(tenant_id), name);
        let (ct, nonce) = ai_providers::crypto::seal(&master, &scope, cred).unwrap();
        let ct_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &ct);
        let nonce_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &nonce);
        Some(format!("{ct_b64}||{nonce_b64}"))
    } else {
        None
    };

    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO tenant_tools \
         (tenant_id, name, description, input_schema, endpoint_url, \
          credential_ciphertext, classification, created_by_membership_id) \
         VALUES ($1, $2, $3, $4::jsonb, $5, $6, $7, $8) RETURNING id",
    )
    .bind(tenant_id)
    .bind(name)
    .bind("Test tool description")
    .bind(json!({"type": "object", "properties": {}}))
    .bind(endpoint_url)
    .bind(credential_ciphertext)
    .bind(classification)
    .bind(membership_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .expect("seed tenant tool")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persisted_http_tool_is_rejected_at_execution() {
        let Some(pool) = get_pool().await else { return };
        db::testing::migrate().await;

        let user_id = seed_user(&pool, None).await;
        let tenant_id = seed_tenant(&pool, None).await;
        let membership_id = seed_membership(&pool, tenant_id, user_id, "admin").await;

        let tool_id = seed_tenant_tool(
            &pool,
            tenant_id,
            "mock_tool",
            "http://tool.example/endpoint",
            membership_id,
            "auto",
            Some("sk-test-key"),
        )
        .await;

        // Verify the tool appears in the list
        let mut res = send_request(
            pool.clone(),
            Request::builder()
                .uri("/api/v1/tenant/tools")
                .header("X-Dev-User-Id", user_id.to_string())
                .header("X-Tenant-ID", tenant_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(res.status(), 200);
        let body = body_json(&mut res).await;
        let items = body["items"].as_array().unwrap();
        assert!(
            items.iter().any(|i| i["name"] == "mock_tool"),
            "tool should appear in list"
        );

        // Test that executor rejects non-HTTPS URL
        let exec_ctx = tools::registry::ToolExecutionCtx {
            tenant_id,
            conversation_id: Uuid::new_v4(),
            pool: pool.clone(),
            http: outbound::build_guarded(&outbound::HttpSettings::default()).unwrap(),
            vault: Some(std::sync::Arc::new(secrets::Vault::new(
                Some(
                    ai_providers::crypto::MasterKey::from_base64(
                        "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
                    )
                    .unwrap(),
                ),
                None,
            ))),
        };
        let resolved = tools::policy::ResolvedTool {
            spec: ai_providers::ToolSpec {
                name: "mock_tool".into(),
                description: "test".into(),
                input_schema: json!({"type": "object", "properties": {}}),
            },
            source: tools::model::ToolSource::Tenant,
            approval_required: false,
            tenant_tool_id: Some(tool_id),
        };

        let outcome = tools::executor::execute(&exec_ctx, &resolved, json!({}), Uuid::nil()).await;
        match outcome {
            tools::executor::ExecutionOutcome::Failed(e) => {
                assert!(
                    e.contains("HTTPS") || e.contains("scheme"),
                    "expected HTTPS validation error, got: {e}"
                );
            }
            _ => panic!("expected Failed outcome for HTTP URL"),
        }
    }
    struct FixtureDns(Mutex<VecDeque<SocketAddr>>);

    impl reqwest::dns::Resolve for FixtureDns {
        fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            assert_eq!(name.as_str(), "tool.example");
            let addr = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected DNS lookup");
            Box::pin(async move { Ok(Box::new(std::iter::once(addr)) as reqwest::dns::Addrs) })
        }
    }

    #[tokio::test]
    async fn executor_refuses_a_destination_that_becomes_restricted_after_registration() {
        let Some(pool) = get_pool().await else { return };
        db::testing::migrate().await;

        let internal = TcpListener::bind("127.0.0.1:0").unwrap();
        internal.set_nonblocking(true).unwrap();
        let internal_addr = internal.local_addr().unwrap();
        let url = format!("https://tool.example:{}/endpoint", internal_addr.port());
        let dns = Arc::new(FixtureDns(Mutex::new(VecDeque::from([
            "8.8.8.8:0".parse().unwrap(),
            internal_addr,
        ]))));
        outbound::validate_endpoint_with_test_resolver(&url, dns.clone())
            .await
            .unwrap();

        let user_id = seed_user(&pool, None).await;
        let tenant_id = seed_tenant(&pool, None).await;
        let membership_id = seed_membership(&pool, tenant_id, user_id, "admin").await;
        let tool_id = seed_tenant_tool(
            &pool,
            tenant_id,
            "guarded_tool",
            &url,
            membership_id,
            "auto",
            None,
        )
        .await;
        let ctx = tools::registry::ToolExecutionCtx {
            tenant_id,
            conversation_id: Uuid::new_v4(),
            pool,
            http: outbound::build_guarded_with_test_resolver(
                &outbound::HttpSettings::from_millis(500, 1_000),
                dns.clone(),
            )
            .unwrap(),
            vault: None,
        };
        let tool = tools::policy::ResolvedTool {
            spec: ai_providers::ToolSpec {
                name: "guarded_tool".into(),
                description: "fixture".into(),
                input_schema: json!({"type": "object"}),
            },
            source: tools::model::ToolSource::Tenant,
            approval_required: false,
            tenant_tool_id: Some(tool_id),
        };

        let result = tools::executor::execute(&ctx, &tool, json!({}), Uuid::new_v4()).await;
        assert!(
            matches!(result, tools::executor::ExecutionOutcome::Failed(ref message)
            if message == &outbound::GuardError::Restricted.to_string()),
            "{result:?}"
        );
        assert!(dns.0.lock().unwrap().is_empty());
        assert_eq!(
            internal.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn registration_and_update_reject_restricted_addresses_and_require_tool_management() {
        let Some(pool) = get_pool().await else { return };
        db::testing::migrate().await;

        let admin = seed_user(&pool, None).await;
        let agent = seed_user(&pool, None).await;
        let tenant = seed_tenant(&pool, None).await;
        let membership = seed_membership(&pool, tenant, admin, "admin").await;
        seed_membership(&pool, tenant, agent, "agent").await;
        let tool = seed_tenant_tool(
            &pool,
            tenant,
            "existing_tool",
            "https://public.example/endpoint",
            membership,
            "auto",
            None,
        )
        .await;

        let send = |method: &str, uri: &str, actor: Uuid, payload: serde_json::Value| {
            send_request(
                pool.clone(),
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .header("X-Dev-User-Id", actor.to_string())
                    .header("X-Tenant-ID", tenant.to_string())
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
        };
        let payload = json!({
            "name": "restricted_tool",
            "description": "fixture",
            "inputSchema": {"type": "object"},
            "endpointUrl": "https://100.64.0.0/"
        });
        let forbidden = send("POST", "/api/v1/tenant/tools", agent, payload.clone()).await;
        assert_eq!(forbidden.status(), 403);
        let mut rejected = send("POST", "/api/v1/tenant/tools", admin, payload).await;
        assert_eq!(rejected.status(), 422);
        let body = body_json(&mut rejected).await.to_string();
        assert!(
            body.contains(&outbound::GuardError::Restricted.to_string()),
            "{body}"
        );
        assert!(!body.contains("100.64.0.0"));

        let mut rejected = send(
            "PUT",
            &format!("/api/v1/tenant/tools/{tool}"),
            admin,
            json!({"endpointUrl": "https://[::ffff:7f00:1]/"}),
        )
        .await;
        assert_eq!(rejected.status(), 422);
        let body = body_json(&mut rejected).await.to_string();
        assert!(
            body.contains(&outbound::GuardError::Restricted.to_string()),
            "{body}"
        );
        assert!(!body.contains("7f00"));
    }
}
