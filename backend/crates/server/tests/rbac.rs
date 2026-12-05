#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test

mod session_fixture;
use session_fixture::PlatformAccess;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::Response;
use axum::{routing::get, Extension, Router};
use config::Environment;
use http_body_util::BodyExt;
use rand::Rng;
use serde_json::{json, Value};
use server::router;
use server::state::AppState;
use sha2::Digest;
use tower::ServiceExt;
use uuid::Uuid;

const TENANT_PERMISSIONS: &[&str] = &[
    "overview.view",
    "conversations.view",
    "conversations.manage",
    "customers.view",
    "customers.manage",
    "customers.export",
    "customers.erase",
    "ai_agent.view",
    "ai_agent.manage",
    "knowledge_base.view",
    "knowledge_base.manage",
    "integrations.view",
    "integrations.manage",
    "analytics.view",
    "members.view",
    "members.manage",
    "settings.view",
    "settings.manage",
    "billing.view",
    "billing.manage",
    "tenant.delete",
    "owner.assign",
    "audit.view",
    "widgets.view",
    "widgets.manage",
    "tools.view",
];

const VIEWER_PERMISSIONS: &[&str] = &[
    "overview.view",
    "conversations.view",
    "customers.view",
    "knowledge_base.view",
    "integrations.view",
    "widgets.view",
];

const TENANT_OPERATIONS: &[(&str, &str)] = &[
    ("/api/v1/tenant", "overview.view"),
    ("/api/v1/tenant/conversations", "conversations.view"),
    ("/api/v1/tenant/conversations/{id}", "conversations.view"),
    (
        "/api/v1/test/tenant/conversations/manage",
        "conversations.manage",
    ),
    (
        "/api/v1/tenant/conversations/{id}/messages",
        "conversations.view",
    ),
    ("/api/v1/test/tenant/members/manage", "members.manage"),
    ("/api/v1/test/tenant/members/{id}", "members.manage"),
    ("/api/v1/test/tenant/members/view", "members.view"),
    (
        "/api/v1/test/tenant/members/invitations/view",
        "members.view",
    ),
    (
        "/api/v1/test/tenant/members/invitations/manage",
        "members.manage",
    ),
    ("/api/v1/test/tenant/settings/manage", "settings.manage"),
    ("/api/v1/test/tenant/billing/view", "billing.view"),
    ("/api/v1/test/tenant/billing/manage", "billing.manage"),
    ("/api/v1/test/tenant/customers/view", "customers.view"),
    ("/api/v1/test/tenant/customers/manage", "customers.manage"),
    ("/api/v1/test/tenant/events", "conversations.view"),
    (
        "/api/v1/test/tenant/escalations/manage",
        "conversations.manage",
    ),
    ("/api/v1/test/tenant/escalations/view", "conversations.view"),
    ("/api/v1/test/tenant/skills/manage", "members.manage"),
    ("/api/v1/tenant/ai/config", "ai_agent.view"),
    ("/api/v1/test/tenant/ai/manage", "ai_agent.manage"),
    ("/api/v1/test/tenant/ai/view", "ai_agent.view"),
    ("/api/v1/tenant/ai/usage", "ai_agent.view"),
    ("/api/v1/tenant/ai/usage/summary", "ai_agent.view"),
    ("/api/v1/tenant/analytics/summary", "analytics.view"),
    ("/api/v1/tenant/analytics/timeseries", "analytics.view"),
    ("/api/v1/tenant/audit-logs", "audit.view"),
    ("/api/v1/tenant/billing/overview", "billing.view"),
];

const PLATFORM_OPERATIONS: &[&str] = &[
    "/api/v1/platform/tenants",
    "/api/v1/test/platform/admin",
    "/api/v1/test/platform/billing/view",
    "/api/v1/test/platform/billing/manage",
    "/api/v1/test/platform/diagnostics/view",
    "/api/v1/platform/ai/config",
    "/api/v1/platform/ai/prices",
    "/api/v1/platform/audit-logs",
    "/api/v1/platform/analytics/summary",
    "/api/v1/platform/analytics/ai-costs?from=2026-01-01&to=2026-01-02",
    "/api/v1/platform/health",
    "/api/v1/platform/ai-providers",
];

/// T047: deny-by-default sweep covering the create (POST), detail (GET),
/// and management write (PATCH) endpoints explicitly.  `__TENANT_DETAIL__`
/// is a sentinel expanded at runtime to
/// `/api/v1/platform/tenants/{seeded-tenant-id}` because the detail path
/// needs a real UUID.
const PLATFORM_OPERATIONS_DENY_BY_DEFAULT: &[(&str, Method)] = &[
    ("/api/v1/platform/access-session", Method::GET),
    ("/api/v1/platform/access-session/end", Method::POST),
    ("/api/v1/platform/tenants", Method::GET),
    ("/api/v1/platform/tenants", Method::POST),
    ("__TENANT_DETAIL__", Method::GET),
    ("__TENANT_DETAIL__", Method::PATCH),
    ("/api/v1/test/platform/admin", Method::GET),
    ("/api/v1/test/platform/billing/view", Method::GET),
    ("/api/v1/test/platform/billing/manage", Method::GET),
    ("/api/v1/test/platform/diagnostics/view", Method::GET),
    ("/api/v1/platform/analytics/summary", Method::GET),
    (
        "/api/v1/platform/analytics/ai-costs?from=2026-01-01&to=2026-01-02",
        Method::GET,
    ),
    ("/api/v1/platform/health", Method::GET),
    ("/api/v1/platform/ai-providers", Method::GET),
    ("/api/v1/platform/ai/prices", Method::GET),
    ("/api/v1/platform/ai/prices", Method::POST),
];

