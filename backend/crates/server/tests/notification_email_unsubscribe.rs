#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use cache::Cache;
use chrono::{Duration as ChronoDuration, Utc};
use config::{AppConfig, Environment, LogFormat};
use notifications::email_channel::{
    domain::{kind::EmailKind, unsubscribe::UnsubscribeClaims},
    infrastructure::unsubscribe_token::{self, TokenKeys},
};
use notifications::{
    emit::NotificationRequest,
    model::{NotificationKind, SubjectType},
    queries,
};
use serde_json::json;
use server::{router, state::AppState};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const PATH: &str = "/api/v1/notification-emails/unsubscribe";
const SECRET: &str = "test-only-notification-unsubscribe-secret";
static MIGRATIONS: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
static SOURCE_IP: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn require_db() {
    assert_eq!(std::env::var("REQUIRE_DB_TESTS").as_deref(), Ok("1"));
}

fn config() -> AppConfig {
    AppConfig {
        database_url: std::env::var("DATABASE_URL").expect("DATABASE_URL"),
        redis_url: std::env::var("REDIS_URL").expect("REDIS_URL"),
        port: 0,
        bind_address: "127.0.0.1".into(),
        environment: Environment::Test,
        cors_allowed_origins: vec!["http://localhost:4200".into()],
        log_format: LogFormat::Pretty,
        smtp_url: None,
        smtp_from: None,
        email: config::EmailConfig {
            unsubscribe_keys: vec![("test".into(), SECRET.into())],
            ..Default::default()
        },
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
    let pool = db::lazy_pool(
        &std::env::var("DATABASE_URL").expect("DATABASE_URL"),
        6,
        Duration::from_secs(10),
    );
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .expect("database reachable");
    MIGRATIONS
        .get_or_init(|| async { db::testing::migrate().await })
        .await;
    pool
}

fn state(pool: PgPool, rate_limit_enabled: bool) -> AppState {
    let mut cfg = config();
    cfg.rate_limit_enabled = rate_limit_enabled;
    cfg.trusted_proxy = rate_limit_enabled;
    AppState {
        config: Arc::new(cfg.clone()),
        db: pool.clone(),
        cache: Arc::new(Cache::new(&cfg.redis_url).expect("test Redis config")),
        health_checks: vec![],
        escalations: escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(45)),
        ai: ai::AiService::from_config(pool, &cfg).expect("test AI service"),
        budget_resolver: Arc::new(cache::limiter::BudgetResolver::new(10_000)),
    }
}

async fn seed_tenant() -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tenants(name, slug) VALUES ('Unsubscribe test', $1) RETURNING id",
    )
    .bind(format!("unsubscribe-{}", Uuid::new_v4().simple()))
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_conversation(tenant_id: Uuid) -> Uuid {
    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Unsubscribe test') RETURNING id",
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

async fn seed_member(tenant: Uuid, active: bool) -> (Uuid, Uuid) {
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users(email, display_name) VALUES ($1, 'Unsubscribe test') RETURNING id",
    )
    .bind(format!("{}@example.test", Uuid::new_v4()))
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let membership: Uuid = sqlx::query_scalar("INSERT INTO tenant_memberships(tenant_id, user_id, role) VALUES ($1, $2, 'agent') RETURNING id")
        .bind(tenant).bind(user).fetch_one(&db::testing::seed_pool()).await.unwrap();
    if !active {
        sqlx::query(
            "UPDATE tenant_memberships SET deleted_at = now() WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(membership)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }
    (user, membership)
}

async fn cleanup(tenant: Uuid) {
    for table in [
        "notification_email_preferences",
        "notification_email_deliveries",
        "notification_email_digests",
        "notifications",
        "conversations",
        "customers",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE tenant_id = $1"
        )))
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM tenant_memberships WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    // Audit rows are append-only and retain their tenant FK; leave this random test tenant in place.
}

fn token(tenant: Uuid, member: Uuid, kind: EmailKind, expired: bool) -> String {
    let keys = TokenKeys::new(&[("test".to_owned(), SECRET.to_owned())]).unwrap();
    let expires_at = if expired {
        Utc::now() - ChronoDuration::seconds(1)
    } else {
        Utc::now() + ChronoDuration::days(1)
    };
    unsubscribe_token::sign(
        &keys,
        &UnsubscribeClaims {
            tenant_id: tenant,
            membership_id: member,
            kind,
            expires_at,
        },
    )
}

