#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

type UsageScrubRow = (
    Option<String>,
    Option<serde_json::Value>,
    Option<String>,
    Option<i32>,
    Option<i32>,
);

async fn pool() -> Option<PgPool> {
    let required = std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1");
    let Ok(url) = std::env::var("DATABASE_URL") else {
        assert!(!required, "DATABASE_URL is required");
        return None;
    };
    let pool = db::lazy_pool(&url, 6, Duration::from_secs(5));
    if let Err(error) = sqlx::query("SELECT 1").execute(&pool).await {
        assert!(!required, "{error}");
        return None;
    }
    db::testing::migrate().await;
    Some(pool)
}

async fn tenant(pool: &PgPool, prefix: &str) -> (Uuid, Uuid, Uuid) {
    let id = db::testing::insert_tenant(
        pool,
        prefix,
        &format!("retention-{}", Uuid::now_v7().simple()),
    )
    .await;
    let user = Uuid::now_v7();
    let member = db::testing::seed_pool();
    sqlx::query("INSERT INTO users (id, email, display_name) VALUES ($1, $2, 'Retention owner')")
        .bind(user)
        .bind(format!("{}@retention.test", Uuid::now_v7().simple()))
        .execute(&member)
        .await
        .unwrap();
    let membership: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, 'owner') RETURNING id",
    )
    .bind(id)
    .bind(user)
    .fetch_one(&member)
    .await
    .unwrap();
    (id, user, membership)
}

async fn seed_customer(tenant: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, $2) RETURNING id",
    )
    .bind(tenant)
    .bind(name)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_conversation(tenant: Uuid, customer: Uuid, status: &str, old: bool) -> Uuid {
    let owner = db::testing::seed_pool();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status,
            last_activity_at, closed_at)
         VALUES ($1, $2, 'web_chat', $3,
            CASE WHEN $4 THEN now() - interval '60 days' ELSE now() END,
            CASE WHEN $4 AND $3 IN ('resolved','closed') THEN now() - interval '60 days' END)
         RETURNING id",
    )
    .bind(tenant)
    .bind(customer)
    .bind(status)
    .bind(old)
    .fetch_one(&owner)
    .await
    .unwrap();
    if old && matches!(status, "resolved" | "closed") {
        sqlx::query(
            "UPDATE conversations SET closed_at = now() - interval '60 days',
                last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(id)
        .execute(&owner)
        .await
        .unwrap();
    }
    id
}

