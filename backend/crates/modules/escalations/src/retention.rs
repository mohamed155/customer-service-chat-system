//! Conversation retention scrubbing for escalation-owned customer text.

use sqlx::PgConnection;
use uuid::Uuid;

/// Returns IDs of escalation subjects that can own notification text for this conversation.
pub async fn notification_subject_ids(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM escalations WHERE tenant_id = $1 AND conversation_id = $2")
        .bind(tenant)
        .bind(conversation)
        .fetch_all(conn)
        .await
}

/// Clears free text and copied skill labels while retaining routing and SLA facts.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE escalations SET reason = '[retained content expired]',
        required_skill_names = '{}', matched_skill_names = '{}'
        WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(conn)
    .await?;
    Ok(())
}
