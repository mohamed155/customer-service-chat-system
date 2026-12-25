#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use notifications::{
    email_channel::{
        domain::{decision::SkipReason, kind::EmailKind},
        infrastructure::{
            runner::{run_once, RunSummary},
            unsubscribe_token::TokenKeys,
            worker::DeliveryConfig,
        },
    },
    emit::NotificationRequest,
    model::{NotificationKind, SubjectType},
    queries,
};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static MIGRATIONS: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

async fn pool() -> PgPool {
    assert_eq!(std::env::var("REQUIRE_DB_TESTS").as_deref(), Ok("1"));
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(10));
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .expect("real PostgreSQL is reachable");
    MIGRATIONS
        .get_or_init(|| async { db::testing::migrate().await })
        .await;
    pool
}

async fn lock(pool: &PgPool) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(141410032)")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

async fn seed(_pool: &PgPool, n: usize) -> (Uuid, Vec<(Uuid, Uuid)>) {
    let seed = db::testing::seed_pool();
    let tenant: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(name,slug) VALUES('Runner test',$1) RETURNING id")
            .bind(format!("email-runner-{}", Uuid::new_v4().simple()))
            .fetch_one(&seed)
            .await
            .unwrap();
    let mut members = Vec::new();
    for _ in 0..n {
        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO users(email,display_name) VALUES($1,'Runner') RETURNING id",
        )
        .bind(format!("runner-{}@example.test", Uuid::new_v4()))
        .fetch_one(&seed)
        .await
        .unwrap();
        let membership: Uuid = sqlx::query_scalar("INSERT INTO tenant_memberships(tenant_id,user_id,role) VALUES($1,$2,'agent') RETURNING id")
            .bind(tenant).bind(user).fetch_one(&seed).await.unwrap();
        members.push((user, membership));
    }
    (tenant, members)
}

fn request(
    tenant: Uuid,
    key: String,
    kind: NotificationKind,
    conversation_id: Uuid,
) -> NotificationRequest {
    NotificationRequest {
        tenant_id: tenant,
        kind,
        subject_type: SubjectType::Conversation,
        subject_id: conversation_id,
        actor_membership_id: None,
        target_membership_id: None,
        dedupe_key: key,
        title: "Runner notification".into(),
        body: Some("Runner test body".into()),
    }
}

async fn add(pool: &PgPool, tenant: Uuid, member: Uuid, key: &str, kind: NotificationKind) -> Uuid {
    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Runner customer') RETURNING id",
    )
    .bind(tenant)
    .fetch_one(&seed)
    .await
    .unwrap();
    let conversation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
         VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
    )
    .bind(tenant)
    .bind(customer)
    .fetch_one(&seed)
    .await
    .unwrap();
    queries::fan_out(
        pool,
        &request(tenant, key.into(), kind, conversation_id),
        &[member],
    )
    .await
    .unwrap()[0]
        .0
}

#[derive(Clone)]
struct Sender {
    messages: std::sync::Arc<tokio::sync::Mutex<Vec<email::EmailMessage>>>,
    statuses: std::sync::Arc<std::sync::Mutex<Vec<email::EmailDeliveryStatus>>>,
}

impl Sender {
    fn new(statuses: Vec<email::EmailDeliveryStatus>) -> Self {
        Self {
            messages: Default::default(),
            statuses: std::sync::Arc::new(std::sync::Mutex::new(statuses)),
        }
    }
    async fn messages(&self) -> Vec<email::EmailMessage> {
        self.messages.lock().await.clone()
    }
}

#[async_trait::async_trait]
impl email::EmailSender for Sender {
    fn is_configured(&self) -> bool {
        true
    }
    async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.messages.lock().await.push(message);
        let mut statuses = self.statuses.lock().unwrap();
        if statuses.is_empty() {
            email::EmailDeliveryStatus::Sent
        } else {
            statuses.remove(0)
        }
    }
}

