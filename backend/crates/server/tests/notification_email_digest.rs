#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use chrono::{TimeZone, Utc};
use notifications::{
    emit::NotificationRequest,
    model::{NotificationKind, SubjectType},
    queries,
};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static MIGRATIONS: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

fn pg_now() -> chrono::DateTime<Utc> {
    chrono::DateTime::from_timestamp_micros(Utc::now().timestamp_micros())
        .expect("current timestamp is in range")
}

fn eligible_digest_time() -> chrono::DateTime<Utc> {
    Utc::now()
        .date_naive()
        .and_hms_opt(9, 0, 0)
        .expect("valid test hour")
        .and_utc()
}

async fn pool() -> Option<PgPool> {
    let required = std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1");
    let url = match std::env::var("DATABASE_URL") {
        Ok(url) => url,
        Err(_) => {
            assert!(!required, "REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            eprintln!("skipping notification email digest test: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(10));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        assert!(
            !required,
            "REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable"
        );
        eprintln!("skipping notification email digest test: DATABASE_URL unreachable");
        return None;
    }
    MIGRATIONS
        .get_or_init(|| async { db::testing::migrate().await })
        .await;
    Some(pool)
}

async fn lock(pool: &PgPool) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(141410032)")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

async fn seed(pool: &PgPool) -> (Uuid, Vec<(Uuid, Uuid)>) {
    let seed = db::testing::seed_pool();
    let tenant: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (name, slug) VALUES ('Digest test', $1) RETURNING id",
    )
    .bind(format!("digest-{}", Uuid::new_v4().simple()))
    .fetch_one(&seed)
    .await
    .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, display_name) VALUES ($1, 'Digest Test') RETURNING id",
    )
    .bind(format!("digest-{}@example.test", Uuid::new_v4()))
    .fetch_one(&seed)
    .await
    .unwrap();
    let member: Uuid = sqlx::query_scalar("INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, 'agent') RETURNING id")
        .bind(tenant).bind(user).fetch_one(&seed).await.unwrap();
    let _ = pool;
    (tenant, vec![(user, member)])
}

fn request(
    tenant: Uuid,
    title: &str,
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
        dedupe_key: format!("digest-{}", Uuid::new_v4()),
        title: title.to_owned(),
        body: None,
    }
}

async fn add_item(
    pool: &PgPool,
    tenant: Uuid,
    member: Uuid,
    title: &str,
    kind: NotificationKind,
) -> Uuid {
    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Digest test customer') RETURNING id",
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
    let rows = queries::fan_out(
        pool,
        &request(tenant, title, kind, conversation_id),
        &[member],
    )
    .await
    .unwrap();
    let notification_id = rows[0].0;
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE notification_email_deliveries SET status = 'digest_pending' WHERE tenant_id = $1 AND notification_id = $2")
        .bind(tenant).bind(notification_id).execute(uow.conn()).await.unwrap();
    uow.commit().await.unwrap();
    notification_id
}

async fn add_over_cap_item(
    pool: &PgPool,
    tenant: Uuid,
    member: Uuid,
    title: &str,
    kind: NotificationKind,
) -> Uuid {
    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Digest test customer') RETURNING id",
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
    let notification_id = queries::fan_out(
        pool,
        &request(tenant, title, kind, conversation_id),
        &[member],
    )
    .await
    .unwrap()[0]
        .0;
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant)
        .await
        .unwrap();
    let delivery_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(notification_id)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    drop(uow);
    let claim = notifications::email_channel::infrastructure::worker::claim_batch(pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == delivery_id)
        .expect("pending delivery should be claimable");
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    let mut cfg = config();
    cfg.hourly_cap = 0;
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            pool,
            &sender,
            &cfg,
            pg_now(),
            &claim,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Digested
    );
    assert!(sender.messages.lock().await.is_empty());
    notification_id
}

