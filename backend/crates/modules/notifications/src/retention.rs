//! Conversation retention scrubbing for notification-owned text.

use sqlx::PgConnection;
use uuid::Uuid;

/// Clears copied notification text while retaining recipient and lifecycle state.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
    escalations: &[Uuid],
    tool_requests: &[Uuid],
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE notifications SET title = 'Conversation update', body = NULL,
        dedupe_key = 'retention-expired-' || id::text
        WHERE tenant_id = $1 AND (
            (subject_type = 'conversation' AND subject_id = $2)
            OR (subject_type = 'escalation' AND subject_id = ANY($3))
            OR (subject_type = 'tool_request' AND subject_id = ANY($4))
        )",
    )
    .bind(tenant)
    .bind(conversation)
    .bind(escalations)
    .bind(tool_requests)
    .execute(&mut *conn)
    .await?;
    let mut attributable = Vec::with_capacity(1 + escalations.len() + tool_requests.len());
    attributable.push(conversation.to_string());
    attributable.extend(escalations.iter().map(Uuid::to_string));
    attributable.extend(tool_requests.iter().map(Uuid::to_string));
    sqlx::query(
        "UPDATE outbox_events SET payload = '{}'::jsonb, event_type = 'retention.expired',
            last_error = NULL, processed_at = COALESCE(processed_at, now()),
            claimed_at = NULL, claim_token = NULL
         WHERE id IN (
            SELECT event.id FROM unnest($2::text[]) AS subject(aggregate_id)
            CROSS JOIN LATERAL (
                SELECT id FROM outbox_events
                 WHERE tenant_id = $1 AND aggregate_type = 'notification'
                   AND aggregate_id = subject.aggregate_id
            ) event
         )",
    )
    .bind(tenant.to_string())
    .bind(attributable)
    .execute(conn)
    .await?;
    Ok(())
}
