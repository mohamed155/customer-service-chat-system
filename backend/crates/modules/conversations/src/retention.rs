//! Conversation-owned content expiry operations used by the retention module.

use std::collections::HashSet;

use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BatchResult {
    pub scanned: i32,
    pub anonymized: i32,
    pub skipped: i32,
    pub conversations: Vec<Uuid>,
    pub scan_cursor: Option<Uuid>,
}

/// Returns the next retention subject after the cursor. Mutation is deliberately separate so the
/// worker knows the subject ID before opening its per-conversation savepoint.
pub async fn next_expiration_candidate(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
    start_after: Option<Uuid>,
) -> sqlx::Result<Option<Uuid>> {
    let mut cursor = start_after;
    loop {
        let page: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT id, customer_id FROM conversations
             WHERE tenant_id = $1 AND ($2::uuid IS NULL OR id > $2)
               AND status IN ('resolved', 'closed') AND content_expired_at IS NULL
               AND closed_at IS NOT NULL AND legal_hold_at IS NULL
               AND GREATEST(closed_at, last_activity_at) < $3
             ORDER BY id LIMIT 100",
        )
        .bind(tenant_id)
        .bind(cursor)
        .bind(cutoff)
        .fetch_all(&mut *conn)
        .await?;
        let Some(last_id) = page.last().map(|(id, _)| *id) else {
            return Ok(None);
        };
        let customer_ids: Vec<Uuid> = page.iter().filter_map(|(_, customer)| *customer).collect();
        let held: HashSet<Uuid> =
            customers::customer_privacy::held_customer_ids(&mut *conn, tenant_id, &customer_ids)
                .await?
                .into_iter()
                .collect();
        for (conversation_id, customer_id) in page {
            if !customer_id.is_some_and(|customer| held.contains(&customer)) {
                return Ok(Some(conversation_id));
            }
        }
        cursor = Some(last_id);
    }
}

/// Checks expiry while holding a shared lock so late notifications cannot restore copied text.
pub async fn lock_content_expired(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    conversation_id: Uuid,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        "SELECT content_expired_at IS NOT NULL FROM conversations
         WHERE tenant_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_optional(conn)
    .await
}

/// Takes the subject locks and rechecks expiry eligibility before a worker consults other owner
/// modules. The conversation lock also fences new tool requests until the caller commits.
pub async fn lock_expiration_eligibility(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    conversation_id: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
) -> sqlx::Result<bool> {
    let customer_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT customer_id FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    if let Some(customer_id) = customer_id {
        let customer =
            customers::customer_privacy::lock_retention_hold(&mut *conn, tenant_id, customer_id)
                .await?;
        if customer.is_none() || customer.is_some_and(|hold| hold.held_at.is_some()) {
            return Ok(false);
        }
    }
    let subject: Option<(Option<Uuid>, bool, bool)> = sqlx::query_as(
        "SELECT customer_id, legal_hold_at IS NOT NULL,
                status IN ('resolved', 'closed') AND closed_at IS NOT NULL
                  AND content_expired_at IS NULL
                  AND GREATEST(closed_at, last_activity_at) < $3
         FROM conversations WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(cutoff)
    .fetch_optional(conn)
    .await?;
    Ok(subject.is_some_and(|(current_customer, held, eligible)| {
        current_customer == customer_id && !held && eligible
    }))
}

/// Expires one previously selected conversation while rechecking its current state and holds.
/// The caller wraps this operation and all other owner scrubbers in one savepoint.
pub async fn expire_conversation_content(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    conversation_id: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
) -> sqlx::Result<bool> {
    let customer_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT customer_id FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    if let Some(customer_id) = customer_id {
        let customer =
            customers::customer_privacy::lock_retention_hold(&mut *conn, tenant_id, customer_id)
                .await?;
        if customer.is_none() || customer.is_some_and(|hold| hold.held_at.is_some()) {
            return Ok(false);
        }
    }
    let Some((current_customer_id, held)) =
        super::customer_privacy::lock_legal_hold(&mut *conn, tenant_id, conversation_id).await?
    else {
        return Ok(false);
    };
    if current_customer_id != customer_id || held {
        return Ok(false);
    }
    let eligible: bool = sqlx::query_scalar(
        "SELECT status IN ('resolved', 'closed') AND closed_at IS NOT NULL AND content_expired_at IS NULL
                AND GREATEST(closed_at, last_activity_at) < $3
         FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(cutoff)
    .fetch_one(&mut *conn)
    .await?;
    if !eligible {
        return Ok(false);
    }

    let message_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM messages WHERE tenant_id = $1 AND conversation_id = $2")
            .bind(tenant_id)
            .bind(conversation_id)
            .fetch_all(&mut *conn)
            .await?;
    sqlx::query(
        "UPDATE messages SET body = '[retained content expired]'
         WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE outbox_events SET payload = '{}'::jsonb, event_type = 'retention.expired',
            last_error = NULL, processed_at = COALESCE(processed_at, now()),
            claimed_at = NULL, claim_token = NULL
         WHERE id IN (
            SELECT id FROM outbox_events
             WHERE tenant_id = $1::text AND aggregate_type = 'conversation'
               AND aggregate_id = $2::text
            UNION ALL
            SELECT event.id FROM unnest($3::text[]) AS message(aggregate_id)
            CROSS JOIN LATERAL (
                SELECT id FROM outbox_events
                 WHERE tenant_id = $1::text AND aggregate_type = 'message'
                   AND aggregate_id = message.aggregate_id
            ) event
         )",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(message_ids.iter().map(Uuid::to_string).collect::<Vec<_>>())
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM message_citations WHERE tenant_id = $1 AND message_id IN
            (SELECT id FROM messages WHERE tenant_id = $1 AND conversation_id = $2)",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE conversations SET content_expired_at = now()
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .execute(&mut *conn)
    .await?;
    Ok(true)
}
