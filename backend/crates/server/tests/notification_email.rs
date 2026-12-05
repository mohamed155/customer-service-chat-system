#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use notifications::{
    emit::NotificationRequest,
    model::{NotificationKind, SubjectType},
    queries,
};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

static EMAIL_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static MIGRATIONS: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

async fn pool() -> Option<PgPool> {
    let required = std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1");
    let url = match std::env::var("DATABASE_URL") {
        Ok(url) => url,
        Err(_) => {
            assert!(!required, "REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            eprintln!("skipping notification email test: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(10));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        assert!(
            !required,
            "REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable"
        );
        eprintln!("skipping notification email test: DATABASE_URL unreachable");
        return None;
    }
    MIGRATIONS
        .get_or_init(|| async { db::testing::migrate().await })
        .await;
    Some(pool)
}

async fn database_test_lock(pool: &PgPool) -> Transaction<'static, Postgres> {
    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(141410032)")
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction
}

async fn seed_tenant_and_memberships(
    _pool: &PgPool,
    member_count: usize,
) -> (Uuid, Vec<(Uuid, Uuid)>) {
    let seed = db::testing::seed_pool();
    let tenant_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (name, slug) VALUES ('Email intent test', $1) RETURNING id",
    )
    .bind(format!("email-intent-{}", Uuid::new_v4().simple()))
    .fetch_one(&seed)
    .await
    .unwrap();

    let mut members = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (email, display_name) VALUES ($1, 'Email Intent Test') RETURNING id",
        )
        .bind(format!("email-intent-{}@example.test", Uuid::new_v4()))
        .fetch_one(&seed)
        .await
        .unwrap();
        let membership_id: Uuid = sqlx::query_scalar(
            "INSERT INTO tenant_memberships (tenant_id, user_id, role) \
             VALUES ($1, $2, 'agent') RETURNING id",
        )
        .bind(tenant_id)
        .bind(user_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        members.push((user_id, membership_id));
    }
    (tenant_id, members)
}

async fn seed_conversation(tenant_id: Uuid) -> Uuid {
    let seed = db::testing::seed_pool();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Email test customer') RETURNING id",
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

fn request(
    tenant_id: Uuid,
    dedupe_key: &str,
    kind: NotificationKind,
    conversation_id: Uuid,
) -> NotificationRequest {
    NotificationRequest {
        tenant_id,
        kind,
        subject_type: SubjectType::Conversation,
        subject_id: conversation_id,
        actor_membership_id: None,
        target_membership_id: None,
        dedupe_key: dedupe_key.to_owned(),
        title: "A customer needs help".to_owned(),
        body: Some("Please review the conversation".to_owned()),
    }
}

async fn cleanup(tenant_id: Uuid, members: &[(Uuid, Uuid)]) {
    let seed = db::testing::seed_pool();
    sqlx::query("DELETE FROM notification_email_suppressions WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_preferences WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_defaults WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_deliveries WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notifications WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM conversations WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM customers WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tenant_memberships WHERE tenant_id = $1")
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
    for (user_id, _) in members {
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(user_id)
            .execute(&seed)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn notification_subject_links_resolve_tenant_scoped_conversations() {
    let _test_lock = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_lock = database_test_lock(&pool).await;
    let (tenant, members) = seed_tenant_and_memberships(&pool, 1).await;
    let (other_tenant, other_members) = seed_tenant_and_memberships(&pool, 1).await;
    let seed = db::testing::seed_pool();

    async fn conversation(seed: &sqlx::PgPool, tenant: Uuid) -> Uuid {
        let customer: Uuid = sqlx::query_scalar(
            "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Link test') RETURNING id",
        )
        .bind(tenant)
        .fetch_one(seed)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
             VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
        )
        .bind(tenant)
        .bind(customer)
        .fetch_one(seed)
        .await
        .unwrap()
    }

    async fn escalation(seed: &sqlx::PgPool, tenant: Uuid, conversation: Uuid) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO escalations (tenant_id, conversation_id, reason, status) \
             VALUES ($1, $2, 'link test', 'queued') RETURNING id",
        )
        .bind(tenant)
        .bind(conversation)
        .fetch_one(seed)
        .await
        .unwrap()
    }

    async fn tool_request(seed: &sqlx::PgPool, tenant: Uuid, conversation: Uuid) -> Uuid {
        let message: Uuid = sqlx::query_scalar(
            "INSERT INTO messages (tenant_id, conversation_id, kind, body) \
             VALUES ($1, $2, 'customer', 'link test') RETURNING id",
        )
        .bind(tenant)
        .bind(conversation)
        .fetch_one(seed)
        .await
        .unwrap();
        let generation: Uuid = sqlx::query_scalar(
            "INSERT INTO ai_generations (tenant_id, conversation_id, trigger_message_id, outcome, latency_ms) \
             VALUES ($1, $2, $3, 'awaiting_tool_approval', 1) RETURNING id",
        )
        .bind(tenant)
        .bind(conversation)
        .bind(message)
        .fetch_one(seed)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO tool_requests (tenant_id, conversation_id, generation_id, tool_name, \
             tool_source, arguments, status, approval_required, chain_index) \
             VALUES ($1, $2, $3, 'link_test', 'builtin', '{}', 'awaiting_approval', true, 0) RETURNING id",
        )
        .bind(tenant)
        .bind(conversation)
        .bind(generation)
        .fetch_one(seed)
        .await
        .unwrap()
    }

    let conversation_id = conversation(&seed, tenant).await;
    let escalation_id = escalation(&seed, tenant, conversation_id).await;
    let tool_request_id = tool_request(&seed, tenant, conversation_id).await;
    let foreign_conversation = conversation(&seed, other_tenant).await;
    let foreign_escalation = escalation(&seed, other_tenant, foreign_conversation).await;
    let foreign_tool_request = tool_request(&seed, other_tenant, foreign_conversation).await;

    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant)
        .await
        .unwrap();
    for kind in [
        "escalation.new",
        "conversation.assigned",
        "ai.response_failed",
        "tool.approval_required",
    ] {
        let subject = if kind == "tool.approval_required" {
            ("tool_request", tool_request_id)
        } else if kind == "escalation.new" {
            ("escalation", escalation_id)
        } else {
            ("conversation", conversation_id)
        };
        let resolved =
            notifications::email_channel::infrastructure::worker::resolve_conversation_id(
                uow.conn(),
                tenant,
                subject.0,
                subject.1,
            )
            .await
            .unwrap();
        assert_eq!(resolved, Some(conversation_id), "{kind}");
        assert_eq!(
            notifications::email_channel::infrastructure::templates::open_link(
                "https://dashboard.example.test",
                resolved.unwrap(),
            ),
            format!("https://dashboard.example.test/tenant/conversations/{conversation_id}"),
            "{kind}"
        );
    }
    for (subject_type, subject_id) in [
        ("conversation", foreign_conversation),
        ("escalation", foreign_escalation),
        ("tool_request", foreign_tool_request),
    ] {
        assert_eq!(
            notifications::email_channel::infrastructure::worker::resolve_conversation_id(
                uow.conn(),
                tenant,
                subject_type,
                subject_id,
            )
            .await
            .unwrap(),
            None,
            "foreign {subject_type} must never resolve for another tenant"
        );
    }
    uow.commit().await.unwrap();
    for fixture_tenant in [tenant, other_tenant] {
        for table in [
            "tool_requests",
            "ai_generations",
            "messages",
            "escalations",
            "conversations",
            "customers",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE tenant_id = $1"
            )))
            .bind(fixture_tenant)
            .execute(&seed)
            .await
            .unwrap();
        }
    }
    cleanup(tenant, &members).await;
    cleanup(other_tenant, &other_members).await;
}

