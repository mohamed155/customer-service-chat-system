//! Conversation retention scrubbing for WhatsApp-owned personal metadata.

use sqlx::PgConnection;
use uuid::Uuid;

/// Clears provider correlation and free-text failure data while retaining delivery timestamps.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE whatsapp_message_meta SET wamid = NULL, failure_reason = NULL
        WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(conn)
    .await?;
    Ok(())
}