async fn seed_message(tenant: Uuid, conversation: Uuid, status: &str, body: &str) -> Uuid {
    let owner = db::testing::seed_pool();
    sqlx::query("UPDATE conversations SET status = 'open' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(conversation)
        .execute(&owner)
        .await
        .unwrap();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body)
         VALUES ($1, $2, 'customer', $3) RETURNING id",
    )
    .bind(tenant)
    .bind(conversation)
    .bind(body)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET status = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(conversation)
        .bind(status)
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(&owner)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn closed_at_backfill_as_app_owner_bypasses_rls_without_firing_user_triggers() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-backfill").await;
    let customer = seed_customer(tenant_id, "backfill customer").await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let conversation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status)
         VALUES ($1, $2, 'web_chat', 'closed') RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET closed_at = NULL WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(conversation_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let updated_before: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM conversations WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(conversation_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();

    db::testing::become_owner(&mut tx).await;
    sqlx::query("ALTER TABLE conversations NO FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE conversations DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = updated_at
         WHERE tenant_id = $1 AND id = $2 AND status IN ('resolved', 'closed') AND closed_at IS NULL",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE conversations ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE conversations FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    let (closed_at, updated_after): (Option<chrono::DateTime<Utc>>, chrono::DateTime<Utc>) =
        sqlx::query_as(
            "SELECT closed_at, updated_at FROM conversations WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(closed_at, Some(updated_before));
    assert_eq!(updated_after, updated_before);
}

#[tokio::test]
async fn policy_defaults_delays_tightening_and_rejects_unavailable_categories() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, actor, _) = tenant(&pool, "retention-policy").await;
    let initial = retention::application::policy::get_policy(&pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(initial.available_categories.len(), 1);
    assert!(!initial.policies[0].enabled);
    assert!(initial.policies[0].period_days.is_none());

    let scheduled = retention::application::policy::replace_policy(
        &pool,
        tenant_id,
        actor,
        retention::application::policy::ReplacePolicyRequest {
            policies: vec![retention::application::policy::PolicyInput {
                category: "conversations_messages".into(),
                enabled: true,
                period_days: Some(30),
            }],
        },
    )
    .await
    .unwrap();
    let effective = scheduled.policies[0].effective_at.unwrap();
    assert!(effective >= Utc::now() + chrono::Duration::hours(23));
    assert!(scheduled.policies[0].pending_change.is_some());
    assert!(!scheduled.policies[0].enabled);

    let change_id = scheduled.policies[0].pending_change.unwrap();
    retention::application::policy::cancel_pending(&pool, tenant_id, actor, change_id)
        .await
        .unwrap();
    let unavailable = retention::application::policy::replace_policy(
        &pool,
        tenant_id,
        actor,
        retention::application::policy::ReplacePolicyRequest {
            policies: vec![retention::application::policy::PolicyInput {
                category: "attachments".into(),
                enabled: true,
                period_days: Some(30),
            }],
        },
    )
    .await;
    assert!(matches!(
        unavailable,
        Err(retention::application::policy::ReplaceError::UnavailableCategory)
    ));
    let invalid = retention::application::policy::replace_policy(
        &pool,
        tenant_id,
        actor,
        retention::application::policy::ReplacePolicyRequest {
            policies: vec![retention::application::policy::PolicyInput {
                category: "conversations_messages".into(),
                enabled: true,
                period_days: Some(29),
            }],
        },
    )
    .await;
    assert!(matches!(
        invalid,
        Err(retention::application::policy::ReplaceError::InvalidPeriod)
    ));

    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE tenant_id = $1 AND action LIKE 'tenant.retention_%'",
    )
    .bind(tenant_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(events, 2, "schedule and cancellation are both audited");
}

#[tokio::test]
async fn worker_scrubs_only_eligible_content_and_preserves_analytics_and_attachments() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _actor, membership) = tenant(&pool, "retention-worker").await;
    let owner = db::testing::seed_pool();
    let eligible_customer = seed_customer(tenant_id, "eligible customer").await;
    let eligible = seed_conversation(tenant_id, eligible_customer, "resolved", true).await;
    let direct_closed_customer = seed_customer(tenant_id, "directly closed customer").await;
    let direct_closed: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, last_activity_at)
         VALUES ($1, $2, 'web_chat', 'closed', now() - interval '60 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(direct_closed_customer)
    .fetch_one(&owner)
    .await
    .unwrap();
    let direct_closed_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT closed_at FROM conversations WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(direct_closed)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert!(
        direct_closed_at.is_some(),
        "direct closed inserts need an anchor"
    );
    let open_customer = seed_customer(tenant_id, "open customer").await;
    let open = seed_conversation(tenant_id, open_customer, "open", true).await;
    let pending_customer = seed_customer(tenant_id, "pending customer").await;
    let pending = seed_conversation(tenant_id, pending_customer, "pending", true).await;
    let recent_customer = seed_customer(tenant_id, "recent customer").await;
    let recent = seed_conversation(tenant_id, recent_customer, "closed", false).await;
    let held_customer = seed_customer(tenant_id, "held customer").await;
    let held = seed_conversation(tenant_id, held_customer, "closed", true).await;
    sqlx::query(
        "UPDATE conversations SET legal_hold_at = now(), legal_hold_by_membership_id = $3
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(held)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    let already_processed_customer = seed_customer(tenant_id, "processed customer").await;
    let processed =
        seed_conversation(tenant_id, already_processed_customer, "resolved", true).await;
    sqlx::query(
        "UPDATE conversations SET content_expired_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(processed)
    .execute(&owner)
    .await
    .unwrap();

    let message = seed_message(tenant_id, eligible, "resolved", "private message").await;
    sqlx::query(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body, sender_membership_id)
         VALUES ($1, $2, 'reply', 'private staff reply', $3)",
    )
    .bind(tenant_id)
    .bind(eligible)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    let late_feedback_customer = seed_customer(tenant_id, "late feedback customer").await;
    let late_feedback_conversation =
        seed_conversation(tenant_id, late_feedback_customer, "closed", true).await;
    let usage_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id, provider, model, input_tokens, output_tokens, status, streamed, latency_ms,
             request_id, request_content, response_content)
         VALUES ($1, 'openai', 'test-model', 17, 9, 'success', false, 25,
            'private-request-id', '{\"prompt\":\"private customer text\"}', 'private answer')
         RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let generation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id, conversation_id, trigger_message_id, usage_record_id, outcome, latency_ms, request_id)
         VALUES ($1, $2, $3, $4, 'success', 25, 'private-generation-request') RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible)
    .bind(message)
    .bind(usage_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let escalation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO escalations (tenant_id, conversation_id, reason, status)
         VALUES ($1, $2, 'private escalation reason', 'queued') RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO notifications
            (tenant_id, recipient_membership_id, kind, title, body, subject_type, subject_id, dedupe_key)
         VALUES ($1, $2, 'escalation.new', 'private escalation title', 'private escalation body',
            'escalation', $3, 'private-escalation-dedupe')",
    )
    .bind(tenant_id)
    .bind(membership)
    .bind(escalation_id)
    .execute(&owner)
    .await
    .unwrap();
    let notification_event = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at)
         VALUES ($1, 'notification', $2, $3, 'notification.requested', '{\"body\":\"private escalation body\"}', now())",
    )
    .bind(notification_event)
    .bind(escalation_id.to_string())
    .bind(tenant_id.to_string())
    .execute(&owner)
    .await
    .unwrap();
    let pending_event = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at)
         VALUES ($1, 'message', $2, $3, 'conversation.customer_message', '{\"body\":\"secret\"}', now())",
    )
    .bind(pending_event)
    .bind(message.to_string())
    .bind(tenant_id.to_string())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO message_citations (tenant_id, message_id, knowledge_item_id, item_title, passage_text, relevance_score, ordinal)
         VALUES ($1, $2, $3, 'private title', 'private passage', 0.9, 0)",
    )
    .bind(tenant_id)
    .bind(message)
    .bind(Uuid::now_v7())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO conversation_feedback (tenant_id, conversation_id, channel, rating, comment)
         VALUES ($1, $2, 'web_chat', 5, 'private feedback')",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO whatsapp_message_meta (tenant_id, message_id, conversation_id, direction, wamid, failure_reason)
         VALUES ($1, $2, $3, 'inbound', 'private-provider-id', 'private failure')",
    )
    .bind(tenant_id)
    .bind(message)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    let attachment_id = Uuid::now_v7();
    let attachment_key = format!("whatsapp-media/{tenant_id}/{attachment_id}");
    sqlx::query(
        "INSERT INTO message_attachments (id, tenant_id, message_id, kind, status, storage_key, mime_type, file_name)
         VALUES ($1, $2, $3, 'document', 'stored', $4, 'text/plain', 'private-name.txt')",
    )
    .bind(attachment_id)
    .bind(tenant_id)
    .bind(message)
    .bind(&attachment_key)
    .execute(&owner)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    let from = Utc::now() - chrono::Duration::days(1);
    let to = Utc::now() + chrono::Duration::days(1);
    let today = Utc::now().date_naive();
    let aggregate_snapshot = || async {
        let counts = analytics::queries::conversation_counts(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let first =
            analytics::queries::avg_first_response_seconds(&pool, tenant_id, from, to, None)
                .await
                .unwrap();
        let response = analytics::queries::avg_response_seconds(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let satisfaction = analytics::queries::satisfaction(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let tokens = analytics::queries::token_totals(&pool, tenant_id, from, to)
            .await
            .unwrap();
        let channels = analytics::queries::channel_breakdown(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let web_tokens =
            analytics::queries::token_totals_for_channel(&pool, tenant_id, from, to, "web_chat")
                .await
                .unwrap();
        let series =
            analytics::queries::daily_series(&pool, tenant_id, today, today, from, to, None)
                .await
                .unwrap();
        let sla = escalations::sla::breach_rate_periods(&pool, tenant_id, today, today)
            .await
            .unwrap();
        let billing_conversations =
            billing::queries::conversation_usage(&pool, tenant_id, from, to)
                .await
                .unwrap();
        let billing_tokens = billing::queries::token_usage(&pool, tenant_id, from, to)
            .await
            .unwrap();
        format!("{counts:?}|{first:?}|{response:?}|{satisfaction:?}|{tokens:?}|{channels:?}|{web_tokens:?}|{series:?}|{sla:?}|{billing_conversations:?}|{billing_tokens:?}")
    };
    let before = aggregate_snapshot().await;
    let first_response_before =
        analytics::queries::avg_first_response_seconds(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
    let response_before =
        analytics::queries::avg_response_seconds(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
    assert!(first_response_before.is_some());
    assert!(response_before.is_some());
    let notification_scrubber = server::retention_ports::NotificationPort;
    assert!(retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &notification_scrubber,
    )
    .await
    .unwrap());
    let after = aggregate_snapshot().await;
    assert_eq!(
        before, after,
        "conversation content retention must preserve aggregate analytics"
    );

    let late_feedback = feedback::queries::insert_feedback(
        &pool,
        tenant_id,
        late_feedback_conversation,
        Some(Uuid::now_v7()),
        "web_chat",
        None,
        None,
        5,
        Some("late customer comment"),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(late_feedback.comment.is_none());
    assert!(late_feedback.widget_session_id.is_none());

    let late_notification = notifications::emit::NotificationRequest {
        tenant_id,
        kind: notifications::model::NotificationKind::AiResponseFailed,
        subject_type: notifications::model::SubjectType::Conversation,
        subject_id: eligible,
        actor_membership_id: None,
        target_membership_id: None,
        dedupe_key: format!("late-after-retention-{}", Uuid::now_v7()),
        title: "Copied private customer text".into(),
        body: Some("Copied private customer details".into()),
    };
    let inserted_late = notifications::queries::fan_out(&pool, &late_notification, &[membership])
        .await
        .unwrap();
    let late_notification_text: (String, Option<String>) =
        sqlx::query_as("SELECT title, body FROM notifications WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(inserted_late[0].0)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(late_notification_text.0, "Conversation update");
    assert!(late_notification_text.1.is_none());

    let message_body: String =
        sqlx::query_scalar("SELECT body FROM messages WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(message)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(message_body, "[retained content expired]");
    let (usage_request_id, request_content, response_content, input_tokens, output_tokens):
        UsageScrubRow = sqlx::query_as(
        "SELECT request_id, request_content, response_content, input_tokens, output_tokens
         FROM ai_usage_records WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(usage_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(usage_request_id.is_none() && request_content.is_none() && response_content.is_none());
    assert_eq!((input_tokens, output_tokens), (Some(17), Some(9)));
    let generation_request_id: Option<String> = sqlx::query_scalar(
        "SELECT request_id FROM ai_generations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(generation_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(generation_request_id.is_none());
    let (event_type, dead_lettered_at, event_payload): (
        String,
        Option<chrono::DateTime<Utc>>,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT event_type, dead_lettered_at, payload FROM outbox_events WHERE id = $1",
    )
    .bind(pending_event)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(event_type, "retention.expired");
    assert!(
        dead_lettered_at.is_none(),
        "retention must not create false dead letters"
    );
    assert_eq!(event_payload, serde_json::json!({}));
    let (notification_title, notification_body, notification_dedupe): (
        String,
        Option<String>,
        String,
    ) = sqlx::query_as(
        "SELECT title, body, dedupe_key FROM notifications WHERE tenant_id = $1 AND subject_id = $2",
    )
    .bind(tenant_id)
    .bind(escalation_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(notification_title, "Conversation update");
    assert!(notification_body.is_none());
    assert!(notification_dedupe.starts_with("retention-expired-"));
    let (notification_event_type, notification_event_dead_letter): (
        String,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as("SELECT event_type, dead_lettered_at FROM outbox_events WHERE id = $1")
        .bind(notification_event)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(notification_event_type, "retention.expired");
    assert!(notification_event_dead_letter.is_none());
    let citation_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM message_citations WHERE tenant_id = $1 AND message_id = $2",
    )
    .bind(tenant_id)
    .bind(message)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(citation_count, 0);
    let (marker, status): (Option<chrono::DateTime<Utc>>, String) = sqlx::query_as(
        "SELECT content_expired_at, status FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(marker.is_some());
    assert_eq!(status, "resolved");
    let feedback_comment: Option<String> = sqlx::query_scalar(
        "SELECT comment FROM conversation_feedback WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(feedback_comment.is_none());
    let (wamid, failure): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT wamid, failure_reason FROM whatsapp_message_meta WHERE tenant_id = $1 AND message_id = $2",
    ).bind(tenant_id).bind(message).fetch_one(&owner).await.unwrap();
    assert!(wamid.is_none() && failure.is_none());
    let (storage_key, file_name): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT storage_key, file_name FROM message_attachments WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(storage_key.as_deref(), Some(attachment_key.as_str()));
    assert_eq!(file_name.as_deref(), Some("private-name.txt"));
    for (conversation, expected) in [
        (open, "open"),
        (pending, "pending"),
        (recent, "closed"),
        (held, "closed"),
        (processed, "resolved"),
    ] {
        let (status, marker): (String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
            "SELECT status, content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(conversation)
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(status, expected);
        if conversation == processed {
            assert!(marker.is_some());
        } else {
            assert!(marker.is_none());
        }
    }
    assert!(!retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &notification_scrubber,
    )
    .await
    .unwrap());
    let repeat_marker: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        repeat_marker, marker,
        "a second batch must not reprocess content"
    );
    let outcome_count: i64 = sqlx::query_scalar("SELECT count(*) FROM retention_batch_outcomes WHERE tenant_id = $1 AND status = 'completed'")
        .bind(tenant_id).fetch_one(&owner).await.unwrap();
    assert_eq!(outcome_count, 1);
    let run_page = retention::application::policy::list_runs(&pool, tenant_id, None, 20)
        .await
        .unwrap();
    assert_eq!(run_page.items.len(), 1);

    let activity_before_append: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT last_activity_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body)
         VALUES ($1, $2, 'customer', 'late message refreshes retention age')",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(tenant_work.conn())
    .await
    .expect("tenant-scoped message insert and trigger update should pass RLS");
    tenant_work.commit().await.unwrap();
    let (refreshed_marker, refreshed_activity): (
        Option<chrono::DateTime<Utc>>,
        chrono::DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT content_expired_at, last_activity_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(refreshed_marker.is_none());
    assert!(refreshed_activity > activity_before_append);
    assert!(refreshed_activity > Utc::now() - chrono::Duration::minutes(1));

    sqlx::query("UPDATE conversations SET status = 'open' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(eligible)
        .execute(&owner)
        .await
        .unwrap();
    let (reopened_marker, closed_at, activity): (
        Option<chrono::DateTime<Utc>>,
        Option<chrono::DateTime<Utc>>,
        chrono::DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT content_expired_at, closed_at, last_activity_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(reopened_marker.is_none() && closed_at.is_none());
    assert!(activity > Utc::now() - chrono::Duration::minutes(1));

    let (other_tenant, _, _) = tenant(&pool, "retention-other").await;
    let mut other = db::UnitOfWork::begin_for_tenant(&pool, other_tenant)
        .await
        .unwrap();
    let invisible: i64 =
        sqlx::query_scalar("SELECT count(*) FROM retention_batch_outcomes WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(other.conn())
            .await
            .unwrap();
    assert_eq!(invisible, 0);
    let invisible_policy: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tenant_retention_policies WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(other.conn())
            .await
            .unwrap();
    assert_eq!(invisible_policy, 0);
}

#[tokio::test]
async fn worker_records_one_conversation_failure_and_continues_the_batch() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-failures").await;
    let owner = db::testing::seed_pool();
    let customer_a = seed_customer(tenant_id, "failure customer").await;
    let failed = seed_conversation(tenant_id, customer_a, "closed", true).await;
    let customer_b = seed_customer(tenant_id, "success customer").await;
    let good = seed_conversation(tenant_id, customer_b, "closed", true).await;
    let failed_message = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO messages (id, tenant_id, conversation_id, kind, body)
         VALUES ($1, $2, $3, 'customer', 'retention fail sentinel')",
    )
    .bind(failed_message)
    .bind(tenant_id)
    .bind(failed)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(failed)
    .execute(&owner)
    .await
    .unwrap();
    let good_message = seed_message(tenant_id, good, "closed", "good body is scrubbed").await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    let mut setup = db::testing::owner_tx().await;
    sqlx::query("ALTER TABLE messages DROP CONSTRAINT IF EXISTS retention_test_fail_message_scrub")
        .execute(&mut *setup)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE messages ADD CONSTRAINT retention_test_fail_message_scrub
         CHECK (id <> '{failed_message}' OR body <> '[retained content expired]') NOT VALID"
    )))
    .execute(&mut *setup)
    .await
    .unwrap();
    setup.commit().await.unwrap();
    assert!(retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &server::retention_ports::NotificationPort,
    )
    .await
    .unwrap());
    let (failed_body, good_body): (String, String) = sqlx::query_as(
        "SELECT
            (SELECT body FROM messages WHERE tenant_id = $1 AND id = $2),
            (SELECT body FROM messages WHERE tenant_id = $1 AND id = $3)",
    )
    .bind(tenant_id)
    .bind(failed_message)
    .bind(good_message)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(failed_body, "retention fail sentinel");
    assert_eq!(good_body, "[retained content expired]");
    let (status, failed_count, anonymized): (String, i32, i32) = sqlx::query_as(
        "SELECT status, failed, anonymized FROM retention_batch_outcomes
         WHERE tenant_id = $1 ORDER BY started_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), failed_count, anonymized),
        ("completed", 1, 1)
    );
    let mut cleanup = db::testing::owner_tx().await;
    sqlx::query("ALTER TABLE messages DROP CONSTRAINT retention_test_fail_message_scrub")
        .execute(&mut *cleanup)
        .await
        .unwrap();
    cleanup.commit().await.unwrap();
}

#[tokio::test]
async fn customer_held_candidate_scan_is_bounded_and_resumes_immediately() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, membership) = tenant(&pool, "retention-held-page").await;
    let owner = db::testing::seed_pool();
    let held_customer = seed_customer(tenant_id, "held page customer").await;
    sqlx::query(
        "UPDATE customers SET legal_hold_at = now(), legal_hold_by_membership_id = $3,
            legal_hold_reason = 'batch candidate coverage'
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(held_customer)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status)
         SELECT $1, $2, 'web_chat', 'closed' FROM generate_series(1, 101)",
    )
    .bind(tenant_id)
    .bind(held_customer)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days'
         WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant_id)
    .bind(held_customer)
    .execute(&owner)
    .await
    .unwrap();
    let eligible_customer = seed_customer(tenant_id, "eligible page customer").await;
    let eligible = seed_conversation(tenant_id, eligible_customer, "closed", true).await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    assert!(retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &server::retention_ports::NotificationPort,
    )
    .await
    .unwrap());
    let marker: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        marker.is_none(),
        "the first bounded scan must not reach rows after its held-candidate limit"
    );
    let (scanned, skipped): (i32, i32) = sqlx::query_as(
        "SELECT scanned, skipped FROM retention_batch_outcomes WHERE tenant_id = $1
         ORDER BY started_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!((scanned, skipped), (100, 100));
    let (cursor, next_run_at): (Option<Uuid>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT scan_cursor, next_run_at FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = 'conversations_messages'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        cursor.is_some(),
        "bounded partial scans must retain their keyset cursor"
    );
    assert_eq!(
        next_run_at, None,
        "partial scans must be claimable immediately"
    );

    assert!(retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &server::retention_ports::NotificationPort,
    )
    .await
    .unwrap());
    let marker: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        marker.is_some(),
        "the resumed scan must reach eligible rows"
    );
}