#[tokio::test]
async fn new_notifications_create_pending_delivery_intents_without_changing_in_app_rows() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 2).await;
    let recipients = members
        .iter()
        .map(|(_, membership_id)| *membership_id)
        .collect::<Vec<_>>();
    let conversation_id = seed_conversation(tenant_id).await;
    let req = request(
        tenant_id,
        &format!("email-intent-two-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        conversation_id,
    );

    let inserted = queries::fan_out(&pool, &req, &recipients).await.unwrap();
    assert_eq!(inserted.len(), 2);

    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let deliveries = sqlx::query(
        "SELECT tenant_id, notification_id, membership_id, kind, status \
         FROM notification_email_deliveries WHERE tenant_id = $1 ORDER BY membership_id",
    )
    .bind(tenant_id)
    .fetch_all(uow.conn())
    .await
    .unwrap();
    assert_eq!(deliveries.len(), 2);
    for row in &deliveries {
        let notification_id: Uuid = row.get("notification_id");
        let membership_id: Uuid = row.get("membership_id");
        assert_eq!(row.get::<Uuid, _>("tenant_id"), tenant_id);
        assert_eq!(row.get::<String, _>("kind"), "escalation.new");
        assert_eq!(row.get::<String, _>("status"), "pending");
        assert!(inserted.contains(&(notification_id, membership_id)));
    }

    let notifications = sqlx::query(
        "SELECT id, recipient_membership_id, kind, title, body, state \
         FROM notifications WHERE tenant_id = $1 ORDER BY recipient_membership_id",
    )
    .bind(tenant_id)
    .fetch_all(uow.conn())
    .await
    .unwrap();
    assert_eq!(notifications.len(), 2);
    for row in notifications {
        assert_eq!(row.get::<String, _>("kind"), "escalation.new");
        assert_eq!(row.get::<String, _>("title"), req.title);
        assert_eq!(row.get::<Option<String>, _>("body"), req.body.clone());
        assert_eq!(row.get::<String, _>("state"), "unread");
        assert!(inserted.contains(&(row.get("id"), row.get("recipient_membership_id"))));
    }
    drop(uow);
    cleanup(tenant_id, &members).await;
}

#[tokio::test]
async fn replaying_the_same_dedupe_key_creates_no_second_notification_or_intent() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let conversation_id = seed_conversation(tenant_id).await;
    let req = request(
        tenant_id,
        &format!("email-intent-replay-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        conversation_id,
    );
    let recipients = [members[0].1];

    let first = queries::fan_out(&pool, &req, &recipients).await.unwrap();
    let replay = queries::fan_out(&pool, &req, &recipients).await.unwrap();
    assert_eq!(first.len(), 1);
    assert!(replay.is_empty());

    let seed = db::testing::seed_pool();
    let notification_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE tenant_id = $1 AND dedupe_key = $2",
    )
    .bind(tenant_id)
    .bind(&req.dedupe_key)
    .fetch_one(&seed)
    .await
    .unwrap();
    let delivery_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_deliveries \
         WHERE tenant_id = $1 AND notification_id = $2",
    )
    .bind(tenant_id)
    .bind(first[0].0)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(notification_count, 1);
    assert_eq!(delivery_count, 1);
    cleanup(tenant_id, &members).await;
}

#[tokio::test]
async fn intent_insert_failure_rolls_back_notification_and_delivery() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let dedupe_key = "force-email-intent-failure";
    let conversation_id = seed_conversation(tenant_id).await;
    let req = request(
        tenant_id,
        dedupe_key,
        NotificationKind::EscalationNew,
        conversation_id,
    );
    let recipients = [members[0].1];
    let owner = db::testing::owner_pool();

    // Create a trigger that fails only for this test's dedupe key so concurrent unrelated tests
    // can still insert their own email intents.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION public.test_fail_email_intent() RETURNS trigger \
         LANGUAGE plpgsql AS $fn$ BEGIN \
           IF EXISTS (SELECT 1 FROM public.notifications n \
                      WHERE n.tenant_id = NEW.tenant_id AND n.id = NEW.notification_id \
                        AND n.dedupe_key = 'force-email-intent-failure') THEN \
             RAISE EXCEPTION 'forced email intent failure'; \
           END IF; \
           RETURN NEW; END; $fn$",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_fail_email_intent BEFORE INSERT ON notification_email_deliveries \
         FOR EACH ROW EXECUTE FUNCTION public.test_fail_email_intent()",
    )
    .execute(&owner)
    .await
    .unwrap();

    let result = queries::fan_out(&pool, &req, &recipients).await;

    sqlx::query("DROP TRIGGER test_fail_email_intent ON notification_email_deliveries")
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION public.test_fail_email_intent()")
        .execute(&owner)
        .await
        .unwrap();
    match result {
        Err(error) => assert!(
            error.to_string().contains("forced email intent failure"),
            "expected the intent trigger error, got {error}"
        ),
        Ok(_) => panic!("test_fail_email_intent trigger must reject the insert"),
    }

    let seed = db::testing::seed_pool();
    let notification_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE tenant_id = $1 AND dedupe_key = $2",
    )
    .bind(tenant_id)
    .bind(dedupe_key)
    .fetch_one(&seed)
    .await
    .unwrap();
    let delivery_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_deliveries WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(notification_count, 0);
    assert_eq!(delivery_count, 0);
    cleanup(tenant_id, &members).await;
}

