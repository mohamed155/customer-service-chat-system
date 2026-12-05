#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use notifications::{
    emit::NotificationRequest,
    model::{NotificationKind, SubjectType},
    queries,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

static MIGRATIONS: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

async fn pool() -> PgPool {
    assert_eq!(
        std::env::var("REQUIRE_DB_TESTS").as_deref(),
        Ok("1"),
        "notification email intent tests require real PostgreSQL"
    );
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be configured");
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(10));
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .expect("test database must be reachable");
    MIGRATIONS
        .get_or_init(|| async { db::testing::migrate().await })
        .await;
    pool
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

fn request(tenant_id: Uuid, dedupe_key: &str, kind: NotificationKind) -> NotificationRequest {
    NotificationRequest {
        tenant_id,
        kind,
        subject_type: SubjectType::Conversation,
        subject_id: Uuid::new_v4(),
        actor_membership_id: None,
        target_membership_id: None,
        dedupe_key: dedupe_key.to_owned(),
        title: "A customer needs help".to_owned(),
        body: Some("Please review the conversation".to_owned()),
    }
}

async fn cleanup(tenant_id: Uuid, members: &[(Uuid, Uuid)]) {
    let seed = db::testing::seed_pool();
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
async fn new_notifications_create_pending_delivery_intents_without_changing_in_app_rows() {
    let pool = pool().await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 2).await;
    let recipients = members
        .iter()
        .map(|(_, membership_id)| *membership_id)
        .collect::<Vec<_>>();
    let req = request(
        tenant_id,
        &format!("email-intent-two-{}", Uuid::new_v4()),
        NotificationKind::EscalationNew,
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
    let pool = pool().await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let req = request(
        tenant_id,
        &format!("email-intent-replay-{}", Uuid::new_v4()),
        NotificationKind::ConversationAssigned,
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
    let pool = pool().await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let dedupe_key = "force-email-intent-failure";
    let req = request(tenant_id, dedupe_key, NotificationKind::EscalationNew);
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
    assert!(result.is_err());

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
    let pool = pool().await;
    let (tenant_a, members_a) = seed_tenant_and_memberships(&pool, 1).await;
    let (tenant_b, members_b) = seed_tenant_and_memberships(&pool, 1).await;
    let req = request(
        tenant_a,
        &format!("email-intent-isolation-{}", Uuid::new_v4()),
        NotificationKind::AiResponseFailed,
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
    let pool = pool().await;
    let (tenant_id, members) = seed_tenant_and_memberships(&pool, 1).await;
    let kinds = [
        NotificationKind::EscalationNew,
        NotificationKind::ConversationAssigned,
        NotificationKind::AiResponseFailed,
        NotificationKind::ToolApprovalRequired,
    ];
    for kind in kinds {
        let req = request(
            tenant_id,
            &format!("email-intent-{}-{}", kind.as_str(), Uuid::new_v4()),
            kind,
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