async fn cleanup(tenant: Uuid, members: &[(Uuid, Uuid)]) {
    let seed = db::testing::seed_pool();
    sqlx::query("DELETE FROM notification_email_deliveries WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_digests WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_suppressions WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_preferences WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_defaults WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notifications WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM conversations WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM customers WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tenant_memberships WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&seed)
        .await
        .unwrap();
    for (user, _) in members {
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(user)
            .execute(&seed)
            .await
            .unwrap();
    }
}

fn config() -> notifications::email_channel::infrastructure::worker::DeliveryConfig {
    use notifications::email_channel::infrastructure::unsubscribe_token::TokenKeys;
    notifications::email_channel::infrastructure::worker::DeliveryConfig {
        hourly_cap: 20,
        dashboard_base: "https://dashboard.example.test".to_owned(),
        unsubscribe_keys: TokenKeys::new(&[(
            "digest-test".to_owned(),
            "test-only-secret".to_owned(),
        )])
        .unwrap(),
        unsubscribe_ttl_days: 30,
    }
}

#[derive(Clone)]
struct Sender {
    messages: std::sync::Arc<tokio::sync::Mutex<Vec<email::EmailMessage>>>,
    status: email::EmailDeliveryStatus,
}
impl Sender {
    fn new(status: email::EmailDeliveryStatus) -> Self {
        Self {
            messages: Default::default(),
            status,
        }
    }
}
#[async_trait::async_trait]
impl email::EmailSender for Sender {
    fn is_configured(&self) -> bool {
        true
    }
    async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.messages.lock().await.push(message);
        self.status.clone()
    }
}

async fn create_digest(
    pool: &PgPool,
    tenant: Uuid,
    member: Uuid,
    _now: chrono::DateTime<Utc>,
) -> Uuid {
    assert_eq!(
        notifications::email_channel::infrastructure::digest::create_due_digests(
            pool,
            eligible_digest_time(),
            8,
        )
        .await
        .unwrap(),
        1
    );
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant)
        .await
        .unwrap();
    let id = sqlx::query_scalar(
        "SELECT id FROM notification_email_digests WHERE tenant_id=$1 AND membership_id=$2",
    )
    .bind(tenant)
    .bind(member)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    uow.commit().await.unwrap();
    id
}

async fn set_member_preference(
    pool: &PgPool,
    tenant: Uuid,
    member: Uuid,
    kind: &str,
    enabled: bool,
) {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO notification_email_preferences (tenant_id, membership_id, kind, enabled, mode) \
         VALUES ($1, $2, $3, $4, 'digest') \
         ON CONFLICT (tenant_id, membership_id, kind) DO UPDATE SET enabled = EXCLUDED.enabled",
    )
    .bind(tenant)
    .bind(member)
    .bind(kind)
    .bind(enabled)
    .execute(uow.conn())
    .await
    .unwrap();
    uow.commit().await.unwrap();
}

async fn set_tenant_default(pool: &PgPool, tenant: Uuid, member: Uuid, kind: &str, enabled: bool) {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO notification_email_defaults \
         (tenant_id, kind, enabled, mode, updated_by_membership_id) \
         VALUES ($1, $2, $3, 'digest', $4) \
         ON CONFLICT (tenant_id, kind) DO UPDATE SET enabled = EXCLUDED.enabled",
    )
    .bind(tenant)
    .bind(kind)
    .bind(enabled)
    .bind(member)
    .execute(uow.conn())
    .await
    .unwrap();
    uow.commit().await.unwrap();
}