#[tokio::test]
async fn delivery_intents_are_isolated_by_tenant_unit_of_work() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_a, members_a) = seed_tenant_and_memberships(&pool, 1).await;
    let (tenant_b, members_b) = seed_tenant_and_memberships(&pool, 1).await;
    let conversation_id = seed_conversation(tenant_a).await;
    let req = request(
        tenant_a,
        &format!("email-intent-isolation-{}", Uuid::new_v4()),
        NotificationKind::AiResponseFailed,
        conversation_id,
    );
    queries::fan_out(&pool, &req, &[members_a[0].1])
        .await
        .unwrap();

    let mut uow_a = db::UnitOfWork::begin_for_tenant(&pool, tenant_a)
        .await
        .unwrap();
    let visible_a: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_deliveries WHERE tenant_id = $1",
    )
    .bind(tenant_a)
    .fetch_one(uow_a.conn())
    .await
    .unwrap();
    assert_eq!(visible_a, 1);
    drop(uow_a);

    let mut uow_b = db::UnitOfWork::begin_for_tenant(&pool, tenant_b)
        .await
        .unwrap();
    let visible_b: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_deliveries WHERE tenant_id = $1",
    )
    .bind(tenant_a)
    .fetch_one(uow_b.conn())
    .await
    .unwrap();
    assert_eq!(visible_b, 0);
    drop(uow_b);
    cleanup(tenant_a, &members_a).await;
    cleanup(tenant_b, &members_b).await;
}

#[tokio::test]
async fn all_supported_notification_kinds_create_email_intents() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let kinds = [
        NotificationKind::EscalationNew,
        NotificationKind::ConversationAssigned,
        NotificationKind::AiResponseFailed,
        NotificationKind::ToolApprovalRequired,
    ];
    for kind in kinds {
        let conversation_id = seed_conversation(tenant_id).await;
        let req = request(
            tenant_id,
            &format!("email-intent-{}-{}", kind.as_str(), Uuid::new_v4()),
            kind,
            conversation_id,
        );
        let inserted = queries::fan_out(&pool, &req, &[members[0].1])
            .await
            .unwrap();
        assert_eq!(inserted.len(), 1);
    }

    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM notification_email_deliveries WHERE tenant_id = $1 ORDER BY kind",
    )
    .bind(tenant_id)
    .fetch_all(uow.conn())
    .await
    .unwrap();
    assert_eq!(
        kinds,
        vec![
            "ai.response_failed",
            "conversation.assigned",
            "escalation.new",
            "tool.approval_required"
        ]
    );
    drop(uow);
    cleanup(tenant_id, &members).await;
}

#[derive(Clone)]
struct CapturingSender {
    messages: std::sync::Arc<tokio::sync::Mutex<Vec<email::EmailMessage>>>,
    status: email::EmailDeliveryStatus,
}

impl CapturingSender {
    fn with_status(status: email::EmailDeliveryStatus) -> Self {
        Self {
            messages: std::sync::Arc::default(),
            status,
        }
    }

    async fn messages(&self) -> Vec<email::EmailMessage> {
        self.messages.lock().await.clone()
    }
}

#[async_trait::async_trait]
impl email::EmailSender for CapturingSender {
    fn is_configured(&self) -> bool {
        true
    }

    async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.messages.lock().await.push(message);
        self.status.clone()
    }
}

struct DeliveryFixture {
    tenant_id: Uuid,
    user_id: Uuid,
    address: String,
    membership_id: Uuid,
    notification_id: Uuid,
    delivery_id: Uuid,
    members: Vec<(Uuid, Uuid)>,
}

async fn create_delivery(
    pool: &PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
    dedupe_key: &str,
    kind: NotificationKind,
    title: &str,
    body: &str,
) -> (Uuid, Uuid) {
    let conversation_id = seed_conversation(tenant_id).await;
    let mut req = request(tenant_id, dedupe_key, kind, conversation_id);
    req.title = title.to_owned();
    req.body = Some(body.to_owned());
    let inserted = queries::fan_out(pool, &req, &[membership_id])
        .await
        .unwrap();
    assert_eq!(inserted.len(), 1);
    let notification_id = inserted[0].0;
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .unwrap();
    let delivery_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM notification_email_deliveries \
         WHERE tenant_id = $1 AND notification_id = $2",
    )
    .bind(tenant_id)
    .bind(notification_id)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    drop(uow);
    (notification_id, delivery_id)
}