fn config(hourly_cap: u32) -> DeliveryConfig {
    DeliveryConfig {
        hourly_cap,
        dashboard_base: "https://dashboard.example.test".into(),
        unsubscribe_keys: TokenKeys::new(&[(
            "test-key".into(),
            "test-only-runner-unsubscribe-secret".into(),
        )])
        .unwrap(),
        unsubscribe_ttl_days: 180,
    }
}

async fn cleanup(tenant: Uuid, members: &[(Uuid, Uuid)]) {
    let seed = db::testing::seed_pool();
    sqlx::query("DELETE FROM notification_email_suppressions WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_preferences WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_defaults WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_deliveries WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_digests WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notifications WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM conversations WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM customers WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tenant_memberships WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    for (user, _) in members {
        sqlx::query("DELETE FROM users WHERE id=$1")
            .bind(user)
            .execute(&seed)
            .await
            .unwrap();
    }
}

async fn clear_email_queue() {
    let seed = db::testing::seed_pool();
    sqlx::query("DELETE FROM notification_email_deliveries")
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_digests")
        .execute(&seed)
        .await
        .unwrap();
}

async fn run(
    pool: &PgPool,
    sender: &Sender,
    cfg: &DeliveryConfig,
    now: DateTime<Utc>,
    hour: u8,
) -> RunSummary {
    run_once(pool, sender, cfg, hour, now).await
}

