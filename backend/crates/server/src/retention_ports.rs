//! Wires retention's owner ports at the server composition root.

use sqlx::PgConnection;
use uuid::Uuid;

pub struct NotificationPort;

#[async_trait::async_trait]
impl retention::application::NotificationScrubber for NotificationPort {
    async fn scrub_conversation(
        &self,
        conn: &mut PgConnection,
        tenant_id: Uuid,
        conversation_id: Uuid,
        escalation_ids: &[Uuid],
        tool_request_ids: &[Uuid],
    ) -> sqlx::Result<()> {
        notifications::retention::scrub_conversation(
            conn,
            tenant_id,
            conversation_id,
            escalation_ids,
            tool_request_ids,
        )
        .await
    }
}