#[tokio::test]
async fn due_digests_are_delayed_idempotent_and_roll_over_by_utc_day() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let first = add_over_cap_item(
        &pool,
        tenant,
        member,
        "First",
        NotificationKind::EscalationNew,
    )
    .await;
    let before = Utc.with_ymd_and_hms(2026, 12, 5, 7, 59, 0).unwrap();
    assert_eq!(
        notifications::email_channel::infrastructure::digest::create_due_digests(&pool, before, 8)
            .await
            .unwrap(),
        0
    );
    let now = Utc.with_ymd_and_hms(2026, 12, 5, 8, 0, 0).unwrap();
    let digest = create_digest(&pool, tenant, member, now).await;
    assert_eq!(
        notifications::email_channel::infrastructure::digest::create_due_digests(&pool, now, 8)
            .await
            .unwrap(),
        0
    );
    let second = add_item(
        &pool,
        tenant,
        member,
        "Second",
        NotificationKind::ConversationAssigned,
    )
    .await;
    // The first digest was made for the real current day, so "tomorrow" is derived from the day
    // it actually stored (not from the clock again, which could cross midnight in between).
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let first_day: chrono::NaiveDate =
        sqlx::query_scalar("SELECT digest_day FROM notification_email_digests WHERE id=$1")
            .bind(digest)
            .fetch_one(uow.conn())
            .await
            .unwrap();
    uow.commit().await.unwrap();
    let tomorrow = (first_day + chrono::Duration::days(1))
        .and_hms_opt(9, 0, 0)
        .expect("valid test hour")
        .and_utc();
    assert_eq!(
        notifications::email_channel::infrastructure::digest::create_due_digests(
            &pool, tomorrow, 8
        )
        .await
        .unwrap(),
        1
    );
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let rows = sqlx::query("SELECT id, item_count, digest_day FROM notification_email_digests WHERE tenant_id=$1 ORDER BY digest_day").bind(tenant).fetch_all(uow.conn()).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<Uuid, _>("id"), digest);
    assert_eq!(rows[0].get::<i32, _>("item_count"), 1);
    assert_eq!(rows[0].get::<chrono::NaiveDate, _>("digest_day"), first_day);
    assert_eq!(
        rows[1].get::<chrono::NaiveDate, _>("digest_day"),
        first_day + chrono::Duration::days(1)
    );
    let linked: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE tenant_id=$1 AND digest_id=$2 AND notification_id=$3")
        .bind(tenant).bind(rows[1].get::<Uuid,_>("id")).bind(second).fetch_one(uow.conn()).await.unwrap();
    assert_eq!(linked, 1);
    uow.commit().await.unwrap();
    let _ = first;
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn resolved_items_are_skipped_and_empty_digest_is_sent_without_email() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let item = add_item(
        &pool,
        tenant,
        member,
        "Resolved title",
        NotificationKind::EscalationNew,
    )
    .await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE notifications SET state='resolved' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(item)
        .execute(uow.conn())
        .await
        .unwrap();
    uow.commit().await.unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 5, 8, 0, 0).unwrap();
    assert_eq!(
        notifications::email_channel::infrastructure::digest::create_due_digests(&pool, now, 8)
            .await
            .unwrap(),
        0
    );
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2").bind(tenant).bind(item).fetch_one(uow.conn()).await.unwrap();
    assert_eq!(status, "skipped");
    uow.commit().await.unwrap();
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn claimed_digest_sends_grouped_email_with_headers_and_marks_deliveries_without_cap_timestamps(
) {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    add_item(
        &pool,
        tenant,
        member,
        "Escalation title",
        NotificationKind::EscalationNew,
    )
    .await;
    add_item(
        &pool,
        tenant,
        member,
        "Assigned title",
        NotificationKind::ConversationAssigned,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let claim = claims
        .into_iter()
        .find(|claim| claim.id == digest && claim.row_type == "digest")
        .expect("digest should be claimable");
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    let cfg = config();
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool, &sender, &cfg, now, &claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    let messages = sender.messages.lock().await;
    assert_eq!(messages.len(), 1);
    let msg = &messages[0];
    assert!(msg.body_text.contains("2 notifications"));
    assert!(msg.body_text.contains("Escalation title"));
    assert!(msg.body_text.contains("Assigned title"));
    assert!(msg.body_text.contains("Stop"));
    assert!(msg
        .extra_headers
        .iter()
        .any(|(name, _)| name == "List-Unsubscribe"));
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE tenant_id=$1 AND digest_id=$2 AND status='sent' AND sent_at IS NULL").bind(tenant).bind(digest).fetch_one(uow.conn()).await.unwrap();
    let digest_status: String = sqlx::query_scalar(
        "SELECT status FROM notification_email_digests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(sent, 2);
    assert_eq!(digest_status, "sent");
    drop(uow);
    drop(messages);

    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Digest test customer') RETURNING id",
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
    let immediate = queries::fan_out(
        &pool,
        &request(
            tenant,
            "After digest",
            NotificationKind::EscalationNew,
            conversation_id,
        ),
        &[member],
    )
    .await
    .unwrap()[0]
        .0;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let immediate_delivery: Uuid = sqlx::query_scalar(
        "SELECT id FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(immediate)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    drop(uow);
    let immediate_claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == immediate_delivery)
        .unwrap();
    let immediate_sender = Sender::new(email::EmailDeliveryStatus::Sent);
    let mut cfg = config();
    cfg.hourly_cap = 1;
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &immediate_sender,
            &cfg,
            now,
            &immediate_claim,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn send_failure_retries_then_terminally_fails_and_rejection_fails() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    add_item(
        &pool,
        tenant,
        member,
        "Retry title",
        NotificationKind::EscalationNew,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    let claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.id == digest)
        .unwrap();
    let failed = Sender::new(email::EmailDeliveryStatus::Failed("private error".into()));
    let cfg = config();
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool, &failed, &cfg, now, &claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Retried
    );
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let (status, attempts, available_at): (String, i32, chrono::DateTime<Utc>) = sqlx::query_as(
        "SELECT status, attempts, available_at FROM notification_email_digests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(status, "retry");
    assert_eq!(attempts, 1);
    assert!(available_at >= now + chrono::Duration::seconds(24));
    assert!(available_at <= now + chrono::Duration::seconds(36));
    let retry_suppressions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_suppressions WHERE tenant_id=$1 AND membership_id=$2",
    )
    .bind(tenant)
    .bind(member)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(retry_suppressions, 0);
    sqlx::query("UPDATE notification_email_digests SET status='retry', available_at=now()-interval '1 second', claimed_until=NULL, attempts=4 WHERE tenant_id=$1 AND id=$2").bind(tenant).bind(digest).execute(uow.conn()).await.unwrap();
    uow.commit().await.unwrap();
    let terminal_claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == digest && claim.row_type == "digest")
        .expect("due retry must be reclaimed by the real claim function");
    let terminal = notifications::email_channel::infrastructure::worker::process_claimed(
        &pool,
        &failed,
        &cfg,
        now,
        &terminal_claim,
    )
    .await
    .unwrap();
    assert_eq!(
        terminal,
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let delivery_status: String = sqlx::query_scalar(
        "SELECT status FROM notification_email_deliveries WHERE tenant_id=$1 AND digest_id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(delivery_status, "failed");
    drop(uow);
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn rejected_email_fails_digest_and_member_or_suppressed_address_skips_without_sending() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    add_item(
        &pool,
        tenant,
        member,
        "Rejected title",
        NotificationKind::EscalationNew,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    let rejected_claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == digest)
        .unwrap();
    let rejected = Sender::new(email::EmailDeliveryStatus::Rejected(
        "private reason".into(),
    ));
    let cfg = config();
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &rejected,
            &cfg,
            now,
            &rejected_claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    assert_eq!(rejected.messages.lock().await.len(), 1);
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let suppression_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_suppressions WHERE tenant_id=$1 AND membership_id=$2 AND lifted_at IS NULL",
    )
    .bind(tenant)
    .bind(member)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM audit_logs WHERE tenant_id=$1 AND action='notification_email.suppressed' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(suppression_count, 1);
    assert_eq!(details, serde_json::json!({"kind": "digest"}));
    drop(uow);

    let (inactive_tenant, inactive_members) = seed(&pool).await;
    let inactive_member = inactive_members[0].1;
    add_item(
        &pool,
        inactive_tenant,
        inactive_member,
        "Inactive title",
        NotificationKind::EscalationNew,
    )
    .await;
    let inactive_digest = create_digest(&pool, inactive_tenant, inactive_member, now).await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, inactive_tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE tenant_memberships SET status='disabled' WHERE tenant_id=$1 AND id=$2")
        .bind(inactive_tenant)
        .bind(inactive_member)
        .execute(uow.conn())
        .await
        .unwrap();
    uow.commit().await.unwrap();
    let inactive_claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == inactive_digest)
        .unwrap();
    let inactive_sender = Sender::new(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &inactive_sender,
            &cfg,
            now,
            &inactive_claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::MemberInactive
        )
    );
    assert!(inactive_sender.messages.lock().await.is_empty());

    let (suppressed_tenant, suppressed_members) = seed(&pool).await;
    let (user, suppressed_member) = suppressed_members[0];
    add_item(
        &pool,
        suppressed_tenant,
        suppressed_member,
        "Suppressed title",
        NotificationKind::EscalationNew,
    )
    .await;
    let suppressed_digest = create_digest(&pool, suppressed_tenant, suppressed_member, now).await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, suppressed_tenant)
        .await
        .unwrap();
    let address: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(user)
        .fetch_one(uow.conn())
        .await
        .unwrap();
    sqlx::query("INSERT INTO notification_email_suppressions (tenant_id,membership_id,address,reason) VALUES ($1,$2,$3,'permanent_failure')")
        .bind(suppressed_tenant).bind(suppressed_member).bind(address).execute(uow.conn()).await.unwrap();
    uow.commit().await.unwrap();
    let suppressed_claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == suppressed_digest)
        .unwrap();
    let suppressed_sender = Sender::new(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &suppressed_sender,
            &cfg,
            now,
            &suppressed_claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::AddressSuppressed
        )
    );
    assert!(suppressed_sender.messages.lock().await.is_empty());
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, suppressed_tenant)
        .await
        .unwrap();
    let (digest_status, delivery_status, skip_reason): (String, String, Option<String>) =
        sqlx::query_as(
            "SELECT g.status, d.status, d.skip_reason FROM notification_email_digests g \
             JOIN notification_email_deliveries d ON d.tenant_id=g.tenant_id AND d.digest_id=g.id \
             WHERE g.tenant_id=$1 AND g.id=$2",
        )
        .bind(suppressed_tenant)
        .bind(suppressed_digest)
        .fetch_one(uow.conn())
        .await
        .unwrap();
    assert_eq!(digest_status, "failed");
    assert_eq!(delivery_status, "skipped");
    assert_eq!(skip_reason.as_deref(), Some("address_suppressed"));
    drop(uow);
    cleanup(tenant, &members).await;
    cleanup(inactive_tenant, &inactive_members).await;
    cleanup(suppressed_tenant, &suppressed_members).await;
}

