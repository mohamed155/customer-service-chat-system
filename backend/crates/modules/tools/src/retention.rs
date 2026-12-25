//! Conversation retention scrubbing for tool-request content.

use sqlx::PgConnection;
use uuid::Uuid;

/// Resolves the conversation that owns a notification subject without exposing tool tables.
pub async fn conversation_for_notification_subject(
    conn: &mut PgConnection,
    tenant: Uuid,
    request: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT conversation_id FROM tool_requests WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(request)
        .fetch_optional(conn)
        .await
}

/// Whether any request for a conversation can still execute or receive approval.
pub async fn has_executable_request(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM tool_requests
             WHERE tenant_id = $1 AND conversation_id = $2
               AND status IN ('pending', 'awaiting_approval', 'approved', 'executing')
         )",
    )
    .bind(tenant)
    .bind(conversation)
    .fetch_one(conn)
    .await
}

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
