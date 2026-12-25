//! Conversation retention scrubbing for feedback-owned customer text.

use sqlx::PgConnection;
use uuid::Uuid;

/// Clears feedback text and its widget-session link while preserving analytics facts.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE conversation_feedback SET comment = NULL, widget_session_id = NULL
        WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(conn)
    .await?;
    Ok(())
}