async fn one_delivery_fixture(pool: &PgPool, suffix: &str) -> DeliveryFixture {
    let (tenant_id, members) = seed_tenant_and_memberships(pool, 1).await;
    let (notification_id, delivery_id) = create_delivery(
        pool,
        tenant_id,
        members[0].1,
        &format!("email-worker-{suffix}-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "Worker test title",
        "Worker test body",
    )
    .await;
    let address: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(members[0].0)
        .fetch_one(pool)
        .await
        .unwrap();
    DeliveryFixture {
        tenant_id,
        user_id: members[0].0,
        address,
        membership_id: members[0].1,
        notification_id,
        delivery_id,
        members,
    }
}

fn delivery_config() -> notifications::email_channel::infrastructure::worker::DeliveryConfig {
    notifications::email_channel::infrastructure::worker::DeliveryConfig {
        hourly_cap: 20,
        dashboard_base: "https://dashboard.example.test".to_owned(),
        unsubscribe_keys:
            notifications::email_channel::infrastructure::unsubscribe_token::TokenKeys::new(&[(
                "test-key".to_owned(),
                "test-only-unsubscribe-secret".to_owned(),
            )])
            .unwrap(),
        unsubscribe_ttl_days: 180,
    }
}

async fn claim_delivery(
    pool: &PgPool,
    delivery_id: Uuid,
) -> notifications::email_channel::infrastructure::worker::Claimed {
    let claimed = notifications::email_channel::infrastructure::worker::claim_batch(pool)
        .await
        .unwrap();
    claimed
        .into_iter()
        .find(|row| row.id == delivery_id && row.row_type == "delivery")
        .unwrap_or_else(|| panic!("delivery {delivery_id} was not claimed"))
}

async fn delivery_state(
    pool: &PgPool,
    tenant_id: Uuid,
    delivery_id: Uuid,
) -> (
    String,
    Option<String>,
    Option<chrono::DateTime<chrono::Utc>>,
    i32,
) {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .unwrap();
    let row = sqlx::query(
        "SELECT status, skip_reason, sent_at, attempts FROM notification_email_deliveries \
         WHERE id = $1 AND tenant_id = $2",
    )
    .bind(delivery_id)
    .bind(tenant_id)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    let result = (
        row.get("status"),
        row.get("skip_reason"),
        row.get("sent_at"),
        row.get("attempts"),
    );
    drop(uow);
    result
}

async fn delivery_available_at(
    pool: &PgPool,
    tenant_id: Uuid,
    delivery_id: Uuid,
) -> chrono::DateTime<chrono::Utc> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
        .await
        .unwrap();
    let available_at = sqlx::query_scalar(
        "SELECT available_at FROM notification_email_deliveries WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(delivery_id)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    drop(uow);
    available_at
}

async fn process_claimed(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &notifications::email_channel::infrastructure::worker::DeliveryConfig,
    now: chrono::DateTime<chrono::Utc>,
    claim: &notifications::email_channel::infrastructure::worker::Claimed,
) -> notifications::email_channel::infrastructure::worker::Outcome {
    notifications::email_channel::infrastructure::worker::process_delivery(
        pool,
        sender,
        cfg,
        now,
        claim.tenant_id,
        claim.id,
        claim.attempts,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn claimed_delivery_sends_once_with_unsubscribe_links_and_preserves_in_app_notification() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let fixture = one_delivery_fixture(&pool, "send").await;
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let cfg = delivery_config();
    let now = chrono::Utc::now();
    let claim = claim_delivery(&pool, fixture.delivery_id).await;
    assert_eq!(claim.tenant_id, fixture.tenant_id);
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, now, &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );

    let messages = sender.messages().await;
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    assert_eq!(message.to, fixture.address);
    let list_unsubscribe = message
        .extra_headers
        .iter()
        .find(|(name, _)| name == "List-Unsubscribe")
        .map(|(_, value)| value.as_str())
        .unwrap();
    assert!(list_unsubscribe.starts_with(
        "<https://dashboard.example.test/api/v1/notification-emails/unsubscribe?token="
    ));
    assert!(message.extra_headers.iter().any(|(name, value)| {
        name == "List-Unsubscribe-Post" && value == "List-Unsubscribe=One-Click"
    }));
    let mut read = db::UnitOfWork::begin_for_tenant(&pool, fixture.tenant_id)
        .await
        .unwrap();
    let subject_id: Uuid =
        sqlx::query_scalar("SELECT subject_id FROM notifications WHERE tenant_id = $1 AND id = $2")
            .bind(fixture.tenant_id)
            .bind(fixture.notification_id)
            .fetch_one(read.conn())
            .await
            .unwrap();
    drop(read);
    assert!(message.body_text.contains(&format!(
        "https://dashboard.example.test/tenant/conversations/{subject_id}"
    )));
    let token = list_unsubscribe
        .split("token=")
        .nth(1)
        .and_then(|value| value.strip_suffix('>'))
        .unwrap();
    let claims = notifications::email_channel::infrastructure::unsubscribe_token::verify(
        &cfg.unsubscribe_keys,
        token,
        now,
    )
    .unwrap();
    assert_eq!(claims.tenant_id, fixture.tenant_id);
    assert_eq!(claims.membership_id, fixture.membership_id);
    assert_eq!(
        claims.kind,
        notifications::email_channel::domain::kind::EmailKind::EscalationNew
    );
    let (status, _, sent_at, attempts) =
        delivery_state(&pool, fixture.tenant_id, fixture.delivery_id).await;
    assert_eq!(status, "sent");
    assert!(sent_at.is_some());
    assert_eq!(attempts, 1);
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, fixture.tenant_id)
        .await
        .unwrap();
    let notification = sqlx::query(
        "SELECT title, body, state FROM notifications WHERE tenant_id = $1 AND id = $2",
    )
    .bind(fixture.tenant_id)
    .bind(fixture.notification_id)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(notification.get::<String, _>("title"), "Worker test title");
    assert_eq!(
        notification.get::<Option<String>, _>("body").as_deref(),
        Some("Worker test body")
    );
    assert_eq!(notification.get::<String, _>("state"), "unread");
    drop(uow);

    assert!(
        notifications::email_channel::infrastructure::worker::claim_batch(&pool)
            .await
            .unwrap()
            .iter()
            .all(|row| row.id != fixture.delivery_id)
    );
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_delivery(
            &pool,
            &sender,
            &cfg,
            now,
            fixture.tenant_id,
            fixture.delivery_id,
            -1,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::NotClaimed
    );
    assert_eq!(sender.messages().await.len(), 1);
    cleanup(fixture.tenant_id, &fixture.members).await;
}

#[tokio::test]
async fn worker_skips_inactive_members_and_invalid_addresses() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let cfg = delivery_config();
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let inactive = one_delivery_fixture(&pool, "inactive").await;
    sqlx::query(
        "UPDATE tenant_memberships SET deleted_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(inactive.tenant_id)
    .bind(inactive.membership_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let claim = claim_delivery(&pool, inactive.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::MemberInactive
        )
    );
    assert_eq!(
        delivery_state(&pool, inactive.tenant_id, inactive.delivery_id)
            .await
            .0,
        "skipped"
    );
    cleanup(inactive.tenant_id, &inactive.members).await;

    let invalid = one_delivery_fixture(&pool, "invalid-address").await;
    sqlx::query("UPDATE users SET email = 'invalid@address' WHERE id = $1")
        .bind(invalid.user_id)
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    let claim = claim_delivery(&pool, invalid.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::AddressInvalid
        )
    );
    assert_eq!(
        delivery_state(&pool, invalid.tenant_id, invalid.delivery_id)
            .await
            .1
            .as_deref(),
        Some("address_invalid")
    );
    assert!(sender.messages().await.is_empty());
    cleanup(invalid.tenant_id, &invalid.members).await;
}

