//! Conversation retention scrubbing for AI generation and usage content.

use sqlx::PgConnection;
use uuid::Uuid;

/// Removes request/response content and correlation IDs while retaining usage metrics.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE ai_usage_records SET request_content = NULL, response_content = NULL, request_id = NULL
         WHERE tenant_id = $1 AND id IN (
            SELECT usage_record_id FROM ai_generations
             WHERE tenant_id = $1 AND conversation_id = $2 AND usage_record_id IS NOT NULL
         )",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE ai_generations SET request_id = NULL
         WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(conn)
    .await?;
    Ok(())
}
