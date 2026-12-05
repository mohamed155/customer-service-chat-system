#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    response::Response,
};
use cache::Cache;
use config::{AppConfig, Environment, LogFormat};
use http_body_util::BodyExt;
use notifications::{
    emit::NotificationRequest,
    model::{NotificationKind, SubjectType},
    queries,
};
use serde_json::{json, Value};
use server::{router, state::AppState};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const MEMBER_PATH: &str = "/api/v1/notification-preferences";
const REENABLE_PATH: &str = "/api/v1/notification-preferences/email/reenable";
const DEFAULTS_PATH: &str = "/api/v1/tenant/notification-defaults";
static MIGRATIONS: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

fn require_db() {
    assert_eq!(
        std::env::var("REQUIRE_DB_TESTS").as_deref(),
        Ok("1"),
        "notification email API tests require real PostgreSQL and Redis"
    );
}

fn config() -> AppConfig {
    AppConfig {
        database_url: std::env::var("DATABASE_URL").expect("DATABASE_URL must be configured"),
        redis_url: std::env::var("REDIS_URL").expect("REDIS_URL must be configured"),
        port: 0,
        bind_address: "127.0.0.1".into(),
        environment: Environment::Test,
        cors_allowed_origins: vec!["http://localhost:4200".into()],
        log_format: LogFormat::Pretty,
        smtp_url: None,
        smtp_from: None,
        email: config::EmailConfig::default(),
        public_dashboard_url: "http://localhost:4200".into(),
        db_max_connections: 4,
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
        rate_limit_enabled: false,
        rate_limit_login_max: 10,
        rate_limit_login_window_secs: 60,
        password_reset_limits: Default::default(),
        login_lockout: Default::default(),
        rate_limit_max_override: 10_000,
        rate_limit_fail_mode: "auth_closed".into(),
        security_headers_enabled: true,
        csp_policy:
            "default-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'".into(),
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

async fn pool() -> PgPool {
    require_db();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let pool = db::lazy_pool(&url, 6, Duration::from_secs(10));
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .expect("test database must be reachable");
    MIGRATIONS
        .get_or_init(|| async { db::testing::migrate().await })
        .await;
    pool
}

fn state(pool: PgPool) -> AppState {
    let cfg = config();
    AppState {
        config: Arc::new(cfg.clone()),
        db: pool.clone(),
        cache: Arc::new(Cache::new(&cfg.redis_url).expect("test Redis config is valid")),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(45)),
        ai: ai::AiService::from_config(pool, &cfg).expect("test AI service config is valid"),
        budget_resolver: Arc::new(cache::limiter::BudgetResolver::new(10_000)),
    }
}

fn request(
    method: Method,
    path: &str,
    principal: Option<(Uuid, Uuid)>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some((user_id, tenant_id)) = principal {
        builder = builder
            .header("X-Dev-User-Id", user_id.to_string())
            .header("X-Tenant-ID", tenant_id.to_string());
    }
    let body = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&body).unwrap())
        }
        None => Body::empty(),
    };
    builder.body(body).unwrap()
}

async fn send(app: &AppState, request: Request<Body>) -> Response {
    router::app_with_test_routes(app.clone())
        .oneshot(request)
        .await
        .unwrap()
}

async fn json_body(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn seed_tenant(_pool: &PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind("Email preference test")
        .bind(format!("email-pref-{}", Uuid::new_v4().simple()))
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap()
}

async fn seed_conversation(tenant_id: Uuid) -> Uuid {
    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Preferences test') RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&seed)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
         VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer)
    .fetch_one(&seed)
    .await
    .unwrap()
}

async fn seed_member(_pool: &PgPool, tenant_id: Uuid, role: &str, email: &str) -> (Uuid, Uuid) {
    let user_id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, display_name) VALUES ($1, 'Preference Test') RETURNING id",
    )
    .bind(email)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let membership_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    (user_id, membership_id)
}