fn test_config(environment: Environment) -> config::AppConfig {
    session_fixture::configure_keys();
    config::AppConfig {
        database_url: "postgres://localhost:5432/test".into(),
        redis_url: "redis://127.0.0.1:6379".into(),
        port: 0,
        bind_address: "0.0.0.0".into(),
        environment,
        cors_allowed_origins: vec!["http://localhost:4200".into()],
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

#[tokio::test]
async fn platform_ai_price_api_is_authorized_audited_append_only_and_returns_conflicts() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let admin = seed_user(&pool, Some("super_admin")).await;
    let platform_non_admin = seed_user(&pool, Some("support")).await;
    let tenant_user = seed_user(&pool, None).await;
    let model = format!("rbac-price-{}", Uuid::new_v4().simple());
    let effective_from = chrono::Utc::now().to_rfc3339();
    let payload = json!({
        "provider": "openai",
        "model": model,
        "input_micro_usd_per_million": 1000000,
        "output_micro_usd_per_million": 2000000,
        "cached_input_micro_usd_per_million": 500000,
        "cache_write_micro_usd_per_million": 1500000,
        "effective_from": effective_from,
    });

    let unauthenticated = send(
        pool.clone(),
        Environment::Test,
        Request::get("/api/v1/platform/ai/prices")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let unauthenticated_post = send(
        pool.clone(),
        Environment::Test,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/platform/ai/prices")
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(unauthenticated_post.status(), StatusCode::UNAUTHORIZED);

    for user in [platform_non_admin, tenant_user] {
        let get = authenticated_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::GET,
            user,
            None,
            Environment::Test,
        )
        .await;
        assert_eq!(
            send(pool.clone(), Environment::Test, get).await.status(),
            StatusCode::FORBIDDEN
        );

        let post = authenticated_json_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::POST,
            user,
            None,
            Environment::Test,
            payload.clone(),
        )
        .await;
        assert_eq!(
            send(pool.clone(), Environment::Test, post).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    let created = send(
        pool.clone(),
        Environment::Test,
        authenticated_json_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::POST,
            admin,
            None,
            Environment::Test,
            payload.clone(),
        )
        .await,
    )
    .await;
    let created_status = created.status();
    let created_body = body_json(created).await;
    assert_eq!(created_status, StatusCode::CREATED, "{created_body}");
    let price_id = created_body["id"].as_str().expect("created price id");
    let price_uuid = Uuid::parse_str(price_id).expect("created price UUID");

    let listed = send(
        pool.clone(),
        Environment::Test,
        authenticated_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::GET,
            admin,
            None,
            Environment::Test,
        )
        .await,
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed_body = body_json(listed).await;
    assert!(listed_body["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|price| price["id"] == price_id));

    let duplicate = send(
        pool.clone(),
        Environment::Test,
        authenticated_json_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::POST,
            admin,
            None,
            Environment::Test,
            payload.clone(),
        )
        .await,
    )
    .await;
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(duplicate).await["error"]["code"], "conflict");

    let mut invalid = payload.clone();
    invalid["provider"] = json!("unknown");
    let invalid_response = send(
        pool.clone(),
        Environment::Test,
        authenticated_json_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::POST,
            admin,
            None,
            Environment::Test,
            invalid,
        )
        .await,
    )
    .await;
    assert_eq!(invalid_response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let mut invalid_rate = payload.clone();
    invalid_rate["output_micro_usd_per_million"] = json!(-1);
    let invalid_rate_response = send(
        pool.clone(),
        Environment::Test,
        authenticated_json_request(
            &pool,
            "/api/v1/platform/ai/prices",
            Method::POST,
            admin,
            None,
            Environment::Test,
            invalid_rate,
        )
        .await,
    )
    .await;
    assert_eq!(
        invalid_rate_response.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let owner = db::testing::seed_pool();
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action = 'ai_model_price.created' AND resource_id = $1",
    )
    .bind(price_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        audit_count, 1,
        "price and audit are committed by the same request transaction"
    );

    let update =
        sqlx::query("UPDATE ai_model_prices SET input_micro_usd_per_million = 7 WHERE id = $1")
            .bind(price_uuid)
            .execute(&pool)
            .await;
    assert!(
        update.is_err(),
        "runtime must not update an immutable price"
    );
    let delete = sqlx::query("DELETE FROM ai_model_prices WHERE id = $1")
        .bind(price_uuid)
        .execute(&pool)
        .await;
    assert!(
        delete.is_err(),
        "runtime must not delete an immutable price"
    );

    let platform = db::testing::seed_pool();
    for mutation in [
        "UPDATE ai_model_prices SET input_micro_usd_per_million = 7 WHERE id = $1",
        "DELETE FROM ai_model_prices WHERE id = $1",
    ] {
        let error = sqlx::query(mutation)
            .bind(price_uuid)
            .execute(&platform)
            .await
            .expect_err("database trigger must reject price mutations");
        assert!(
            error.to_string().contains("ai_model_prices is append-only"),
            "expected append-only trigger rejection, got {error}"
        );
    }
}

fn app_state(pool: sqlx::PgPool, environment: Environment) -> AppState {
    let cfg = test_config(environment);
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
            eprintln!("skipping RBAC live tests: DATABASE_URL not set");
            if require_db_tests() {
                panic!(
                    "REQUIRE_DB_TESTS=1 but DATABASE_URL is not set — refusing to silently skip RBAC tests"
                );
            }
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 4, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        eprintln!("skipping RBAC live tests: DATABASE_URL is unreachable");
        if require_db_tests() {
            panic!(
                "REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable — refusing to silently skip RBAC tests"
            );
        }
        return None;
    }
    Some(pool)
}

async fn send(pool: sqlx::PgPool, environment: Environment, request: Request<Body>) -> Response {
    router::app_with_test_routes(app_state(pool, environment))
        .oneshot(request)
        .await
        .expect("request should complete")
}

async fn session_cookie(pool: &sqlx::PgPool, user_id: Uuid, environment: Environment) -> String {
    session_fixture::configure_keys();
    let issued = session_fixture::start(pool, &environment, user_id).await;
    format!("__Host-app_session={}", issued.access_token)
}

async fn authenticated_request(
    pool: &sqlx::PgPool,
    uri: &str,
    method: Method,
    user_id: Uuid,
    tenant_id: Option<Uuid>,
    environment: Environment,
) -> Request<Body> {
    let mut builder = Request::builder().uri(uri).method(method);
    if environment == Environment::Production {
        builder = builder
            .header("cookie", session_cookie(pool, user_id, environment).await)
            .header("origin", "http://localhost:4200")
            .header("x-requested-with", "XMLHttpRequest");
    } else {
        builder = builder.header("X-Dev-User-Id", user_id.to_string());
    }
    if let Some(tenant_id) = tenant_id {
        builder = builder.header("X-Tenant-ID", tenant_id.to_string());
    }
    builder.body(Body::empty()).unwrap()
}

async fn authenticated_json_request(
    pool: &sqlx::PgPool,
    uri: &str,
    method: Method,
    user_id: Uuid,
    tenant_id: Option<Uuid>,
    environment: Environment,
    body: Value,
) -> Request<Body> {
    let mut builder = Request::builder()
        .uri(uri)
        .method(method)
        .header("content-type", "application/json");
    if environment == Environment::Production {
        builder = builder
            .header("cookie", session_cookie(pool, user_id, environment).await)
            .header("origin", "http://localhost:4200")
            .header("x-requested-with", "XMLHttpRequest");
    } else {
        builder = builder.header("X-Dev-User-Id", user_id.to_string());
    }
    if let Some(tenant_id) = tenant_id {
        builder = builder.header("X-Tenant-ID", tenant_id.to_string());
    }
    builder
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

async fn body_json(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn seed_user(pool: &sqlx::PgPool, platform_role: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (email, display_name, platform_role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("rbac_{}@example.com", Uuid::new_v4()))
    .bind("RBAC User")
    .bind(platform_role)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn seed_tenant(pool: &sqlx::PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind("RBAC Tenant")
        .bind(format!("rbac-{}", Uuid::new_v4().simple()))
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

async fn seed_invitation(
    _pool: &sqlx::PgPool,
    tenant_id: Uuid,
    email: &str,
    invited_by: Uuid,
) -> Uuid {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token_hash = hex::encode(sha2::Sha256::digest(bytes));
    sqlx::query_scalar(
        "INSERT INTO tenant_invitations (tenant_id, email, role, token_hash, invited_by, expires_at) VALUES ($1, $2, 'agent', $3, $4, now() + interval '7 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(email)
    .bind(token_hash)
    .bind(invited_by)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn assert_status(
    pool: &sqlx::PgPool,
    environment: Environment,
    uri: &str,
    user_id: Uuid,
    tenant_id: Option<Uuid>,
    expected: StatusCode,
) {
    let response = send(
        pool.clone(),
        environment.clone(),
        authenticated_request(pool, uri, Method::GET, user_id, tenant_id, environment).await,
    )
    .await;
    let status = response.status();
    if status != expected {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        panic!(
            "unexpected status for {uri}: {status} (expected {expected}): {}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

#[tokio::test]
async fn protected_routes_authenticate_before_authorizing_without_live_dependencies() {
    let pool = db::lazy_pool(
        "postgres://127.0.0.1:1/unreachable",
        1,
        Duration::from_millis(1),
    );
    let response = send(
        pool,
        Environment::Test,
        Request::get("/api/v1/test/platform/admin")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(response).await["error"]["code"],
        "unauthenticated"
    );
}

#[tokio::test]
async fn anonymous_foreign_origin_protected_request_returns_401_before_csrf() {
    let pool = db::lazy_pool(
        "postgres://127.0.0.1:1/unreachable",
        1,
        Duration::from_millis(1),
    );
    let mut config = test_config(Environment::Test);
    config.cors_allowed_origins = vec!["https://dashboard.example".into()];
    let response = router::app_with_test_routes(AppState {
        config: Arc::new(config.clone()),
        db: pool.clone(),
        cache: Arc::new(cache::Cache::new("redis://127.0.0.1:6379").unwrap()),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(45)),
        ai: ai::AiService::from_config(pool, &config).unwrap(),
        budget_resolver: Arc::new(cache::limiter::BudgetResolver::new(10_000)),
    })
    .oneshot(
        Request::post("/api/v1/auth/logout")
            .header("origin", "https://evil.example")
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(response).await["error"]["code"],
        "unauthenticated"
    );
}

// Every tenant role except Owner has at least one role-derived allow and one
// role-derived deny in the same (tenant) scope.  Owner holds every tenant
// permission, making a same-scope role-derived denial impossible by
// definition; cross-scope denial (platform routes) and missing-effective-set
// fail-closed are verified separately (see
// [`full_access_roles_do_not_bypass_missing_effective_permissions`] and the
// cross-scope switch/platform assertions below).
#[tokio::test]
async fn all_tenant_roles_have_representative_allows_and_denies() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let cases = [
        ("owner", "/api/v1/test/tenant/settings/manage", None),
        (
            "admin",
            "/api/v1/test/tenant/settings/manage",
            Some("/api/v1/test/tenant/billing/manage"),
        ),
        (
            "manager",
            "/api/v1/test/tenant/members/manage",
            Some("/api/v1/test/tenant/settings/manage"),
        ),
        (
            "agent",
            "/api/v1/test/tenant/conversations/manage",
            Some("/api/v1/test/tenant/settings/manage"),
        ),
        (
            "viewer",
            "/api/v1/tenant",
            Some("/api/v1/test/tenant/conversations/manage"),
        ),
    ];

    for (role, allowed_uri, denied_uri) in cases {
        let user_id = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, user_id, role).await;
        assert_status(
            &pool,
            Environment::Test,
            allowed_uri,
            user_id,
            Some(tenant_id),
            StatusCode::OK,
        )
        .await;
        let access = PlatformAccess::sign_in(&pool, &Environment::Test, user_id).await;
        let switch = send(pool.clone(), Environment::Test, access.switch(tenant_id)).await;
        assert_eq!(switch.status(), StatusCode::FORBIDDEN);
        assert_status(
            &pool,
            Environment::Test,
            "/api/v1/platform/tenants",
            user_id,
            None,
            StatusCode::FORBIDDEN,
        )
        .await;
        if let Some(denied_uri) = denied_uri {
            assert_status(
                &pool,
                Environment::Test,
                denied_uri,
                user_id,
                Some(tenant_id),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
    }
}

#[tokio::test]
async fn customer_operations_follow_the_tenant_role_matrix() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;

    for (role, expected) in [
        ("owner", [true, true]),
        ("admin", [true, true]),
        ("manager", [true, true]),
        ("agent", [true, true]),
        ("viewer", [true, false]),
    ] {
        let user_id = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, user_id, role).await;
        for ((uri, _), allowed) in TENANT_OPERATIONS
            .iter()
            .filter(|(_, permission)| matches!(*permission, "customers.view" | "customers.manage"))
            .zip(expected)
        {
            assert_status(
                &pool,
                Environment::Test,
                uri,
                user_id,
                Some(tenant_id),
                if allowed {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
            )
            .await;
        }
    }
}

#[tokio::test]
async fn tenant_team_routes_cover_actual_methods_for_roles_and_anonymous_callers() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    for role in ["owner", "admin", "manager", "agent", "viewer"] {
        let tenant_id = seed_tenant(&pool).await;
        let actor = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, actor, role).await;

        let target = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, target, "agent").await;
        let target_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM tenant_memberships WHERE tenant_id = $1 AND user_id = $2",
        )
        .bind(tenant_id)
        .bind(target)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();

        let invitation_id = seed_invitation(
            &pool,
            tenant_id,
            &format!("invite-{role}-{}@example.com", Uuid::new_v4().simple()),
            actor,
        )
        .await;

        let expected_ok = matches!(role, "owner" | "admin" | "manager");

        let get_response = send(
            pool.clone(),
            Environment::Test,
            authenticated_request(
                &pool,
                "/api/v1/tenant/members",
                Method::GET,
                actor,
                Some(tenant_id),
                Environment::Test,
            )
            .await,
        )
        .await;
        assert_eq!(
            get_response.status(),
            if expected_ok {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            "unexpected GET /tenant/members result for {role}"
        );

        let invitations_get_response = send(
            pool.clone(),
            Environment::Test,
            authenticated_request(
                &pool,
                "/api/v1/tenant/members/invitations",
                Method::GET,
                actor,
                Some(tenant_id),
                Environment::Test,
            )
            .await,
        )
        .await;
        assert_eq!(
            invitations_get_response.status(),
            if expected_ok {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            "unexpected GET /tenant/members/invitations result for {role}"
        );

        let post_response = send(
            pool.clone(),
            Environment::Test,
            authenticated_json_request(
                &pool,
                "/api/v1/tenant/members/invitations",
                Method::POST,
                actor,
                Some(tenant_id),
                Environment::Test,
                json!({
                    "email": format!("post-{role}-{}@example.com", Uuid::new_v4().simple()),
                    "role": "agent",
                }),
            )
            .await,
        )
        .await;
        assert_eq!(
            post_response.status(),
            if expected_ok {
                StatusCode::CREATED
            } else {
                StatusCode::FORBIDDEN
            },
            "unexpected POST /tenant/members/invitations result for {role}"
        );

        let patch_response = send(
            pool.clone(),
            Environment::Test,
            authenticated_json_request(
                &pool,
                &format!("/api/v1/tenant/members/{target_id}"),
                Method::PATCH,
                actor,
                Some(tenant_id),
                Environment::Test,
                json!({"status": "disabled"}),
            )
            .await,
        )
        .await;
        assert_eq!(
            patch_response.status(),
            if expected_ok {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            "unexpected PATCH /tenant/members/{{id}} result for {role}"
        );

        let delete_response = send(
            pool.clone(),
            Environment::Test,
            authenticated_request(
                &pool,
                &format!("/api/v1/tenant/members/invitations/{invitation_id}"),
                Method::DELETE,
                actor,
                Some(tenant_id),
                Environment::Test,
            )
            .await,
        )
        .await;
        assert_eq!(
            delete_response.status(),
            if expected_ok {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::FORBIDDEN
            },
            "unexpected DELETE /tenant/members/invitations/{{id}} result for {role}"
        );
    }
}

#[tokio::test]
async fn anonymous_team_routes_are_rejected_before_authorization() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let target = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, target, "agent").await;
    let target_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM tenant_memberships WHERE tenant_id = $1 AND user_id = $2",
    )
    .bind(tenant_id)
    .bind(target)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let invitation_id = seed_invitation(&pool, tenant_id, "anon-invite@example.com", target).await;

    let requests = [
        Request::get("/api/v1/tenant/members")
            .header("X-Tenant-ID", tenant_id.to_string())
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/v1/tenant/members/invitations")
            .header("X-Tenant-ID", tenant_id.to_string())
            .body(Body::empty())
            .unwrap(),
        Request::post("/api/v1/tenant/members/invitations")
            .header("X-Tenant-ID", tenant_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({"email":"anon@example.com","role":"agent"})).unwrap(),
            ))
            .unwrap(),
        Request::builder()
            .uri(format!("/api/v1/tenant/members/{target_id}"))
            .method(Method::PATCH)
            .header("X-Tenant-ID", tenant_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({"status":"disabled"})).unwrap(),
            ))
            .unwrap(),
        Request::delete(format!(
            "/api/v1/tenant/members/invitations/{invitation_id}"
        ))
        .header("X-Tenant-ID", tenant_id.to_string())
        .body(Body::empty())
        .unwrap(),
    ];

    for request in requests {
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn production_staff_team_route_matrix_is_method_aware() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let target = seed_user(&pool, Some("developer")).await;
    seed_membership(&pool, tenant_id, target, "agent").await;
    let target_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM tenant_memberships WHERE tenant_id = $1 AND user_id = $2",
    )
    .bind(tenant_id)
    .bind(target)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let invitation_id = seed_invitation(&pool, tenant_id, "prod-invite@example.com", target).await;

    for role in ["super_admin", "developer", "support", "sales", "finance"] {
        let actor = seed_user(&pool, Some(role)).await;
        let access = PlatformAccess::open(
            &pool,
            &Environment::Production,
            actor,
            tenant_id,
            |request| send(pool.clone(), Environment::Production, request),
        )
        .await;
        let can_view = matches!(role, "super_admin" | "developer" | "sales" | "finance");
        let can_manage = role == "super_admin";

        let get_response = send(
            pool.clone(),
            Environment::Production,
            access.scoped_request(Method::GET, "/api/v1/tenant/members", tenant_id, None),
        )
        .await;
        assert_eq!(
            get_response.status(),
            if can_view {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );

        let invitations_get_response = send(
            pool.clone(),
            Environment::Production,
            access.scoped_request(
                Method::GET,
                "/api/v1/tenant/members/invitations",
                tenant_id,
                None,
            ),
        )
        .await;
        assert_eq!(
            invitations_get_response.status(),
            if can_view {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );

        let post_response = send(
            pool.clone(),
            Environment::Production,
            access.scoped_request(
                Method::POST,
                "/api/v1/tenant/members/invitations",
                tenant_id,
                Some(json!({"email": format!("prod-{role}@example.com"), "role": "agent"})),
            ),
        )
        .await;
        assert_eq!(
            post_response.status(),
            if can_manage {
                StatusCode::CREATED
            } else {
                StatusCode::FORBIDDEN
            }
        );

        let patch_response = send(
            pool.clone(),
            Environment::Production,
            access.scoped_request(
                Method::PATCH,
                &format!("/api/v1/tenant/members/{target_id}"),
                tenant_id,
                Some(json!({"status": "disabled"})),
            ),
        )
        .await;
        assert_eq!(
            patch_response.status(),
            if can_manage {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );

        let delete_response = send(
            pool.clone(),
            Environment::Production,
            access.scoped_request(
                Method::DELETE,
                &format!("/api/v1/tenant/members/invitations/{invitation_id}"),
                tenant_id,
                None,
            ),
        )
        .await;
        assert_eq!(
            delete_response.status(),
            if can_manage {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::FORBIDDEN
            }
        );
    }
}

// Owner and Super Admin own every permission in their respective scopes,
// making a role-derived same-scope denial impossible (it would contradict the
// canonical matrix).  Their fail-closed coverage relies on:
//   - Cross-scope denial (see [`all_tenant_roles_have_representative_allows_and_denies`]
//     and [`all_platform_roles_have_representative_allows_and_denies`] for per-role
//     cross-scope assertions)
//   - Missing-effective-set denial (verified below — clear the PermissionSet
//     extension and confirm the guard still rejects)
#[tokio::test]
async fn full_access_roles_do_not_bypass_missing_effective_permissions() {
    let tenant_context = tenancy::TenantContext {
        tenant_id: Uuid::nil(),
        tenant_status: "active".into(),
        principal_kind: identity::PrincipalKind::Tenant,
        tenant_role: Some(authz::TenantRole::Owner),
        permissions: authz::PermissionSet::default(),
        request_id: String::new(),
    };
    let tenant_response = Router::new()
        .route(
            "/",
            get(|| async { StatusCode::OK })
                .route_layer(authz::require_permission(authz::Permission::SettingsManage)),
        )
        .layer(Extension(tenant_context))
        .layer(Extension(authz::PermissionSet::default()))
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(tenant_response.status(), StatusCode::FORBIDDEN);

    let platform_response = Router::new()
        .route(
            "/",
            get(|| async { StatusCode::OK })
                .route_layer(authz::require_permission(authz::Permission::PlatformAdmin)),
        )
        .layer(Extension(identity::Principal {
            user_id: Uuid::nil(),
            email: "root@example.com".into(),
            display_name: "Root".into(),
            platform_role: Some(identity::PlatformRole::SuperAdmin),
            invalid_platform_role: false,
        }))
        .layer(Extension(authz::PermissionSet::default()))
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(platform_response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn invalid_platform_role_is_authenticated_but_denied_on_protected_routes() {
    // Unrecognized platform role → platform_role = None → empty PermissionSet → 403
    let principal = identity::Principal {
        user_id: Uuid::nil(),
        email: "legacy@example.com".into(),
        display_name: "Legacy".into(),
        platform_role: None,
        invalid_platform_role: true,
    };
    let platform_response = Router::new()
        .route(
            "/",
            get(|| async { StatusCode::OK }).route_layer(authz::require_permission(
                authz::Permission::PlatformTenantsList,
            )),
        )
        .layer(axum::middleware::from_fn(
            authz::platform_permission_middleware,
        ))
        .layer(Extension(principal.clone()))
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(platform_response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn invalid_platform_role_can_authenticate_and_me_returns_empty_platform_permissions() {
    // Simulate a user whose stored platform_role is unrecognized:
    // principal_from_row parses it to None and sets invalid_platform_role=true.
    // build_me_response must no longer reject these users.
    let principal = identity::Principal {
        user_id: Uuid::nil(),
        email: "legacy@example.com".into(),
        display_name: "Legacy".into(),
        platform_role: None,
        invalid_platform_role: true,
    };
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    match tenancy::routes::build_me_response(&pool, principal, false).await {
        Ok(response) => {
            assert!(response.platform_role.is_none());
            assert!(response.platform_permissions.is_empty());
            assert!(response.staff_tenant_permissions.is_none());
        }
        Err(error) => panic!("unrecognized platform role should not be denied, got: {error:?}"),
    };
}

// Every platform role except Super Admin has at least one role-derived allow
// and one role-derived deny in the same (platform) scope.  Super Admin holds
// every platform permission, making a same-scope role-derived denial
// impossible; cross-scope denial (nonexistent tenant) and missing-effective-
// set fail-closed are verified separately (see
// [`full_access_roles_do_not_bypass_missing_effective_permissions`] and the
// else-branch below).
#[tokio::test]
async fn all_platform_roles_have_representative_allows_and_denies() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let cases = [
        ("super_admin", "/api/v1/test/platform/admin", None),
        (
            "developer",
            "/api/v1/test/platform/diagnostics/view",
            Some("/api/v1/test/platform/admin"),
        ),
        (
            "support",
            "/api/v1/platform/tenants",
            Some("/api/v1/test/platform/diagnostics/view"),
        ),
        (
            "sales",
            "/api/v1/platform/tenants",
            Some("/api/v1/test/platform/billing/view"),
        ),
        (
            "finance",
            "/api/v1/test/platform/billing/view",
            Some("/api/v1/test/platform/admin"),
        ),
    ];

    for (role, allowed_uri, denied_uri) in cases {
        let user_id = seed_user(&pool, Some(role)).await;
        assert_status(
            &pool,
            Environment::Test,
            allowed_uri,
            user_id,
            None,
            StatusCode::OK,
        )
        .await;
        let access =
            PlatformAccess::open(&pool, &Environment::Test, user_id, tenant_id, |request| {
                send(pool.clone(), Environment::Test, request)
            })
            .await;
        let response = send(
            pool.clone(),
            Environment::Test,
            access.scoped_request(Method::GET, "/api/v1/tenant", tenant_id, None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        if let Some(denied_uri) = denied_uri {
            assert_status(
                &pool,
                Environment::Test,
                denied_uri,
                user_id,
                None,
                StatusCode::FORBIDDEN,
            )
            .await;
        } else {
            // Cross-scope denial: Super Admin accessing a tenant route for
            // a nonexistent tenant still fails closed (tenant not found).
            assert_status(
                &pool,
                Environment::Test,
                "/api/v1/tenant",
                user_id,
                Some(Uuid::new_v4()),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
    }
}

#[tokio::test]
async fn protected_routes_distinguish_anonymous_401_from_permission_403() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let viewer = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, viewer, "viewer").await;

    let anonymous = send(
        pool.clone(),
        Environment::Test,
        Request::get("/api/v1/platform/tenants")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(anonymous).await["error"]["code"],
        "unauthenticated"
    );

    let denied = send(
        pool.clone(),
        Environment::Test,
        authenticated_request(
            &pool,
            "/api/v1/test/tenant/settings/manage",
            Method::GET,
            viewer,
            Some(tenant_id),
            Environment::Test,
        )
        .await,
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let body = body_json(denied).await;
    assert_eq!(body["error"]["code"], "unauthorized");
    assert_eq!(body["error"]["message"], "Access denied");
}

#[tokio::test]
async fn no_role_user_is_denied_by_every_protected_api_route() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user_id = seed_user(&pool, None).await;
    let tenant_id = seed_tenant(&pool).await;

    for (uri, _) in TENANT_OPERATIONS {
        assert_status(
            &pool,
            Environment::Test,
            uri,
            user_id,
            Some(tenant_id),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    for uri in PLATFORM_OPERATIONS {
        assert_status(
            &pool,
            Environment::Test,
            uri,
            user_id,
            None,
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    let access = PlatformAccess::sign_in(&pool, &Environment::Test, user_id).await;
    let switch = send(pool.clone(), Environment::Test, access.switch(tenant_id)).await;
    assert!(!switch.status().is_success());
}

#[tokio::test]
async fn permission_denial_writes_audit_reason_without_exposing_permission() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let viewer = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, viewer, "viewer").await;

    let response = send(
        pool.clone(),
        Environment::Test,
        authenticated_request(
            &pool,
            "/api/v1/test/tenant/settings/manage",
            Method::GET,
            viewer,
            Some(tenant_id),
            Environment::Test,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(!body_json(response)
        .await
        .to_string()
        .contains("settings.manage"));

    // Give the async audit write a moment to flush.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_logs WHERE actor_user_id = $1 AND action = 'tenant.access_denied' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(viewer)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(details["reason"], "permission_denied");
    assert_eq!(details["requested_tenant_id"], json!(tenant_id));
}

#[tokio::test]
async fn me_returns_exact_tenant_permission_payloads() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    for (role, expected) in [
        ("owner", TENANT_PERMISSIONS),
        ("viewer", VIEWER_PERMISSIONS),
    ] {
        let user_id = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, user_id, role).await;
        let response = send(
            pool.clone(),
            Environment::Test,
            authenticated_request(
                &pool,
                "/api/v1/me",
                Method::GET,
                user_id,
                None,
                Environment::Test,
            )
            .await,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        let (email, display_name): (String, String) =
            sqlx::query_as("SELECT email, display_name FROM users WHERE id = $1")
                .bind(user_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let (tenant_name, tenant_slug): (String, String) =
            sqlx::query_as("SELECT name, slug FROM tenants WHERE id = $1")
                .bind(tenant_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            body,
            json!({
                "id": user_id,
                "email": email,
                "displayName": display_name,
                "platformRole": null,
                "platformPermissions": [],
                "staffTenantPermissions": null,
                "memberships": [{
                    "tenantId": tenant_id,
                    "tenantName": tenant_name,
                    "tenantSlug": tenant_slug,
                    "role": role,
                    "permissions": expected
                }]
            })
        );
    }
}

#[tokio::test]
async fn me_returns_exact_platform_support_payload_in_production() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user_id = seed_user(&pool, Some("support")).await;
    let response = send(
        pool.clone(),
        Environment::Production,
        authenticated_request(
            &pool,
            "/api/v1/me",
            Method::GET,
            user_id,
            None,
            Environment::Production,
        )
        .await,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let (email, display_name): (String, String) =
        sqlx::query_as("SELECT email, display_name FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        body,
        json!({
            "id": user_id,
            "email": email,
            "displayName": display_name,
            "platformRole": "support",
            "platformPermissions": [
                "platform.tenants.list",
                "platform.tenants.switch",
                "platform.tenants.manage",
                "platform.analytics.view",
                "platform.audit.view"
            ],
            "staffTenantPermissions": [
                "overview.view",
                "conversations.view",
                "conversations.manage",
                "customers.view",
                "customers.manage",
                "knowledge_base.view",
                "widgets.view"
            ],
            "memberships": []
        })
    );
}

#[tokio::test]
async fn tenant_role_change_takes_effect_on_the_next_request() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let user_id = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, user_id, "owner").await;

    assert_status(
        &pool,
        Environment::Test,
        "/api/v1/test/tenant/settings/manage",
        user_id,
        Some(tenant_id),
        StatusCode::OK,
    )
    .await;
    sqlx::query(
        "UPDATE tenant_memberships SET role = 'viewer' WHERE tenant_id = $1 AND user_id = $2",
    )
    .bind(tenant_id)
    .bind(user_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_status(
        &pool,
        Environment::Test,
        "/api/v1/test/tenant/settings/manage",
        user_id,
        Some(tenant_id),
        StatusCode::FORBIDDEN,
    )
    .await;
}

#[tokio::test]
async fn platform_role_change_takes_effect_on_the_next_request() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user_id = seed_user(&pool, Some("super_admin")).await;

    assert_status(
        &pool,
        Environment::Test,
        "/api/v1/test/platform/admin",
        user_id,
        None,
        StatusCode::OK,
    )
    .await;
    sqlx::query("UPDATE users SET platform_role = 'support' WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_status(
        &pool,
        Environment::Test,
        "/api/v1/test/platform/admin",
        user_id,
        None,
        StatusCode::FORBIDDEN,
    )
    .await;
}

#[tokio::test]
async fn database_constraints_reject_unknown_role_values() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    let tenant_user = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, tenant_user, "viewer").await;
    let platform_user = seed_user(&pool, Some("support")).await;

    let tenant_result = sqlx::query(
        "UPDATE tenant_memberships SET role = 'legacy_role' WHERE tenant_id = $1 AND user_id = $2",
    )
    .bind(tenant_id)
    .bind(tenant_user)
    .execute(&db::testing::seed_pool())
    .await;
    let platform_result =
        sqlx::query("UPDATE users SET platform_role = 'legacy_role' WHERE id = $1")
            .bind(platform_user)
            .execute(&pool)
            .await;

    assert!(tenant_result.is_err());
    assert!(platform_result.is_err());
}

#[tokio::test]
async fn staff_tenant_access_is_environment_aware() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let tenant_id = seed_tenant(&pool).await;
    // Real conversation for the `/conversations/{id}` routes.
    let customer_id: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'RBAC Customer') RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let conversation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
         VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    // `/tenant/ai/config` answers 404 until the tenant has an AI config.
    sqlx::query(
        "INSERT INTO ai_configurations (tenant_id, provider, model, fallbacks) \
         VALUES ($1, 'openai', 'gpt-4', '[]'::jsonb)",
    )
    .bind(tenant_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let resolve = |uri: &str| {
        if uri.starts_with("/api/v1/tenant/conversations/") {
            uri.replace("{id}", &conversation_id.to_string())
        } else {
            uri.to_string()
        }
    };
    let roles = ["super_admin", "developer", "support", "sales", "finance"];

    for role in roles {
        let user_id = seed_user(&pool, Some(role)).await;
        let access = PlatformAccess::open(
            &pool,
            &Environment::Development,
            user_id,
            tenant_id,
            |request| send(pool.clone(), Environment::Development, request),
        )
        .await;
        for (uri, _) in TENANT_OPERATIONS {
            let request = access.scoped_request(Method::GET, &resolve(uri), tenant_id, None);
            assert_eq!(
                send(pool.clone(), Environment::Development, request)
                    .await
                    .status(),
                StatusCode::OK
            );
        }
    }

    for role in roles {
        let user_id = seed_user(&pool, Some(role)).await;
        let access = PlatformAccess::open(
            &pool,
            &Environment::Production,
            user_id,
            tenant_id,
            |request| send(pool.clone(), Environment::Production, request),
        )
        .await;
        // Expected access is derived from the authoritative staff matrix so
        // the list of routes and the matrix cannot drift apart.
        let platform_role = match role {
            "super_admin" => identity::PlatformRole::SuperAdmin,
            "developer" => identity::PlatformRole::Developer,
            "support" => identity::PlatformRole::Support,
            "sales" => identity::PlatformRole::Sales,
            "finance" => identity::PlatformRole::Finance,
            _ => unreachable!(),
        };
        let granted = authz::staff_tenant_permissions(platform_role, true);
        let expected: Vec<bool> = TENANT_OPERATIONS
            .iter()
            .map(|(_, code)| {
                let permission: authz::Permission = code.parse().expect("known permission code");
                granted.contains(&permission)
            })
            .collect();
        for ((uri, _), allowed) in TENANT_OPERATIONS.iter().zip(expected) {
            let request = access.scoped_request(Method::GET, &resolve(uri), tenant_id, None);
            let response = send(pool.clone(), Environment::Production, request).await;
            assert_eq!(
                response.status(),
                if allowed {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "unexpected production result for {role} on {uri}"
            );
        }
    }
}

// PlatformTenantsManage is held by Super Admin and Support only.  Every
// other platform role (Developer, Sales, Finance) plus plain tenant users
// must be rejected with 403 on POST /api/v1/platform/tenants, and anonymous
// callers with 401 — independent of the create-tenant handler's own
// validation logic (which is exercised separately in platform_tenants.rs).
#[tokio::test]
async fn platform_tenants_create_allow_manage_deny_others() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let unique = Uuid::new_v4().simple().to_string();
    let allowed = ["super-admin", "support"];
    let denied = ["developer", "sales", "finance"];

    for role in allowed {
        let user_id = seed_user(&pool, Some(role.replace('-', "_").as_str())).await;
        let slug = format!("ok-{role}-{unique}");
        let body = serde_json::to_vec(&json!({
            "name": format!("Test {role}"),
            "slug": slug,
        }))
        .unwrap();
        let request = Request::post("/api/v1/platform/tenants")
            .header("X-Dev-User-Id", user_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_eq!(
            response.status(),
            StatusCode::CREATED,
            "expected 201 for role={role}, got {}",
            response.status()
        );
    }

    for role in denied {
        let user_id = seed_user(&pool, Some(role)).await;
        let slug = format!("no-{role}-{unique}");
        let body = serde_json::to_vec(&json!({
            "name": format!("Test {role}"),
            "slug": slug,
        }))
        .unwrap();
        let request = Request::post("/api/v1/platform/tenants")
            .header("X-Dev-User-Id", user_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for role={role}, got {}",
            response.status()
        );
    }

    // Plain tenant user (no platform role) → 403 even with a valid body.
    let tenant_id = seed_tenant(&pool).await;
    let tenant_user = seed_user(&pool, None).await;
    seed_membership(&pool, tenant_id, tenant_user, "admin").await;
    let slug = format!("tenantuser-{unique}");
    let body = serde_json::to_vec(&json!({
        "name": "Tenant User Create",
        "slug": slug,
    }))
    .unwrap();
    let request = Request::post("/api/v1/platform/tenants")
        .header("X-Dev-User-Id", tenant_user.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let response = send(pool.clone(), Environment::Test, request).await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "expected 403 for tenant user, got {}",
        response.status()
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "unauthorized");

    // Anonymous → 401 (auth runs before authorization).
    let body = serde_json::to_vec(&json!({
        "name": "Anonymous Create",
        "slug": format!("anon-{unique}"),
    }))
    .unwrap();
    let request = Request::post("/api/v1/platform/tenants")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let response = send(pool, Environment::Test, request).await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "expected 401 for anonymous, got {}",
        response.status()
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "unauthenticated");
}

#[tokio::test]
async fn me_staff_tenant_permissions_follow_environment_for_every_platform_role() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let production_expected = [
        ("super_admin", TENANT_PERMISSIONS),
        (
            "developer",
            &[
                "overview.view",
                "conversations.view",
                "customers.view",
                "knowledge_base.view",
                "integrations.view",
                "analytics.view",
                "members.view",
                "settings.view",
                "widgets.view",
            ][..],
        ),
        (
            "support",
            &[
                "overview.view",
                "conversations.view",
                "conversations.manage",
                "customers.view",
                "customers.manage",
                "knowledge_base.view",
                "widgets.view",
            ][..],
        ),
        (
            "sales",
            &[
                "overview.view",
                "analytics.view",
                "members.view",
                "settings.view",
            ][..],
        ),
        (
            "finance",
            &[
                "overview.view",
                "analytics.view",
                "members.view",
                "settings.view",
                "billing.view",
            ][..],
        ),
    ];

    for (role, production_permissions) in production_expected {
        let user_id = seed_user(&pool, Some(role)).await;
        for (environment, expected) in [
            (Environment::Development, TENANT_PERMISSIONS),
            (Environment::Production, production_permissions),
        ] {
            let response = send(
                pool.clone(),
                environment.clone(),
                authenticated_request(
                    &pool,
                    "/api/v1/me",
                    Method::GET,
                    user_id,
                    None,
                    environment.clone(),
                )
                .await,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                body_json(response).await["staffTenantPermissions"],
                json!(expected),
                "unexpected /me staff permissions for {role} in {environment:?}"
            );
        }
    }
}

// US2 (T023) — `GET /api/v1/platform/tenants/{id}` is read-only and gated by
// `platform.tenants.list` (every platform role) but rejected for tenant users.
#[tokio::test]
async fn platform_tenant_detail_allowed_for_every_platform_role() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let tenant_id = seed_tenant(&pool).await;
    let roles = ["super_admin", "developer", "support", "sales", "finance"];

    for role in roles {
        let user_id = seed_user(&pool, Some(role)).await;
        let response = send(
            pool.clone(),
            Environment::Test,
            authenticated_request(
                &pool,
                &format!("/api/v1/platform/tenants/{tenant_id}"),
                Method::GET,
                user_id,
                None,
                Environment::Test,
            )
            .await,
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "expected 200 for role={role} on GET /platform/tenants/{{id}}"
        );
    }
}

#[tokio::test]
async fn platform_tenant_detail_denied_for_every_tenant_role() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let tenant_id = seed_tenant(&pool).await;
    let roles = ["owner", "admin", "manager", "agent", "viewer"];

    for role in roles {
        let user_id = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, user_id, role).await;
        let response = send(
            pool.clone(),
            Environment::Test,
            authenticated_request(
                &pool,
                &format!("/api/v1/platform/tenants/{tenant_id}"),
                Method::GET,
                user_id,
                None,
                Environment::Test,
            )
            .await,
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for tenant role={role} on GET /platform/tenants/{{id}}"
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "unauthorized");
    }
}

// US2 (T023) — bad `status` filter on the list endpoint is a 422
// `validation_failed` with a per-field `details` array, independent of the
// tenant-list RBAC tests above.
#[tokio::test]
async fn platform_tenants_list_invalid_status_filter_returns_422() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let user_id = seed_user(&pool, Some("super_admin")).await;
    let response = send(
        pool.clone(),
        Environment::Test,
        authenticated_request(
            &pool,
            "/api/v1/platform/tenants?status=invalid",
            Method::GET,
            user_id,
            None,
            Environment::Test,
        )
        .await,
    )
    .await;

    assert_eq!(
        response.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "expected 422 for status=invalid"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"]
        .as_array()
        .expect("details must be an array");
    assert!(
        details
            .iter()
            .any(|d| d["field"] == "status" && d["code"] == "invalid_value"),
        "expected a status invalid_value detail, got: {details:?}"
    );
}

// US3 (T031) — PATCH /api/v1/platform/tenants/{id} is gated by
// `platform.tenants.manage`, held by Super Admin and Support only. Every
// other platform role (Developer, Sales, Finance) and every tenant role
// (Owner, Admin, Manager, Agent, Viewer) must be rejected with 403, and
// anonymous callers with 401 — independent of the update_tenant handler's
// own validation logic (which is exercised separately in platform_tenants.rs).
#[tokio::test]
async fn platform_tenants_update_allow_manage_deny_others() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let tenant_id = seed_tenant(&pool).await;
    let unique = Uuid::new_v4().simple().to_string();

    // Allowed: super_admin + support must reach the handler (we accept any
    // non-401/non-403 response; the handler's own validation is tested in
    // platform_tenants.rs).
    for role in ["super_admin", "support"] {
        let user_id = seed_user(&pool, Some(role)).await;
        let body = serde_json::to_vec(&json!({
            "name": format!("Updated by {role} {unique}"),
        }))
        .unwrap();
        let request = Request::patch(format!("/api/v1/platform/tenants/{tenant_id}"))
            .header("X-Dev-User-Id", user_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_ne!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "allowed role {role} must not be 401"
        );
        assert_ne!(
            response.status(),
            StatusCode::FORBIDDEN,
            "allowed role {role} must not be 403, got {}",
            response.status()
        );
    }

    // Denied: other platform roles → 403.
    for role in ["developer", "sales", "finance"] {
        let user_id = seed_user(&pool, Some(role)).await;
        let body = serde_json::to_vec(&json!({ "name": format!("Updated by {role}") })).unwrap();
        let request = Request::patch(format!("/api/v1/platform/tenants/{tenant_id}"))
            .header("X-Dev-User-Id", user_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for platform role={role} on PATCH /platform/tenants/{{id}}, got {}",
            response.status()
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "unauthorized");
    }

    // Denied: every tenant role → 403 (platform-scope route, no platform role).
    for role in ["owner", "admin", "manager", "agent", "viewer"] {
        let user_id = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, user_id, role).await;
        let body =
            serde_json::to_vec(&json!({ "name": format!("Updated by tenant {role}") })).unwrap();
        let request = Request::patch(format!("/api/v1/platform/tenants/{tenant_id}"))
            .header("X-Dev-User-Id", user_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for tenant role={role} on PATCH /platform/tenants/{{id}}, got {}",
            response.status()
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "unauthorized");
    }

    // Anonymous → 401 (auth runs before authorization).
    let body = serde_json::to_vec(&json!({ "name": "Anonymous Update" })).unwrap();
    let request = Request::patch(format!("/api/v1/platform/tenants/{tenant_id}"))
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let response = send(pool, Environment::Test, request).await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "expected 401 for anonymous on PATCH /platform/tenants/{{id}}"
    );
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "unauthenticated");
}

