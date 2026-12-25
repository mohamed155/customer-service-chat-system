//! Conversation retention scrubbing for tool-request content.

use sqlx::PgConnection;
use uuid::Uuid;

/// Returns tool-request subjects that can own notification text for this conversation.
pub async fn notification_subject_ids(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM tool_requests WHERE tenant_id = $1 AND conversation_id = $2")
        .bind(tenant)
        .bind(conversation)
        .fetch_all(conn)
        .await
}

/// Clears tool arguments, results and errors while preserving lifecycle fields.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tool_requests SET arguments = '{}'::jsonb, result = NULL, error = NULL
        WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(conn)
    .await?;
    Ok(())
}