async fn seed_choice(
    table: &str,
    tenant: Uuid,
    membership: Uuid,
    kind: &str,
    enabled: bool,
    mode: &str,
) {
    let query = match table {
        "notification_email_preferences" => format!(
            "INSERT INTO {table} (tenant_id, membership_id, kind, enabled, mode) VALUES ($1, $2, $3, $4, $5)"
        ),
        "notification_email_defaults" => format!(
            "INSERT INTO {table} (tenant_id, kind, enabled, mode, updated_by_membership_id) VALUES ($1, $3, $4, $5, $2)"
        ),
        _ => panic!("unsupported fixture table"),
    };
    sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(tenant)
        .bind(membership)
        .bind(kind)
        .bind(enabled)
        .bind(mode)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
}

async fn cleanup(tenant_ids: &[Uuid]) {
    let pool = db::testing::seed_pool();
    for tenant_id in tenant_ids {
        for table in [
            "notification_email_preferences",
            "notification_email_defaults",
            "notification_email_suppressions",
            "notification_email_deliveries",
            "notification_email_digests",
            "notifications",
            "conversations",
            "customers",
        ] {
            let query = format!("DELETE FROM {table} WHERE tenant_id = $1");
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(tenant_id)
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM tenant_memberships WHERE tenant_id = $1")
            .bind(tenant_id)
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn member_preferences_resolve_sources_update_only_listed_kinds_and_report_suppression() {
    let pool = pool().await;
    let tenant_id = seed_tenant(&pool).await;
    let (user_id, membership_id) = seed_member(
        &pool,
        tenant_id,
        "admin",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    seed_choice(
        "notification_email_preferences",
        tenant_id,
        membership_id,
        "ai.response_failed",
        true,
        "digest",
    )
    .await;
    let app = state(pool.clone());

    let first = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((user_id, tenant_id)), None),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = json_body(first).await;
    assert_eq!(first["data"]["preferences"][0]["source"], "platform");
    assert_eq!(first["data"]["preferences"][2]["source"], "member");

    let defaults =
        json!({ "defaults": [{ "kind": "escalation.new", "enabled": false, "mode": "digest" }] });
    let response = send(
        &app,
        request(
            Method::PUT,
            DEFAULTS_PATH,
            Some((user_id, tenant_id)),
            Some(defaults),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let defaults_body = json_body(response).await;
    assert_eq!(defaults_body["data"]["defaults"][0]["source"], "tenant");
    let unchanged_member_choice: bool = sqlx::query_scalar(
        "SELECT enabled FROM notification_email_preferences WHERE tenant_id = $1 AND membership_id = $2 AND kind = 'ai.response_failed'",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(
        unchanged_member_choice,
        "tenant default changes must not alter member choices"
    );

    let member_put = json!({ "preferences": [{ "kind": "escalation.new", "enabled": true, "mode": "immediate" }] });
    let response = send(
        &app,
        request(
            Method::PUT,
            MEMBER_PATH,
            Some((user_id, tenant_id)),
            Some(member_put),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["data"]["preferences"][0]["source"], "member");
    assert_eq!(body["data"]["preferences"][0]["enabled"], true);
    assert_eq!(
        body["data"]["preferences"][2]["enabled"], true,
        "unlisted member preference remains unchanged"
    );

    let member_default_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_preferences WHERE tenant_id = $1 AND membership_id = $2 AND kind = 'escalation.new'",
    ).bind(tenant_id).bind(membership_id).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(member_default_rows, 1);
    let audit: Option<(Uuid, Value)> = sqlx::query_as(
        "SELECT actor_user_id, details FROM audit_logs WHERE tenant_id = $1 AND action = 'notification_defaults.updated' AND resource_type = 'notification_defaults' ORDER BY created_at DESC LIMIT 1",
    ).bind(tenant_id).fetch_optional(&db::testing::seed_pool()).await.unwrap();
    let (actor, details) = audit.expect("tenant default change is audited");
    assert_eq!(actor, user_id);
    assert_eq!(details, json!({"kinds": ["escalation.new"]}));

    let suppressed_address: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO notification_email_suppressions (tenant_id, membership_id, address, reason) \
         SELECT $1, $2, email, 'permanent_failure' FROM users WHERE id = $3",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .bind(user_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let response = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((user_id, tenant_id)), None),
    )
    .await;
    assert_eq!(
        json_body(response).await["data"]["emailStatus"]["suppressed"],
        true
    );
    sqlx::query("UPDATE users SET email = $1 WHERE id = $2")
        .bind(format!("changed-{}@example.test", Uuid::new_v4()))
        .bind(user_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let response = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((user_id, tenant_id)), None),
    )
    .await;
    assert_eq!(
        json_body(response).await["data"]["emailStatus"]["suppressed"],
        false
    );
    sqlx::query("UPDATE users SET email = $1 WHERE id = $2")
        .bind(suppressed_address)
        .bind(user_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE notification_email_suppressions SET lifted_at = now() \
         WHERE tenant_id = $1 AND membership_id = $2 AND lifted_at IS NULL",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let response = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((user_id, tenant_id)), None),
    )
    .await;
    assert_eq!(
        json_body(response).await["data"]["emailStatus"]["suppressed"],
        false,
        "a lifted suppression must not be reported as active"
    );
    cleanup(&[tenant_id]).await;
}

#[tokio::test]
async fn member_and_tenant_preferences_are_scoped_and_defaults_require_settings_manage() {
    let pool = pool().await;
    let tenant_a = seed_tenant(&pool).await;
    let tenant_b = seed_tenant(&pool).await;
    let (alice, alice_membership) = seed_member(
        &pool,
        tenant_a,
        "agent",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let (_bob, bob_membership) = seed_member(
        &pool,
        tenant_a,
        "admin",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let (tenant_b_user, tenant_b_member) = seed_member(
        &pool,
        tenant_b,
        "admin",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    seed_choice(
        "notification_email_preferences",
        tenant_a,
        bob_membership,
        "escalation.new",
        false,
        "digest",
    )
    .await;
    seed_choice(
        "notification_email_defaults",
        tenant_b,
        tenant_b_member,
        "escalation.new",
        false,
        "digest",
    )
    .await;
    seed_choice(
        "notification_email_preferences",
        tenant_b,
        tenant_b_member,
        "conversation.assigned",
        false,
        "digest",
    )
    .await;
    let app = state(pool.clone());

    let response = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((alice, tenant_a)), None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(
        body["data"]["preferences"][0]["source"], "platform",
        "member B's explicit choice must not leak to member A"
    );
    assert_eq!(
        body["data"]["preferences"][1]["source"], "platform",
        "tenant B's member preference must not leak to tenant A"
    );

    let response = send(
        &app,
        request(Method::GET, DEFAULTS_PATH, Some((alice, tenant_a)), None),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "active members can read tenant defaults"
    );
    assert_eq!(
        json_body(response).await["data"]["defaults"][0]["source"],
        "platform",
        "tenant B's defaults must not leak into tenant A"
    );

    let body = json!({ "preferences": [{ "kind": "escalation.new", "enabled": true, "mode": "immediate" }] });
    let response = send(
        &app,
        request(
            Method::PUT,
            MEMBER_PATH,
            Some((alice, tenant_a)),
            Some(body),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let alice_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_preferences WHERE tenant_id = $1 AND membership_id = $2 AND kind = 'escalation.new'",
    ).bind(tenant_a).bind(alice_membership).fetch_one(&db::testing::seed_pool()).await.unwrap();
    let bob_enabled: bool = sqlx::query_scalar(
        "SELECT enabled FROM notification_email_preferences WHERE tenant_id = $1 AND membership_id = $2 AND kind = 'escalation.new'",
    ).bind(tenant_a).bind(bob_membership).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(alice_count, 1);
    assert!(
        !bob_enabled,
        "a member update must not change another member's stored choice"
    );

    let denied_body =
        json!({ "defaults": [{ "kind": "escalation.new", "enabled": true, "mode": "immediate" }] });
    let response = send(
        &app,
        request(
            Method::PUT,
            DEFAULTS_PATH,
            Some((alice, tenant_a)),
            Some(denied_body),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let default_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_defaults WHERE tenant_id = $1")
            .bind(tenant_a)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert_eq!(
        default_rows, 0,
        "denied tenant default update must change nothing"
    );

    let response = send(
        &app,
        request(
            Method::GET,
            MEMBER_PATH,
            Some((tenant_b_user, tenant_b)),
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let tenant_b_body = json_body(response).await;
    assert_eq!(tenant_b_body["data"]["preferences"][0]["source"], "tenant");
    assert_eq!(tenant_b_body["data"]["preferences"][1]["source"], "member");
    let unauthorized = send(&app, request(Method::GET, MEMBER_PATH, None, None)).await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    cleanup(&[tenant_a, tenant_b]).await;
}

#[tokio::test]
async fn malformed_preference_updates_return_422_without_mutating_rows() {
    let pool = pool().await;
    let tenant = seed_tenant(&pool).await;
    let (user, membership) = seed_member(
        &pool,
        tenant,
        "admin",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let app = state(pool.clone());
    let invalid = [
        json!({ "preferences": [{ "kind": "unknown.kind", "enabled": true, "mode": "immediate" }] }),
        json!({ "preferences": [{ "kind": "escalation.new", "enabled": true, "mode": "weekly" }] }),
        json!({ "preferences": [
            { "kind": "escalation.new", "enabled": true, "mode": "immediate" },
            { "kind": "escalation.new", "enabled": false, "mode": "digest" }
        ] }),
        json!({ "preferences": [
            { "kind": "escalation.new", "enabled": true, "mode": "immediate" },
            { "kind": "conversation.assigned", "enabled": true, "mode": "immediate" },
            { "kind": "ai.response_failed", "enabled": true, "mode": "immediate" },
            { "kind": "tool.approval_required", "enabled": true, "mode": "immediate" },
            { "kind": "escalation.new", "enabled": false, "mode": "digest" }
        ] }),
    ];
    for body in invalid {
        let response = send(
            &app,
            request(Method::PUT, MEMBER_PATH, Some((user, tenant)), Some(body)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error = json_body(response).await;
        assert_eq!(error["error"]["code"], "validation_failed");
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_preferences WHERE tenant_id = $1 AND membership_id = $2",
    ).bind(tenant).bind(membership).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(count, 0);
    let empty = json!({ "preferences": [] });
    let response = send(
        &app,
        request(Method::PUT, MEMBER_PATH, Some((user, tenant)), Some(empty)),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "empty updates are valid no-ops"
    );
    cleanup(&[tenant]).await;
}

#[derive(Clone)]
struct ReenableSender {
    messages: Arc<tokio::sync::Mutex<Vec<email::EmailMessage>>>,
}

#[async_trait::async_trait]
impl email::EmailSender for ReenableSender {
    fn is_configured(&self) -> bool {
        true
    }

    async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.messages.lock().await.push(message);
        email::EmailDeliveryStatus::Sent
    }
}

#[tokio::test]
async fn reenable_lifts_only_the_callers_suppressions_audits_once_and_allows_delivery() {
    let pool = pool().await;
    let tenant_id = seed_tenant(&pool).await;
    let (caller, caller_membership) = seed_member(
        &pool,
        tenant_id,
        "agent",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let (_, other_membership) = seed_member(
        &pool,
        tenant_id,
        "agent",
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let seed = db::testing::seed_pool();
    sqlx::query(
        "INSERT INTO notification_email_suppressions (tenant_id,membership_id,address,reason) \
         SELECT $1, $2, email, 'permanent_failure' FROM users WHERE id=$3",
    )
    .bind(tenant_id)
    .bind(caller_membership)
    .bind(caller)
    .execute(&seed)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO notification_email_suppressions (tenant_id,membership_id,address,reason) \
         SELECT $1, $2, email, 'permanent_failure' FROM users WHERE id=(SELECT user_id FROM tenant_memberships WHERE id=$3)",
    )
    .bind(tenant_id)
    .bind(other_membership)
    .bind(other_membership)
    .execute(&seed)
    .await
    .unwrap();

    let app = state(pool.clone());
    let before = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((caller, tenant_id)), None),
    )
    .await;
    assert_eq!(
        json_body(before).await["data"]["emailStatus"]["suppressed"],
        true
    );
    let unauthorized = send(&app, request(Method::POST, REENABLE_PATH, None, None)).await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let response = send(
        &app,
        request(Method::POST, REENABLE_PATH, Some((caller, tenant_id)), None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = send(
        &app,
        request(Method::GET, MEMBER_PATH, Some((caller, tenant_id)), None),
    )
    .await;
    assert_eq!(
        json_body(response).await["data"]["emailStatus"]["suppressed"],
        false
    );
    let response = send(
        &app,
        request(Method::POST, REENABLE_PATH, Some((caller, tenant_id)), None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let caller_row: (Option<chrono::DateTime<chrono::Utc>>, Option<Uuid>) = sqlx::query_as(
        "SELECT lifted_at, lifted_by_membership_id FROM notification_email_suppressions \
         WHERE tenant_id=$1 AND membership_id=$2",
    )
    .bind(tenant_id)
    .bind(caller_membership)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert!(caller_row.0.is_some());
    assert_eq!(caller_row.1, Some(caller_membership));
    let other_lifted: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT lifted_at FROM notification_email_suppressions WHERE tenant_id=$1 AND membership_id=$2",
    )
    .bind(tenant_id)
    .bind(other_membership)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(other_lifted, None);
    let (audit_count, audit_details, audit_actor): (i64, Value, Option<Uuid>) = sqlx::query_as(
        "SELECT count(*) OVER(), details, actor_user_id FROM audit_logs \
         WHERE tenant_id=$1 AND action='notification_email.reenabled' \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(audit_count, 1);
    assert_eq!(audit_details, json!({"count": 1}));
    assert_eq!(audit_actor, Some(caller));

    let conversation_id = seed_conversation(tenant_id).await;
    let notification = queries::fan_out(
        &pool,
        &NotificationRequest {
            tenant_id,
            kind: NotificationKind::EscalationNew,
            subject_type: SubjectType::Conversation,
            subject_id: conversation_id,
            actor_membership_id: None,
            target_membership_id: None,
            dedupe_key: format!("reenabled-{}", Uuid::new_v4()),
            title: "After re-enable".to_owned(),
            body: Some("Delivery should resume".to_owned()),
        },
        &[caller_membership],
    )
    .await
    .unwrap()[0]
        .0;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let delivery_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant_id)
    .bind(notification)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    drop(uow);
    let claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == delivery_id)
        .unwrap();
    let sender = ReenableSender {
        messages: Arc::default(),
    };
    let cfg = notifications::email_channel::infrastructure::worker::DeliveryConfig {
        hourly_cap: 20,
        dashboard_base: "https://dashboard.example.test".to_owned(),
        unsubscribe_keys:
            notifications::email_channel::infrastructure::unsubscribe_token::TokenKeys::new(&[(
                "test".into(),
                "test-only-secret".into(),
            )])
            .unwrap(),
        unsubscribe_ttl_days: 30,
    };
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &sender,
            &cfg,
            chrono::Utc::now(),
            &claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(sender.messages.lock().await.len(), 1);
    cleanup(&[tenant_id]).await;
}
