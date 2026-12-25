//! Policy use cases and worker operations.

pub mod policy;

/// Owner interface for notification scrubbing without a retention-to-consumer module edge.
#[async_trait::async_trait]
pub trait NotificationScrubber: Send + Sync {
    async fn scrub_conversation(
        &self,
        conn: &mut sqlx::PgConnection,
        tenant_id: uuid::Uuid,
        conversation_id: uuid::Uuid,
        escalation_ids: &[uuid::Uuid],
        tool_request_ids: &[uuid::Uuid],
    ) -> sqlx::Result<()>;
}