async fn post(app: &AppState, uri: &str, body: Option<(&str, Vec<u8>)>) -> StatusCode {
    post_from(app, uri, body, None).await
}

async fn post_from(
    app: &AppState,
    uri: &str,
    body: Option<(&str, Vec<u8>)>,
    source_ip: Option<&str>,
) -> StatusCode {
    let mut builder = Request::builder().method(Method::POST).uri(uri);
    if let Some(source_ip) = source_ip {
        builder = builder.header("x-forwarded-for", source_ip);
    }
    let body = if let Some((content_type, bytes)) = body {
        builder = builder.header("content-type", content_type);
        Body::from(bytes)
    } else {
        Body::empty()
    };
    router::app_with_test_routes(app.clone())
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
        .status()
}

fn source_ip() -> &'static str {
    SOURCE_IP.get_or_init(|| {
        let bytes = Uuid::new_v4().into_bytes();
        format!("198.18.{}.{}", bytes[0], bytes[1])
    })
}

async fn enabled(
    _pool: &PgPool,
    tenant: Uuid,
    membership: Uuid,
    kind: &str,
) -> Option<(bool, String)> {
    sqlx::query_as("SELECT enabled, mode FROM notification_email_preferences WHERE tenant_id=$1 AND membership_id=$2 AND kind=$3")
        .bind(tenant).bind(membership).bind(kind).fetch_optional(&db::testing::seed_pool()).await.unwrap()
}

async fn audit_count(tenant: Uuid, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE tenant_id=$1 AND action='notification_email.unsubscribed' AND details->>'kind'=$2")
        .bind(tenant).bind(kind).fetch_one(&db::testing::seed_pool()).await.unwrap()
}