#[tokio::test]
async fn worker_obeys_member_and_tenant_preferences_and_digest_mode() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let membership_id = members[0].1;
    let (_off_notification, off_delivery) = create_delivery(
        &pool,
        tenant_id,
        membership_id,
        &format!("email-member-off-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "off",
        "off",
    )
    .await;
    let (_digest_notification, digest_delivery) = create_delivery(
        &pool,
        tenant_id,
        membership_id,
        &format!("email-digest-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        "digest",
        "digest",
    )
    .await;
    let (_default_notification, default_delivery) = create_delivery(
        &pool,
        tenant_id,
        membership_id,
        &format!("email-default-off-{}", Uuid::new_v4()),
        NotificationKind::ToolApprovalRequired,
        "default",
        "default",
    )
    .await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    sqlx::query("INSERT INTO notification_email_preferences (tenant_id, membership_id, kind, enabled, mode) VALUES ($1, $2, 'escalation.new', false, 'immediate'), ($1, $2, 'conversation.assigned', true, 'digest')")
        .bind(tenant_id).bind(membership_id).execute(uow.conn()).await.unwrap();
    sqlx::query("INSERT INTO notification_email_defaults (tenant_id, kind, enabled, mode) VALUES ($1, 'tool.approval_required', false, 'immediate')")
        .bind(tenant_id).execute(uow.conn()).await.unwrap();
    uow.commit().await.unwrap();

    let cfg = delivery_config();
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    for (delivery_id, expected) in [
        (
            off_delivery,
            notifications::email_channel::infrastructure::worker::Outcome::Skipped(
                notifications::email_channel::domain::decision::SkipReason::PreferenceOff,
            ),
        ),
        (
            digest_delivery,
            notifications::email_channel::infrastructure::worker::Outcome::Digested,
        ),
        (
            default_delivery,
            notifications::email_channel::infrastructure::worker::Outcome::Skipped(
                notifications::email_channel::domain::decision::SkipReason::PreferenceOff,
            ),
        ),
    ] {
        let claim = claims.iter().find(|claim| claim.id == delivery_id).unwrap();
        assert_eq!(
            process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), claim).await,
            expected
        );
    }
    assert_eq!(
        delivery_state(&pool, tenant_id, off_delivery)
            .await
            .1
            .as_deref(),
        Some("preference_off")
    );
    assert_eq!(
        delivery_state(&pool, tenant_id, digest_delivery).await.0,
        "digest_pending"
    );
    assert_eq!(
        delivery_state(&pool, tenant_id, default_delivery)
            .await
            .1
            .as_deref(),
        Some("preference_off")
    );
    assert!(sender.messages().await.is_empty());
    cleanup(tenant_id, &members).await;
}

#[tokio::test]
async fn worker_skips_open_suppressions_but_sends_after_suppression_is_lifted() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let cfg = delivery_config();
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let suppressed = one_delivery_fixture(&pool, "suppressed").await;
    sqlx::query("INSERT INTO notification_email_suppressions (tenant_id, membership_id, address, reason) VALUES ($1, $2, $3, 'permanent_failure')")
        .bind(suppressed.tenant_id).bind(suppressed.membership_id)
        .bind(&suppressed.address)
        .execute(&db::testing::seed_pool()).await.unwrap();
    let claim = claim_delivery(&pool, suppressed.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::AddressSuppressed
        )
    );
    cleanup(suppressed.tenant_id, &suppressed.members).await;

    let lifted = one_delivery_fixture(&pool, "suppression-lifted").await;
    sqlx::query("INSERT INTO notification_email_suppressions (tenant_id, membership_id, address, reason, lifted_at) VALUES ($1, $2, $3, 'permanent_failure', now())")
        .bind(lifted.tenant_id).bind(lifted.membership_id)
        .bind(&lifted.address)
        .execute(&db::testing::seed_pool()).await.unwrap();
    let claim = claim_delivery(&pool, lifted.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(sender.messages().await.len(), 1);
    cleanup(lifted.tenant_id, &lifted.members).await;
}

#[tokio::test]
async fn worker_skips_resolved_notifications() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let fixture = one_delivery_fixture(&pool, "resolved").await;
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, fixture.tenant_id)
        .await
        .unwrap();
    sqlx::query("UPDATE notifications SET state = 'resolved' WHERE tenant_id = $1 AND id = $2")
        .bind(fixture.tenant_id)
        .bind(fixture.notification_id)
        .execute(uow.conn())
        .await
        .unwrap();
    uow.commit().await.unwrap();
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let claim = claim_delivery(&pool, fixture.delivery_id).await;
    assert_eq!(
        process_claimed(
            &pool,
            &sender,
            &delivery_config(),
            chrono::Utc::now(),
            &claim
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::ItemResolved
        )
    );
    assert_eq!(sender.messages().await.len(), 0);
    cleanup(fixture.tenant_id, &fixture.members).await;
}