#[tokio::test]
async fn a_resolved_after_creation_digest_is_marked_sent_but_never_emailed() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let notification = add_item(
        &pool,
        tenant,
        member,
        "Resolved later",
        NotificationKind::EscalationNew,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    sqlx::query("UPDATE notifications SET state='resolved' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(notification)
        .execute(uow.conn())
        .await
        .unwrap();
    uow.commit().await.unwrap();
    let claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == digest)
        .unwrap();
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &sender,
            &config(),
            now,
            &claim
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::ItemResolved
        )
    );
    assert!(sender.messages.lock().await.is_empty());
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let (status, sent_at): (String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT status,sent_at FROM notification_email_digests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(status, "sent");
    assert_eq!(sent_at, Some(now));
    drop(uow);
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn due_digest_run_keeps_two_tenants_separate() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant_a, members_a) = seed(&pool).await;
    let (tenant_b, members_b) = seed(&pool).await;
    let member_a = members_a[0].1;
    let member_b = members_b[0].1;
    let title_a = format!("tenant a private {}", Uuid::new_v4());
    let title_b = format!("tenant b private {}", Uuid::new_v4());
    add_item(
        &pool,
        tenant_a,
        member_a,
        &title_a,
        NotificationKind::EscalationNew,
    )
    .await;
    add_item(
        &pool,
        tenant_b,
        member_b,
        &title_b,
        NotificationKind::ConversationAssigned,
    )
    .await;
    let now = Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap();
    assert_eq!(
        notifications::email_channel::infrastructure::digest::create_due_digests(&pool, now, 8)
            .await
            .unwrap(),
        2
    );
    let mut uow_a = db::UnitOfWork::begin_for_tenant(&pool, tenant_a)
        .await
        .unwrap();
    let titles_a: Vec<String> = sqlx::query_scalar("SELECT n.title FROM notification_email_deliveries d JOIN notifications n ON n.id=d.notification_id AND n.tenant_id=d.tenant_id WHERE d.tenant_id=$1")
        .bind(tenant_a).fetch_all(uow_a.conn()).await.unwrap();
    assert_eq!(titles_a, vec![title_a]);
    drop(uow_a);
    let mut uow_b = db::UnitOfWork::begin_for_tenant(&pool, tenant_b)
        .await
        .unwrap();
    let titles_b: Vec<String> = sqlx::query_scalar("SELECT n.title FROM notification_email_deliveries d JOIN notifications n ON n.id=d.notification_id AND n.tenant_id=d.tenant_id WHERE d.tenant_id=$1")
        .bind(tenant_b).fetch_all(uow_b.conn()).await.unwrap();
    assert_eq!(titles_b, vec![title_b]);
    drop(uow_b);
    cleanup(tenant_a, &members_a).await;
    cleanup(tenant_b, &members_b).await;
}