// T047: deny-by-default sweep extended to cover `POST /api/v1/platform/tenants`
// and `GET /api/v1/platform/tenants/{id}`. A no-platform-role user (no
// membership, no platform permission) must receive 403 on every operation in
// `PLATFORM_OPERATIONS_DENY_BY_DEFAULT` — the same fail-closed guarantee the
// existing sweep asserts for the read-only list and the synthetic test
// endpoints, but now also for the create and detail paths.
#[tokio::test]
async fn no_role_user_is_denied_on_every_platform_tenant_endpoint() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;
    let user_id = seed_user(&pool, None).await;
    let tenant_id = seed_tenant(&pool).await;

    for (uri, method) in PLATFORM_OPERATIONS_DENY_BY_DEFAULT {
        let actual_uri = if *uri == "__TENANT_DETAIL__" {
            format!("/api/v1/platform/tenants/{tenant_id}")
        } else {
            (*uri).to_string()
        };
        // POST /api/v1/platform/tenants and PATCH __TENANT_DETAIL__
        // require a body; others are empty.
        let request = if *method == Method::POST && *uri == "/api/v1/platform/tenants" {
            Request::post(&actual_uri)
                .header("X-Dev-User-Id", user_id.to_string())
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "name": "Deny By Default Sweep",
                        "slug": format!("deny-default-{}", Uuid::new_v4().simple()),
                    }))
                    .unwrap(),
                ))
                .unwrap()
        } else if *method == Method::PATCH && uri.contains("__TENANT_DETAIL__") {
            Request::patch(&actual_uri)
                .header("X-Dev-User-Id", user_id.to_string())
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({ "name": "Deny PATCH Sweep" })).unwrap(),
                ))
                .unwrap()
        } else {
            authenticated_request(
                &pool,
                &actual_uri,
                method.clone(),
                user_id,
                None,
                Environment::Test,
            )
            .await
        };
        let response = send(pool.clone(), Environment::Test, request).await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for {method} {actual_uri} with no role, got {}",
            response.status()
        );
        let body = body_json(response).await;
        assert_eq!(
            body["error"]["code"], "unauthorized",
            "expected error code unauthorized for {method} {actual_uri}, got {body:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// T072 — Customer routes respect the tenant role matrix
// ---------------------------------------------------------------------------

async fn seed_customer(_pool: &sqlx::PgPool, tenant_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name, email) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(tenant_id)
    .bind(name)
    .bind(format!("{}-{}@example.com", name, Uuid::new_v4().simple()))
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn assert_http_status(
    pool: &sqlx::PgPool,
    environment: Environment,
    request: Request<Body>,
    expected: StatusCode,
    label: &str,
) -> Response {
    let response = send(pool.clone(), environment, request).await;
    assert_eq!(
        response.status(),
        expected,
        "unexpected status for {label}: expected {expected}, got {}",
        response.status()
    );
    response
}

#[tokio::test]
async fn customer_routes_respect_the_role_matrix() {
    let Some(pool) = get_pool().await else { return };
    db::testing::migrate().await;

    let roles: &[(&str, bool, bool)] = &[
        ("owner", true, true),
        ("admin", true, true),
        ("manager", true, true),
        ("agent", true, true),
        ("viewer", true, false),
    ];

    for (role, can_view, can_manage) in roles {
        let tenant_id = seed_tenant(&pool).await;
        let user_id = seed_user(&pool, None).await;
        seed_membership(&pool, tenant_id, user_id, role).await;

        let customer_id = seed_customer(&pool, tenant_id, "RBAC Customer").await;

        // GET /tenant/customers — requires customers.view
        let response = assert_http_status(
            &pool,
            Environment::Test,
            authenticated_request(
                &pool,
                "/api/v1/tenant/customers",
                Method::GET,
                user_id,
                Some(tenant_id),
                Environment::Test,
            )
            .await,
            if *can_view {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            &format!("{role} GET /tenant/customers"),
        )
        .await;
        if *can_view {
            let body = body_json(response).await;
            assert!(
                body["data"].is_array(),
                "GET customers must return a data array"
            );
        }

        // POST /tenant/customers — requires customers.manage
        let create_body = json!({
            "display_name": format!("New by {role}"),
            "email": format!("new-{role}@example.com"),
        });
        let _response = assert_http_status(
            &pool,
            Environment::Test,
            authenticated_json_request(
                &pool,
                "/api/v1/tenant/customers",
                Method::POST,
                user_id,
                Some(tenant_id),
                Environment::Test,
                create_body,
            )
            .await,
            if *can_manage {
                StatusCode::CREATED
            } else {
                StatusCode::FORBIDDEN
            },
            &format!("{role} POST /tenant/customers"),
        )
        .await;

        // GET /tenant/customers/{id} — requires customers.view
        let response = assert_http_status(
            &pool,
            Environment::Test,
            authenticated_request(
                &pool,
                &format!("/api/v1/tenant/customers/{customer_id}"),
                Method::GET,
                user_id,
                Some(tenant_id),
                Environment::Test,
            )
            .await,
            if *can_view {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            &format!("{role} GET /tenant/customers/{{id}}"),
        )
        .await;
        if *can_view {
            let body = body_json(response).await;
            assert_eq!(
                body["data"]["display_name"].as_str().unwrap(),
                "RBAC Customer",
                "GET detail must return the correct customer"
            );
        }

        // PATCH /tenant/customers/{id} — requires customers.manage
        let patch_body = json!({ "display_name": format!("Patched by {role}") });
        let response = assert_http_status(
            &pool,
            Environment::Test,
            authenticated_json_request(
                &pool,
                &format!("/api/v1/tenant/customers/{customer_id}"),
                Method::PATCH,
                user_id,
                Some(tenant_id),
                Environment::Test,
                patch_body,
            )
            .await,
            if *can_manage {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            &format!("{role} PATCH /tenant/customers/{{id}}"),
        )
        .await;
        if *can_manage {
            let body = body_json(response).await;
            assert_eq!(
                body["data"]["display_name"].as_str().unwrap(),
                format!("Patched by {role}"),
                "PATCH must return updated customer"
            );
        }

        // GET /tenant/customers/{id}/conversations — requires customers.view
        let response = assert_http_status(
            &pool,
            Environment::Test,
            authenticated_request(
                &pool,
                &format!("/api/v1/tenant/customers/{customer_id}/conversations"),
                Method::GET,
                user_id,
                Some(tenant_id),
                Environment::Test,
            )
            .await,
            if *can_view {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            &format!("{role} GET /tenant/customers/{{id}}/conversations"),
        )
        .await;
        if *can_view {
            let body = body_json(response).await;
            assert!(
                body["data"].is_array(),
                "conversations must return a data array"
            );
        }
    }
}