#[tokio::test]
async fn worker_retries_temporary_failures_and_fails_after_the_attempt_limit() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let cfg = delivery_config();
    let retry_fixture = one_delivery_fixture(&pool, "temporary-failure").await;
    let retry_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Failed(
        "sensitive address detail".to_owned(),
    ));
    let now = chrono::Utc::now();
    let claim = claim_delivery(&pool, retry_fixture.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &retry_sender, &cfg, now, &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Retried
    );
    let (status, _, _, attempts) =
        delivery_state(&pool, retry_fixture.tenant_id, retry_fixture.delivery_id).await;
    assert_eq!(status, "retry");
    assert!(
        delivery_available_at(&pool, retry_fixture.tenant_id, retry_fixture.delivery_id).await
            > now
    );
    assert_eq!(attempts, 1);
    let temporary_suppressions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_suppressions \
         WHERE tenant_id = $1 AND membership_id = $2 AND lifted_at IS NULL",
    )
    .bind(retry_fixture.tenant_id)
    .bind(retry_fixture.membership_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(temporary_suppressions, 0);
    cleanup(retry_fixture.tenant_id, &retry_fixture.members).await;

    let terminal = one_delivery_fixture(&pool, "terminal-failure").await;
    sqlx::query(
        "UPDATE notification_email_deliveries SET attempts = 4 WHERE tenant_id = $1 AND id = $2",
    )
    .bind(terminal.tenant_id)
    .bind(terminal.delivery_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let claim = claim_delivery(&pool, terminal.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &retry_sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    assert_eq!(
        delivery_state(&pool, terminal.tenant_id, terminal.delivery_id)
            .await
            .0,
        "failed"
    );
    cleanup(terminal.tenant_id, &terminal.members).await;

    let rejected = one_delivery_fixture(&pool, "permanent-rejection").await;
    let rejected_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Rejected(
        "private transport detail".to_owned(),
    ));
    let claim = claim_delivery(&pool, rejected.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &rejected_sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    assert_eq!(
        delivery_state(&pool, rejected.tenant_id, rejected.delivery_id)
            .await
            .0,
        "failed"
    );

    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, rejected.tenant_id)
        .await
        .unwrap();
    let suppression_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_email_suppressions \
         WHERE tenant_id=$1 AND membership_id=$2 AND address=$3::citext AND lifted_at IS NULL",
    )
    .bind(rejected.tenant_id)
    .bind(rejected.membership_id)
    .bind(&rejected.address)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(suppression_count, 1);
    let audit = sqlx::query(
        "SELECT actor_user_id, resource_type, details FROM audit_logs \
         WHERE tenant_id=$1 AND action='notification_email.suppressed' \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(rejected.tenant_id)
    .fetch_one(uow.conn())
    .await
    .unwrap();
    assert_eq!(audit.get::<Option<Uuid>, _>("actor_user_id"), None);
    assert_eq!(
        audit.get::<String, _>("resource_type"),
        "notification_email_suppression"
    );
    let details: serde_json::Value = audit.get("details");
    assert_eq!(details, serde_json::json!({"kind": "escalation.new"}));
    assert!(!details.to_string().contains(&rejected.address));
    drop(uow);

    let (_, next_delivery) = create_delivery(
        &pool,
        rejected.tenant_id,
        rejected.membership_id,
        &format!("after-rejection-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        "After rejection",
        "After rejection",
    )
    .await;
    let claim = claim_delivery(&pool, next_delivery).await;
    let skipped_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        process_claimed(&pool, &skipped_sender, &cfg, chrono::Utc::now(), &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::AddressSuppressed
        )
    );
    assert!(skipped_sender.messages().await.is_empty());
    cleanup(rejected.tenant_id, &rejected.members).await;
}

#[derive(Clone)]
struct BarrierRejectSender {
    barrier: std::sync::Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl email::EmailSender for BarrierRejectSender {
    fn is_configured(&self) -> bool {
        true
    }

    async fn send(&self, _message: email::EmailMessage) -> email::EmailDeliveryStatus {
        self.barrier.wait().await;
        email::EmailDeliveryStatus::Rejected("private provider detail".to_owned())
    }
}

#[tokio::test]
async fn simultaneous_rejections_insert_one_suppression_and_one_address_free_audit() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let fixture = one_delivery_fixture(&pool, "simultaneous-rejections").await;
    let (_, second_delivery) = create_delivery(
        &pool,
        fixture.tenant_id,
        fixture.membership_id,
        &format!("simultaneous-rejection-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        "Second rejection",
        "Second rejection",
    )
    .await;
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let first_claim = claims
        .iter()
        .find(|claim| claim.id == fixture.delivery_id)
        .unwrap();
    let second_claim = claims
        .iter()
        .find(|claim| claim.id == second_delivery)
        .unwrap();
    let sender = BarrierRejectSender {
        barrier: std::sync::Arc::new(tokio::sync::Barrier::new(2)),
    };
    let cfg = delivery_config();
    let first = process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), first_claim);
    let second = process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), second_claim);
    let (first, second) = tokio::join!(first, second);
    assert_eq!(
        first,
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    assert_eq!(
        second,
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, fixture.tenant_id)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_email_suppressions WHERE tenant_id=$1 AND membership_id=$2 AND address=$3::citext AND lifted_at IS NULL")
        .bind(fixture.tenant_id).bind(fixture.membership_id).bind(&fixture.address).fetch_one(uow.conn()).await.unwrap();
    let audits: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE tenant_id=$1 AND action='notification_email.suppressed' AND resource_type='notification_email_suppression'")
        .bind(fixture.tenant_id).fetch_one(uow.conn()).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(audits, 1);
    drop(uow);

    let seed = db::testing::seed_pool();
    let other_user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, display_name) VALUES ($1, 'Other Suppression Test') RETURNING id",
    )
    .bind(format!("other-suppression-{}@example.test", Uuid::new_v4()))
    .fetch_one(&seed)
    .await
    .unwrap();
    let other_membership: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,'agent') RETURNING id",
    )
    .bind(fixture.tenant_id)
    .bind(other_user)
    .fetch_one(&seed)
    .await
    .unwrap();
    let (_, other_delivery) = create_delivery(
        &pool,
        fixture.tenant_id,
        other_membership,
        &format!("other-member-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "Other member",
        "Other member",
    )
    .await;
    let other_claim = claim_delivery(&pool, other_delivery).await;
    let other_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        process_claimed(
            &pool,
            &other_sender,
            &delivery_config(),
            chrono::Utc::now(),
            &other_claim
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );

    let tenant_b: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (name, slug) VALUES ('Other suppression tenant', $1) RETURNING id",
    )
    .bind(format!(
        "other-suppression-tenant-{}",
        Uuid::new_v4().simple()
    ))
    .fetch_one(&seed)
    .await
    .unwrap();
    let tenant_b_membership: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,'agent') RETURNING id",
    )
    .bind(tenant_b)
    .bind(fixture.user_id)
    .fetch_one(&seed)
    .await
    .unwrap();
    let (_, tenant_b_delivery) = create_delivery(
        &pool,
        tenant_b,
        tenant_b_membership,
        &format!("other-tenant-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "Same address in another tenant",
        "Same address in another tenant",
    )
    .await;
    let tenant_b_claim = claim_delivery(&pool, tenant_b_delivery).await;
    let tenant_b_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        process_claimed(
            &pool,
            &tenant_b_sender,
            &delivery_config(),
            chrono::Utc::now(),
            &tenant_b_claim
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(tenant_b_sender.messages().await[0].to, fixture.address);

    sqlx::query("DELETE FROM notification_email_deliveries WHERE tenant_id=$1")
        .bind(tenant_b)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notifications WHERE tenant_id=$1")
        .bind(tenant_b)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tenant_memberships WHERE tenant_id=$1")
        .bind(tenant_b)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM conversations WHERE tenant_id=$1")
        .bind(tenant_b)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM customers WHERE tenant_id=$1")
        .bind(tenant_b)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tenants WHERE id=$1")
        .bind(tenant_b)
        .execute(&seed)
        .await
        .unwrap();
    cleanup(fixture.tenant_id, &fixture.members).await;
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(other_user)
        .execute(&seed)
        .await
        .unwrap();
}

#[tokio::test]
async fn worker_reclaims_an_expired_sending_lease_and_sends_once() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let fixture = one_delivery_fixture(&pool, "expired-lease").await;
    let first_claim = claim_delivery(&pool, fixture.delivery_id).await;
    assert_eq!(first_claim.id, fixture.delivery_id);
    sqlx::query("UPDATE notification_email_deliveries SET claimed_until = now() - interval '1 second' WHERE tenant_id = $1 AND id = $2")
        .bind(fixture.tenant_id).bind(fixture.delivery_id).execute(&db::testing::seed_pool()).await.unwrap();
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let second_claim = claim_delivery(&pool, fixture.delivery_id).await;
    assert_eq!(
        process_claimed(
            &pool,
            &sender,
            &delivery_config(),
            chrono::Utc::now(),
            &second_claim
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(
        delivery_state(&pool, fixture.tenant_id, fixture.delivery_id)
            .await
            .3,
        2
    );
    assert_eq!(sender.messages().await.len(), 1);
    cleanup(fixture.tenant_id, &fixture.members).await;
}

#[tokio::test]
async fn worker_folds_delivery_into_digest_at_the_hourly_cap() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let fixture = one_delivery_fixture(&pool, "hourly-cap").await;
    let now = chrono::Utc::now();
    let first = create_delivery(
        &pool,
        fixture.tenant_id,
        fixture.membership_id,
        &format!("email-cap-first-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        "sent one",
        "sent one",
    )
    .await;
    let second = create_delivery(
        &pool,
        fixture.tenant_id,
        fixture.membership_id,
        &format!("email-cap-second-{}", Uuid::new_v4()),
        NotificationKind::ToolApprovalRequired,
        "sent two",
        "sent two",
    )
    .await;
    let seed = db::testing::seed_pool();
    sqlx::query("UPDATE notification_email_deliveries SET status = 'sent', sent_at = $3 WHERE tenant_id = $1 AND id = ANY($2)")
        .bind(fixture.tenant_id).bind([first.1, second.1]).bind(now - chrono::Duration::minutes(10))
        .execute(&seed).await.unwrap();
    let mut cfg = delivery_config();
    cfg.hourly_cap = 2;
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let claim = claim_delivery(&pool, fixture.delivery_id).await;
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, now, &claim).await,
        notifications::email_channel::infrastructure::worker::Outcome::Digested
    );
    assert_eq!(
        delivery_state(&pool, fixture.tenant_id, fixture.delivery_id)
            .await
            .0,
        "digest_pending"
    );
    assert!(sender.messages().await.is_empty());
    cleanup(fixture.tenant_id, &fixture.members).await;
}