#[tokio::test]
async fn signed_query_and_json_unsubscribe_are_idempotent_and_keep_mode() {
    let pool = pool().await;
    let tenant = seed_tenant().await;
    let (_, member) = seed_member(tenant, true).await;
    sqlx::query("INSERT INTO notification_email_preferences(tenant_id,membership_id,kind,enabled,mode) VALUES ($1,$2,'escalation.new',true,'digest'),($1,$2,'conversation.assigned',true,'immediate')")
        .bind(tenant).bind(member).execute(&db::testing::seed_pool()).await.unwrap();
    let app = state(pool.clone(), false);
    let signed = token(tenant, member, EmailKind::EscalationNew, false);
    assert_eq!(
        post(
            &app,
            &format!("{PATH}?token={signed}"),
            Some((
                "application/x-www-form-urlencoded",
                b"List-Unsubscribe=One-Click".to_vec()
            ))
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant, member, "escalation.new").await,
        Some((false, "digest".into()))
    );
    assert_eq!(
        enabled(&pool, tenant, member, "conversation.assigned").await,
        Some((true, "immediate".into()))
    );
    assert_eq!(audit_count(tenant, "escalation.new").await, 1);
    assert_eq!(
        post(
            &app,
            PATH,
            Some((
                "application/json",
                serde_json::to_vec(&json!({"token": signed})).unwrap()
            ))
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(audit_count(tenant, "escalation.new").await, 1);
    let absent = token(tenant, member, EmailKind::ToolApprovalRequired, false);
    assert_eq!(
        post(&app, &format!("{PATH}?token={absent}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant, member, "tool.approval_required").await,
        Some((false, "immediate".into()))
    );
    let absent_default_off = token(tenant, member, EmailKind::AiResponseFailed, false);
    assert_eq!(
        post(&app, &format!("{PATH}?token={absent_default_off}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant, member, "ai.response_failed").await,
        Some((false, "immediate".into()))
    );
    assert_eq!(audit_count(tenant, "ai.response_failed").await, 1);
    sqlx::query("UPDATE notification_email_preferences SET enabled=true WHERE tenant_id=$1 AND membership_id=$2 AND kind='ai.response_failed'")
        .bind(tenant).bind(member).execute(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(
        post(&app, &format!("{PATH}?token={absent_default_off}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(audit_count(tenant, "ai.response_failed").await, 2);
    cleanup(tenant).await;
}

#[tokio::test]
async fn invalid_tokens_removed_members_get_and_bare_post_do_not_leak_or_change_state() {
    let pool = pool().await;
    let tenant = seed_tenant().await;
    let (_, member) = seed_member(tenant, true).await;
    let (_, removed) = seed_member(tenant, false).await;
    sqlx::query("INSERT INTO notification_email_preferences(tenant_id,membership_id,kind,enabled,mode) VALUES ($1,$2,'escalation.new',true,'digest')")
        .bind(tenant).bind(member).execute(&db::testing::seed_pool()).await.unwrap();
    let app = state(pool.clone(), false);
    let valid = token(tenant, member, EmailKind::EscalationNew, false);
    let mut bad = Vec::new();
    for index in 0..4 {
        let mut segments: Vec<String> = valid.split('.').map(str::to_owned).collect();
        if let Some(first) = segments[index].chars().next() {
            let replacement = if first == 'x' { 'y' } else { 'x' };
            segments[index].replace_range(..first.len_utf8(), &replacement.to_string());
        }
        bad.push(segments.join("."));
    }
    bad.push(token(tenant, member, EmailKind::EscalationNew, true));
    bad.push(format!("v1.{}.unknown.{}", "abc", "abc"));
    let other = TokenKeys::new(&[("foreign".into(), "not-configured".into())]).unwrap();
    bad.push(unsubscribe_token::sign(
        &other,
        &UnsubscribeClaims {
            tenant_id: tenant,
            membership_id: member,
            kind: EmailKind::EscalationNew,
            expires_at: Utc::now() + ChronoDuration::days(1),
        },
    ));
    for value in bad {
        assert_eq!(
            post(&app, &format!("{PATH}?token={value}"), None).await,
            StatusCode::NO_CONTENT
        );
    }
    for body in [vec![], b"garbage".to_vec(), vec![b' '; 5000]] {
        assert_eq!(
            post(&app, PATH, Some(("application/json", body))).await,
            StatusCode::NO_CONTENT
        );
    }
    let removed_token = token(tenant, removed, EmailKind::EscalationNew, false);
    assert_eq!(
        post(&app, &format!("{PATH}?token={removed_token}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant, member, "escalation.new").await,
        Some((true, "digest".into()))
    );
    assert_eq!(audit_count(tenant, "escalation.new").await, 0);
    assert_eq!(
        post(&app, &format!("{PATH}?token={valid}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant, member, "escalation.new").await,
        Some((false, "digest".into()))
    );
    assert_eq!(audit_count(tenant, "escalation.new").await, 1);
    assert_eq!(
        router::app_with_test_routes(app.clone())
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(PATH)
                    .body(Body::empty())
                    .unwrap()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        enabled(&pool, tenant, member, "escalation.new").await,
        Some((false, "digest".into()))
    );
    assert_eq!(audit_count(tenant, "escalation.new").await, 1);
    cleanup(tenant).await;
}

#[tokio::test]
async fn public_endpoint_limits_source_to_thirty_per_minute() {
    let pool = pool().await;
    let app = state(pool, true);
    for index in 0..31 {
        let status = post_from(&app, PATH, None, Some(source_ip())).await;
        assert_eq!(
            status,
            if index < 30 {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::TOO_MANY_REQUESTS
            }
        );
    }
}

#[derive(Default)]
struct RecordingSender(tokio::sync::Mutex<Vec<email::EmailMessage>>);

#[async_trait]
impl email::EmailSender for RecordingSender {
    fn is_configured(&self) -> bool {
        true
    }

    async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.0.lock().await.push(message);
        email::EmailDeliveryStatus::Sent
    }
}

#[tokio::test]
async fn unsubscribe_is_honored_by_worker_and_rendered_email_link_round_trips() {
    let pool = pool().await;
    let tenant = seed_tenant().await;
    let (_, unsubscribed_member) = seed_member(tenant, true).await;
    let (_, delivered_member) = seed_member(tenant, true).await;
    let app = state(pool.clone(), false);
    let link = token(tenant, unsubscribed_member, EmailKind::EscalationNew, false);
    assert_eq!(
        post(&app, &format!("{PATH}?token={link}"), None).await,
        StatusCode::NO_CONTENT
    );

    let conversation_id = seed_conversation(tenant).await;
    let add_notification = |membership_id, key: String| NotificationRequest {
        tenant_id: tenant,
        kind: NotificationKind::EscalationNew,
        subject_type: SubjectType::Conversation,
        subject_id: conversation_id,
        actor_membership_id: None,
        target_membership_id: Some(membership_id),
        dedupe_key: key,
        title: "Unsubscribe worker test".into(),
        body: Some("worker body".into()),
    };
    let skipped = queries::fan_out(
        &pool,
        &add_notification(unsubscribed_member, format!("off-{}", Uuid::new_v4())),
        &[unsubscribed_member],
    )
    .await
    .unwrap();
    let sent = queries::fan_out(
        &pool,
        &add_notification(delivered_member, format!("on-{}", Uuid::new_v4())),
        &[delivered_member],
    )
    .await
    .unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(sent.len(), 1);

    let keys = TokenKeys::new(&[("test".to_owned(), SECRET.to_owned())]).unwrap();
    let delivery_config = notifications::email_channel::infrastructure::worker::DeliveryConfig {
        hourly_cap: 20,
        dashboard_base: "https://dashboard.example.test".into(),
        unsubscribe_keys: keys,
        unsubscribe_ttl_days: 180,
    };
    let sender = RecordingSender::default();
    notifications::email_channel::infrastructure::runner::run_once(
        &pool,
        &sender,
        &delivery_config,
        8,
        Utc::now(),
    )
    .await;
    let seed = db::testing::seed_pool();
    let skip_reason: String = sqlx::query_scalar("SELECT skip_reason FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2")
        .bind(tenant).bind(skipped[0].0).fetch_one(&seed).await.unwrap();
    assert_eq!(skip_reason, "preference_off");
    let messages = sender.0.lock().await;
    let verifier = TokenKeys::new(&[("test".to_owned(), SECRET.to_owned())]).unwrap();
    let rendered_token = messages
        .iter()
        .filter_map(|message| {
            let one_click = message
                .extra_headers
                .iter()
                .find(|(name, _)| name == "List-Unsubscribe")
                .map(|(_, value)| value)?;
            let candidate = one_click.split("token=").nth(1)?.trim_end_matches('>');
            unsubscribe_token::verify(&verifier, candidate, Utc::now())
                .ok()
                .filter(|claims| {
                    claims.tenant_id == tenant && claims.membership_id == delivered_member
                })
                .map(|_| candidate.to_owned())
        })
        .next()
        .expect("worker-rendered email has a valid token for the intended member");
    assert_eq!(
        post(&app, &format!("{PATH}?token={rendered_token}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant, delivered_member, "escalation.new").await,
        Some((false, "immediate".into()))
    );
}

#[tokio::test]
async fn token_tenant_scopes_the_change_and_preserves_another_tenants_preference() {
    let pool = pool().await;
    let tenant_a = seed_tenant().await;
    let tenant_b = seed_tenant().await;
    let (_, member_a) = seed_member(tenant_a, true).await;
    let (_, member_b) = seed_member(tenant_b, true).await;
    sqlx::query("INSERT INTO notification_email_preferences(tenant_id,membership_id,kind,enabled,mode) VALUES ($1,$2,'escalation.new',true,'digest'),($3,$4,'escalation.new',true,'immediate')")
        .bind(tenant_a).bind(member_a).bind(tenant_b).bind(member_b).execute(&db::testing::seed_pool()).await.unwrap();
    let app = state(pool.clone(), false);
    let signed = token(tenant_a, member_a, EmailKind::EscalationNew, false);
    assert_eq!(
        post(&app, &format!("{PATH}?token={signed}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        enabled(&pool, tenant_a, member_a, "escalation.new").await,
        Some((false, "digest".into()))
    );
    assert_eq!(
        enabled(&pool, tenant_b, member_b, "escalation.new").await,
        Some((true, "immediate".into()))
    );
}