#[tokio::test]
async fn executable_tool_requests_defer_scrubbing_until_they_end() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-tools").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "tool customer").await;
    let conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    let trigger_message = seed_message(tenant_id, conversation, "closed", "tool trigger").await;
    let generation: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id, conversation_id, trigger_message_id, outcome, latency_ms)
         VALUES ($1, $2, $3, 'success', 1) RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(trigger_message)
    .fetch_one(&owner)
    .await
    .unwrap();
    let request: Uuid = sqlx::query_scalar(
        "INSERT INTO tool_requests
            (tenant_id, conversation_id, generation_id, tool_name, tool_source, arguments,
             status, approval_required, expires_at, chain_index)
         VALUES ($1, $2, $3, 'lookup', 'builtin', jsonb_build_object('private', 'argument'),
                 'awaiting_approval', true, now() - interval '1 minute', 0)
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(generation)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    assert!(retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &server::retention_ports::NotificationPort,
    )
    .await
    .unwrap());
    let (marker, arguments): (Option<chrono::DateTime<Utc>>, serde_json::Value) = sqlx::query_as(
        "SELECT c.content_expired_at, tr.arguments FROM conversations c
         JOIN tool_requests tr ON tr.tenant_id = c.tenant_id AND tr.conversation_id = c.id
         WHERE c.tenant_id = $1 AND c.id = $2 AND tr.id = $3",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(request)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(marker.is_none());
    assert_eq!(arguments, serde_json::json!({"private":"argument"}));

    assert!(tools::approval::sweep_expired(&pool).await.unwrap() >= 1);
    let status: String =
        sqlx::query_scalar("SELECT status FROM tool_requests WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(request)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(status, "expired");
    sqlx::query(
        "UPDATE tenant_retention_policies SET next_run_at = now()
         WHERE tenant_id = $1 AND category = 'conversations_messages'",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    assert!(retention::infrastructure::worker::process_one_for_tenant(
        &pool,
        Some(tenant_id),
        &server::retention_ports::NotificationPort,
    )
    .await
    .unwrap());
    let arguments: serde_json::Value =
        sqlx::query_scalar("SELECT arguments FROM tool_requests WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(request)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(arguments, serde_json::json!({}));
}