#[tokio::test]
async fn worker_keeps_tenant_content_separate_and_rejects_a_foreign_delivery_id() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let tenant_a = one_delivery_fixture(&pool, "tenant-a").await;
    let tenant_b = one_delivery_fixture(&pool, "tenant-b").await;
    for (fixture, title, body) in [
        (&tenant_a, "Tenant A secret title", "Tenant A secret body"),
        (&tenant_b, "Tenant B secret title", "Tenant B secret body"),
    ] {
        let mut uow = db::UnitOfWork::begin_for_tenant(&pool, fixture.tenant_id)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE notifications SET title = $3, body = $4 WHERE tenant_id = $1 AND id = $2",
        )
        .bind(fixture.tenant_id)
        .bind(fixture.notification_id)
        .bind(title)
        .bind(body)
        .execute(uow.conn())
        .await
        .unwrap();
        uow.commit().await.unwrap();
    }
    let cfg = delivery_config();
    let sender_a = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let claim_a = claims
        .iter()
        .find(|claim| claim.id == tenant_a.delivery_id)
        .unwrap();
    let claim_b = claims
        .iter()
        .find(|claim| claim.id == tenant_b.delivery_id)
        .unwrap();
    assert_eq!(
        process_claimed(&pool, &sender_a, &cfg, chrono::Utc::now(), claim_a).await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(
        notifications::email_channel::infrastructure::worker::process_delivery(
            &pool,
            &sender_a,
            &cfg,
            chrono::Utc::now(),
            tenant_a.tenant_id,
            tenant_b.delivery_id,
            -1,
        )
        .await
        .unwrap(),
        notifications::email_channel::infrastructure::worker::Outcome::NotClaimed
    );
    let sent = sender_a.messages().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, tenant_a.address);
    assert!(sent[0].body_text.contains("Tenant A secret title"));
    assert!(sent[0].body_text.contains("Tenant A secret body"));
    assert!(!sent[0].body_text.contains("Tenant B secret title"));
    assert!(!sent[0].body_text.contains("Tenant B secret body"));
    assert_eq!(
        delivery_state(&pool, tenant_b.tenant_id, tenant_b.delivery_id)
            .await
            .0,
        "sending"
    );
    let sender_b = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        process_claimed(&pool, &sender_b, &cfg, chrono::Utc::now(), claim_b).await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert!(sender_b.messages().await[0]
        .body_text
        .contains("Tenant B secret title"));
    cleanup(tenant_a.tenant_id, &tenant_a.members).await;
    cleanup(tenant_b.tenant_id, &tenant_b.members).await;
}

#[tokio::test]
async fn worker_concurrent_deliveries_reserve_no_more_than_the_hourly_cap() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let cfg = std::sync::Arc::new({
        let mut cfg = delivery_config();
        cfg.hourly_cap = 3;
        cfg
    });
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);

    for repeat in 0..3 {
        let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
        let mut deliveries = Vec::with_capacity(10);
        for index in 0..10 {
            let (_, delivery_id) = create_delivery(
                &pool,
                tenant_id,
                members[0].1,
                &format!("email-cap-concurrent-{repeat}-{index}-{}", Uuid::new_v4()),
                NotificationKind::EscalationNew,
                "Concurrent cap test",
                "Concurrent cap body",
            )
            .await;
            deliveries.push(delivery_id);
        }
        let claimed = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
            .await
            .unwrap();
        let claimed = claimed
            .into_iter()
            .filter(|claim| deliveries.contains(&claim.id) && claim.row_type == "delivery")
            .collect::<Vec<_>>();
        assert_eq!(claimed.len(), 10);
        let now = chrono::Utc::now();
        let handles = claimed.into_iter().map(|claim| {
            let pool = pool.clone();
            let sender = sender.clone();
            let cfg = cfg.clone();
            tokio::spawn(async move {
                notifications::email_channel::infrastructure::worker::process_delivery(
                    &pool,
                    &sender,
                    &cfg,
                    now,
                    claim.tenant_id,
                    claim.id,
                    claim.attempts,
                )
                .await
                .unwrap()
            })
        });
        let outcomes = futures::future::join_all(handles).await;
        assert_eq!(outcomes.len(), 10);

        let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
            .await
            .unwrap();
        let (sent, digest_pending): (i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE status = 'sent'), \
                    count(*) FILTER (WHERE status = 'digest_pending') \
             FROM notification_email_deliveries WHERE tenant_id = $1 AND id = ANY($2)",
        )
        .bind(tenant_id)
        .bind(&deliveries)
        .fetch_one(uow.conn())
        .await
        .unwrap();
        drop(uow);
        assert_eq!(sent, 3, "repeat {repeat}");
        assert_eq!(digest_pending, 7, "repeat {repeat}");
        assert_eq!(sender.messages().await.len(), ((repeat + 1) * 3) as usize);
        cleanup(tenant_id, &members).await;
    }
}