#[tokio::test]
async fn wrong_tenant_and_unknown_claim_type_cannot_process_a_digest() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    add_item(
        &pool,
        tenant,
        member,
        "Private tenant title",
        NotificationKind::EscalationNew,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    let claim = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|claim| claim.id == digest && claim.row_type == "digest")
        .expect("digest is claimed before tenant validation");
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    let cfg = config();
    let wrong_tenant = Uuid::new_v4();
    let wrong_claim = notifications::email_channel::infrastructure::worker::Claimed {
        tenant_id: wrong_tenant,
        ..claim.clone()
    };
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool,
            &sender,
            &cfg,
            now,
            &wrong_claim,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::NotClaimed
    );
    assert!(sender.messages.lock().await.is_empty());
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool, &sender, &cfg, now, &claim,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(sender.messages.lock().await.len(), 1);
    let unknown = notifications::email_channel::infrastructure::worker::Claimed {
        id: digest,
        tenant_id: tenant,
        kind: "unknown".into(),
        row_type: "mystery".into(),
        attempts: claim.attempts,
    };
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_claimed(
            &pool, &sender, &cfg, now, &unknown
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::NotClaimed
    );
    assert_eq!(sender.messages.lock().await.len(), 1);
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn due_digest_filters_member_preference_before_counting_items() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let disabled = add_item(
        &pool,
        tenant,
        member,
        "Disabled escalation",
        NotificationKind::EscalationNew,
    )
    .await;
    let included = add_item(
        &pool,
        tenant,
        member,
        "Included assignment",
        NotificationKind::ConversationAssigned,
    )
    .await;
    set_member_preference(&pool, tenant, member, "escalation.new", false).await;
    let now = Utc.with_ymd_and_hms(2026, 12, 5, 8, 0, 0).unwrap();
    let digest = create_digest(&pool, tenant, member, now).await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let count: i32 = sqlx::query_scalar(
        "SELECT item_count FROM notification_email_digests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(count, 1);
    let (status, reason): (String, Option<String>) = sqlx::query_as(
        "SELECT status, skip_reason FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(disabled)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("skipped", Some("preference_off"))
    );
    let linked: Uuid = sqlx::query_scalar(
        "SELECT digest_id FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(included)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(linked, digest);
    uow.commit().await.unwrap();
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn digest_rechecks_preferences_changed_after_digest_creation() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let disabled = add_item(
        &pool,
        tenant,
        member,
        "Do not include this title",
        NotificationKind::EscalationNew,
    )
    .await;
    let included = add_item(
        &pool,
        tenant,
        member,
        "Keep this title",
        NotificationKind::ConversationAssigned,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    set_member_preference(&pool, tenant, member, "escalation.new", false).await;
    let _claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        notifications::email_channel::infrastructure::digest::process_digest(
            &pool,
            &sender,
            &config(),
            now,
            tenant,
            digest,
            1,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    let messages = sender.messages.lock().await;
    assert_eq!(messages.len(), 1);
    assert!(!messages[0].body_text.contains("Do not include this title"));
    assert!(messages[0].body_text.contains("Keep this title"));
    drop(messages);
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let disabled_result: (String, Option<String>) = sqlx::query_as(
        "SELECT status, skip_reason FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(disabled)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(
        (disabled_result.0.as_str(), disabled_result.1.as_deref()),
        ("skipped", Some("preference_off"))
    );
    let included_status: String = sqlx::query_scalar(
        "SELECT status FROM notification_email_deliveries WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(included)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(included_status, "sent");
    uow.commit().await.unwrap();
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn digest_with_all_preferences_off_finishes_empty_without_sending() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let first = add_item(
        &pool,
        tenant,
        member,
        "First disabled title",
        NotificationKind::EscalationNew,
    )
    .await;
    let second = add_item(
        &pool,
        tenant,
        member,
        "Second disabled title",
        NotificationKind::ConversationAssigned,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    set_member_preference(&pool, tenant, member, "escalation.new", false).await;
    set_member_preference(&pool, tenant, member, "conversation.assigned", false).await;
    let _claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        notifications::email_channel::infrastructure::digest::process_digest(
            &pool,
            &sender,
            &config(),
            now,
            tenant,
            digest,
            1,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::ItemResolved
        )
    );
    assert!(sender.messages.lock().await.is_empty());
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let (status, sent_at): (String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT status, sent_at FROM notification_email_digests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(status, "sent");
    assert_eq!(sent_at, Some(now));
    let skipped: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id = ANY($2) AND status='skipped' \
           AND skip_reason='preference_off'",
    )
    .bind(tenant)
    .bind(vec![first, second])
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(skipped, 2);
    uow.commit().await.unwrap();
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn digest_creation_respects_tenant_default_and_member_override() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let tenant_off = add_item(
        &pool,
        tenant,
        member,
        "Tenant disabled",
        NotificationKind::EscalationNew,
    )
    .await;
    let member_override = add_item(
        &pool,
        tenant,
        member,
        "Member override enabled",
        NotificationKind::ConversationAssigned,
    )
    .await;
    set_tenant_default(&pool, tenant, member, "escalation.new", false).await;
    set_tenant_default(&pool, tenant, member, "conversation.assigned", false).await;
    set_member_preference(&pool, tenant, member, "conversation.assigned", true).await;
    let now = Utc.with_ymd_and_hms(2026, 12, 5, 8, 0, 0).unwrap();
    let digest = create_digest(&pool, tenant, member, now).await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let (status, reason): (String, Option<String>) = sqlx::query_as(
        "SELECT status, skip_reason FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(tenant_off)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("skipped", Some("preference_off"))
    );
    let linked: Uuid = sqlx::query_scalar(
        "SELECT digest_id FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(member_override)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(linked, digest);
    let count: i32 = sqlx::query_scalar(
        "SELECT item_count FROM notification_email_digests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(digest)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(count, 1);
    uow.commit().await.unwrap();
    cleanup(tenant, &members).await;
}

#[tokio::test]
async fn unsubscribe_style_preference_update_is_rechecked_before_digest_send() {
    let _guard = TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = lock(&pool).await;
    let (tenant, members) = seed(&pool).await;
    let member = members[0].1;
    let item = add_item(
        &pool,
        tenant,
        member,
        "Unsubscribed title",
        NotificationKind::EscalationNew,
    )
    .await;
    let now = pg_now();
    let digest = create_digest(&pool, tenant, member, now).await;
    // The unsubscribe handler persists its choice directly; simulate that write after queueing.
    set_member_preference(&pool, tenant, member, "escalation.new", false).await;
    let _claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let sender = Sender::new(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        notifications::email_channel::infrastructure::digest::process_digest(
            &pool,
            &sender,
            &config(),
            now,
            tenant,
            digest,
            1,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::ItemResolved
        )
    );
    assert!(sender.messages.lock().await.is_empty());
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    let (status, reason): (String, Option<String>) = sqlx::query_as(
        "SELECT status, skip_reason FROM notification_email_deliveries \
         WHERE tenant_id=$1 AND notification_id=$2",
    )
    .bind(tenant)
    .bind(item)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("skipped", Some("preference_off"))
    );
    uow.commit().await.unwrap();
    cleanup(tenant, &members).await;
}