#[tokio::test]
async fn run_once_delivers_fanout_once_and_is_idempotent_on_the_next_tick() {
    let _guard = TEST_LOCK.lock().await;
    let pool = pool().await;
    let _db_lock = lock(&pool).await;
    clear_email_queue().await;
    let (tenant, members) = seed(&pool, 1).await;
    add(
        &pool,
        tenant,
        members[0].1,
        &format!("runner-once-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
    )
    .await;
    let sender = Sender::new(vec![]);
    let cfg = config(20);
    let now = Utc::now();
    assert_eq!(run(&pool, &sender, &cfg, now, 8).await.processed, 1);
    assert_eq!(sender.messages().await.len(), 1);
    assert_eq!(run(&pool, &sender, &cfg, now, 8).await.processed, 0);
    assert_eq!(sender.messages().await.len(), 1);
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn cap_overflow_is_created_and_sent_as_one_digest_without_a_second_daily_digest() {
    let _guard = TEST_LOCK.lock().await;
    let pool = pool().await;
    let _db_lock = lock(&pool).await;
    clear_email_queue().await;
    let (tenant, members) = seed(&pool, 1).await;
    for i in 0..3 {
        add(
            &pool,
            tenant,
            members[0].1,
            &format!("runner-cap-{i}-{}", Uuid::new_v4()),
            NotificationKind::EscalationNew,
        )
        .await;
    }
    let sender = Sender::new(vec![]);
    let cfg = config(1);
    let now = Utc::now();
    let schedule_hour = now.hour() as u8;
    let first_hour = schedule_hour.saturating_add(1).min(23);
    let first = run(&pool, &sender, &cfg, now, first_hour).await;
    assert_eq!(first.processed, if schedule_hour == 23 { 4 } else { 3 });
    if schedule_hour == 23 {
        assert_eq!(first.created_digests, 1);
        assert_eq!(sender.messages().await.len(), 2);
    } else {
        assert_eq!(first.created_digests, 0);
        assert_eq!(sender.messages().await.len(), 1);
    }
    let digest_tick = now + chrono::Duration::minutes(1);
    let second = run(&pool, &sender, &cfg, digest_tick, schedule_hour).await;
    assert_eq!(second.created_digests, u64::from(schedule_hour < 23));
    assert_eq!(sender.messages().await.len(), 2);
    let third = run(
        &pool,
        &sender,
        &cfg,
        digest_tick + chrono::Duration::minutes(1),
        schedule_hour,
    )
    .await;
    assert_eq!(third.created_digests, 0);
    assert_eq!(sender.messages().await.len(), 2);
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn failed_row_does_not_abort_the_tick_and_is_not_retried_before_backoff() {
    let _guard = TEST_LOCK.lock().await;
    let pool = pool().await;
    let _db_lock = lock(&pool).await;
    clear_email_queue().await;
    let (tenant, members) = seed(&pool, 2).await;
    for (i, (_, member)) in members.iter().enumerate() {
        add(
            &pool,
            tenant,
            *member,
            &format!("runner-fail-{i}-{}", Uuid::new_v4()),
            NotificationKind::EscalationNew,
        )
        .await;
    }
    let sender = Sender::new(vec![
        email::EmailDeliveryStatus::Failed("temporary".into()),
        email::EmailDeliveryStatus::Sent,
    ]);
    let cfg = config(20);
    let now = Utc::now();
    let summary = run(&pool, &sender, &cfg, now, 8).await;
    assert_eq!(summary.processed, 2);
    assert_eq!(sender.messages().await.len(), 2);
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM notification_email_deliveries WHERE tenant_id=$1 ORDER BY status",
    )
    .bind(tenant)
    .fetch_all(uow.conn())
    .await
    .unwrap();
    assert_eq!(states, vec!["retry", "sent"]);
    drop(uow);
    let again = run(&pool, &sender, &cfg, now + chrono::Duration::seconds(1), 8).await;
    assert_eq!(again.processed, 0);
    assert_eq!(sender.messages().await.len(), 2);
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn retention_deletes_only_terminal_old_rows_and_clamps_recent_cutoffs() {
    let _guard = TEST_LOCK.lock().await;
    let pool = pool().await;
    let _db_lock = lock(&pool).await;
    clear_email_queue().await;
    let (tenant, members) = seed(&pool, 1).await;
    let member = members[0].1;
    let statuses = [
        "sent",
        "skipped",
        "failed",
        "pending",
        "digest_pending",
        "retry",
    ];
    let mut ids = Vec::new();
    for (index, status) in statuses.iter().enumerate() {
        let notification = add(
            &pool,
            tenant,
            member,
            &format!("retention-{index}-{}", Uuid::new_v4()),
            NotificationKind::EscalationNew,
        )
        .await;
        ids.push(notification);
        let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
            .await
            .unwrap();
        sqlx::query("UPDATE notification_email_deliveries SET status=$3, skip_reason=CASE WHEN $3='skipped' THEN 'item_resolved' ELSE NULL END, created_at=now()-interval '40 days', available_at=now()-interval '40 days' WHERE tenant_id=$1 AND notification_id=$2")
            .bind(tenant).bind(notification).bind(status).execute(uow.conn()).await.unwrap();
        uow.commit().await.unwrap();
    }
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("INSERT INTO notification_email_preferences(tenant_id,membership_id,kind,enabled,mode) VALUES($1,$2,'escalation.new',true,'immediate')")
        .bind(tenant).bind(member).execute(uow.conn()).await.unwrap();
    sqlx::query("INSERT INTO notification_email_defaults(tenant_id,kind,enabled,mode) VALUES($1,'escalation.new',true,'immediate')")
        .bind(tenant).execute(uow.conn()).await.unwrap();
    sqlx::query("INSERT INTO notification_email_suppressions(tenant_id,membership_id,address,reason) SELECT $1,$2,email,'permanent_failure' FROM users WHERE id=$3")
        .bind(tenant).bind(member).bind(members[0].0).execute(uow.conn()).await.unwrap();
    for (offset, status) in [(1_i32, "sent"), (2, "failed"), (3, "retry")] {
        sqlx::query("INSERT INTO notification_email_digests(tenant_id,membership_id,digest_day,status,item_count,available_at,sent_at) VALUES($1,$2,current_date-$3,$4,0,now()-interval '40 days',CASE WHEN $4='sent' THEN now()-interval '40 days' ELSE NULL END)")
            .bind(tenant).bind(member).bind(offset).bind(status).execute(uow.conn()).await.unwrap();
    }
    uow.commit().await.unwrap();
    let removed: i64 = sqlx::query_scalar("SELECT xtenant.notification_email_retention($1)")
        .bind(Utc::now() - chrono::Duration::days(30))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(removed, 5);
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let remaining: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM notification_email_deliveries WHERE tenant_id=$1 ORDER BY status",
    )
    .bind(tenant)
    .fetch_all(uow.conn())
    .await
    .unwrap();
    assert_eq!(remaining, vec!["digest_pending", "pending", "retry"]);
    let remaining_digests: Vec<String> =
        sqlx::query_scalar("SELECT status FROM notification_email_digests WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_all(uow.conn())
            .await
            .unwrap();
    assert_eq!(remaining_digests, vec!["retry"]);
    let prefs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_preferences WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    let defaults: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_defaults WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(uow.conn())
            .await
            .unwrap();
    let suppressions: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_email_suppressions WHERE tenant_id=$1 AND lifted_at IS NULL").bind(tenant).fetch_one(uow.conn()).await.unwrap();
    assert_eq!((prefs, defaults, suppressions), (1, 1, 1));
    drop(uow);

    let recent = add(
        &pool,
        tenant,
        member,
        &format!("retention-clamp-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
    )
    .await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE notification_email_deliveries SET status='sent', created_at=now()-interval '12 hours' WHERE tenant_id=$1 AND notification_id=$2")
        .bind(tenant).bind(recent).execute(uow.conn()).await.unwrap();
    uow.commit().await.unwrap();
    let clamped: i64 = sqlx::query_scalar("SELECT xtenant.notification_email_retention($1)")
        .bind(Utc::now() - chrono::Duration::hours(1))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(clamped, 0);
    let still_there: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2")
        .bind(tenant).bind(recent).fetch_one(&db::testing::seed_pool()).await.unwrap();
    assert_eq!(still_there, 1);
    cleanup(tenant, &members).await;
}

#[test]
fn delivery_config_debug_never_prints_unsubscribe_secret() {
    let cfg = config(20);
    let debug = format!("{cfg:?}");
    assert!(!debug.contains("test-only-runner-unsubscribe-secret"));
    assert!(debug.contains("DeliveryConfig"));
}

#[tokio::test]
async fn log_sender_unconfigured_status_completes_the_delivery_end_to_end() {
    let _guard = TEST_LOCK.lock().await;
    let pool = pool().await;
    let _db_lock = lock(&pool).await;
    clear_email_queue().await;
    let (tenant, members) = seed(&pool, 1).await;
    add(
        &pool,
        tenant,
        members[0].1,
        &format!("runner-unconfigured-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
    )
    .await;
    let cfg = config(20);
    let result = run_once(&pool, &email::noop::LogEmailSender, &cfg, 8, Utc::now()).await;
    assert_eq!(result.processed, 1);
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let status: String =
        sqlx::query_scalar("SELECT status FROM notification_email_deliveries WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(uow.conn())
            .await
            .unwrap();
    assert_eq!(status, "sent");
    drop(uow);
    cleanup(tenant, &members).await;
}

#[test]
fn skip_metric_label_set_is_bounded_to_persisted_skip_reasons() {
    let reasons = [
        SkipReason::PreferenceOff,
        SkipReason::MemberInactive,
        SkipReason::AddressInvalid,
        SkipReason::AddressSuppressed,
        SkipReason::ItemResolved,
    ];
    assert_eq!(
        reasons.map(notifications::email_channel::infrastructure::metrics::reason_label),
        [
            "preference_off",
            "member_inactive",
            "address_invalid",
            "address_suppressed",
            "item_resolved"
        ]
    );
    assert_eq!(EmailKind::ALL.len(), 4);
}