#[tokio::test]
async fn hourly_cap_is_independent_per_member_and_tenant() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let (tenant_a, members_a) = seed_tenant_and_memberships(&pool, 2).await;
    let (tenant_b, members_b) = seed_tenant_and_memberships(&pool, 1).await;
    let seed = db::testing::seed_pool();
    sqlx::query("UPDATE tenant_memberships SET user_id = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_b)
        .bind(members_b[0].1)
        .bind(members_a[0].0)
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(members_b[0].0)
        .execute(&seed)
        .await
        .unwrap();

    let (_, first_member_delivery) = create_delivery(
        &pool,
        tenant_a,
        members_a[0].1,
        &format!("email-cap-member-one-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "member one",
        "member one",
    )
    .await;
    let (_, second_member_delivery) = create_delivery(
        &pool,
        tenant_a,
        members_a[1].1,
        &format!("email-cap-member-two-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "member two",
        "member two",
    )
    .await;
    let (_, other_tenant_delivery) = create_delivery(
        &pool,
        tenant_b,
        members_b[0].1,
        &format!("email-cap-other-tenant-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
        "other tenant",
        "other tenant",
    )
    .await;
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let claimed_by_id = |id| claims.iter().find(|claim| claim.id == id).unwrap();
    let mut cfg = delivery_config();
    cfg.hourly_cap = 1;
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    for id in [
        first_member_delivery,
        second_member_delivery,
        other_tenant_delivery,
    ] {
        let claim = claimed_by_id(id);
        assert_eq!(
            process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), claim).await,
            notifications::email_channel::infrastructure::worker::Outcome::Sent
        );
    }
    assert_eq!(sender.messages().await.len(), 3);
    assert_eq!(
        delivery_state(&pool, tenant_a, first_member_delivery)
            .await
            .0,
        "sent"
    );
    assert_eq!(
        delivery_state(&pool, tenant_a, second_member_delivery)
            .await
            .0,
        "sent"
    );
    assert_eq!(
        delivery_state(&pool, tenant_b, other_tenant_delivery)
            .await
            .0,
        "sent"
    );
    cleanup(tenant_b, &members_b).await;
    cleanup(tenant_a, &members_a).await;
}

#[tokio::test]
async fn temporary_failures_release_the_cap_but_rejections_suppress_the_address() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let cfg = {
        let mut cfg = delivery_config();
        cfg.hourly_cap = 1;
        cfg
    };
    let temporary = one_delivery_fixture(&pool, "cap-failed-release").await;
    let (_, after_temporary_id) = create_delivery(
        &pool,
        temporary.tenant_id,
        temporary.membership_id,
        &format!("email-after-temporary-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        "after temporary failure",
        "after temporary failure",
    )
    .await;
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let temporary_claim = claims
        .iter()
        .find(|claim| claim.id == temporary.delivery_id)
        .unwrap();
    let after_temporary_claim = claims
        .iter()
        .find(|claim| claim.id == after_temporary_id)
        .unwrap();
    let fail_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Failed(
        "temporary failure".to_owned(),
    ));
    assert_eq!(
        process_claimed(
            &pool,
            &fail_sender,
            &cfg,
            chrono::Utc::now(),
            temporary_claim,
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Retried
    );
    let (status, _, sent_at, _) =
        delivery_state(&pool, temporary.tenant_id, temporary.delivery_id).await;
    assert_eq!(status, "retry");
    assert_eq!(sent_at, None);
    let sent_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    assert_eq!(
        process_claimed(
            &pool,
            &sent_sender,
            &cfg,
            chrono::Utc::now(),
            after_temporary_claim,
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    assert_eq!(sent_sender.messages().await.len(), 1);
    cleanup(temporary.tenant_id, &temporary.members).await;

    let permanent = one_delivery_fixture(&pool, "cap-rejected-release").await;
    let (_, after_rejected_id) = create_delivery(
        &pool,
        permanent.tenant_id,
        permanent.membership_id,
        &format!("email-after-rejected-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
        "after permanent rejection",
        "after permanent rejection",
    )
    .await;
    let claims = notifications::email_channel::infrastructure::worker::claim_batch(&pool)
        .await
        .unwrap();
    let rejected_claim = claims
        .iter()
        .find(|claim| claim.id == permanent.delivery_id)
        .unwrap();
    let after_rejected_claim = claims
        .iter()
        .find(|claim| claim.id == after_rejected_id)
        .unwrap();
    let reject_sender = CapturingSender::with_status(email::EmailDeliveryStatus::Rejected(
        "permanent failure".to_owned(),
    ));
    assert_eq!(
        process_claimed(
            &pool,
            &reject_sender,
            &cfg,
            chrono::Utc::now(),
            rejected_claim,
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Failed
    );
    let (status, _, sent_at, _) =
        delivery_state(&pool, permanent.tenant_id, permanent.delivery_id).await;
    assert_eq!(status, "failed");
    assert_eq!(sent_at, None);
    assert_eq!(
        process_claimed(
            &pool,
            &sent_sender,
            &cfg,
            chrono::Utc::now(),
            after_rejected_claim,
        )
        .await,
        notifications::email_channel::infrastructure::worker::Outcome::Skipped(
            notifications::email_channel::domain::decision::SkipReason::AddressSuppressed
        )
    );
    assert_eq!(sent_sender.messages().await.len(), 1);
    cleanup(permanent.tenant_id, &permanent.members).await;
}

#[tokio::test]
async fn reclaimed_delivery_excludes_its_existing_reservation_from_the_cap() {
    let _guard = EMAIL_TEST_LOCK.lock().await;
    let Some(pool) = pool().await else {
        return;
    };
    let _db_guard = database_test_lock(&pool).await;
    let fixture = one_delivery_fixture(&pool, "reserved-reclaim").await;
    let initial_claim = claim_delivery(&pool, fixture.delivery_id).await;
    assert_eq!(initial_claim.id, fixture.delivery_id);
    sqlx::query(
        "UPDATE notification_email_deliveries \
         SET sent_at = now(), claimed_until = now() - interval '1 second' \
         WHERE tenant_id = $1 AND id = $2 AND status = 'sending'",
    )
    .bind(fixture.tenant_id)
    .bind(fixture.delivery_id)
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let reclaimed = claim_delivery(&pool, fixture.delivery_id).await;
    let sender = CapturingSender::with_status(email::EmailDeliveryStatus::Sent);
    let mut cfg = delivery_config();
    cfg.hourly_cap = 1;
    assert_eq!(
        process_claimed(&pool, &sender, &cfg, chrono::Utc::now(), &reclaimed).await,
        notifications::email_channel::infrastructure::worker::Outcome::Sent
    );
    let (status, _, sent_at, attempts) =
        delivery_state(&pool, fixture.tenant_id, fixture.delivery_id).await;
    assert_eq!(status, "sent");
    assert!(sent_at.is_some());
    assert_eq!(attempts, 2);
    assert_eq!(sender.messages().await.len(), 1);
    cleanup(fixture.tenant_id, &fixture.members).await;
}
