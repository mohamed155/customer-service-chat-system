//! Conversation-owned content expiry operations used by the retention module.

use std::collections::HashSet;

use sqlx::PgConnection;
use uuid::Uuid;

type AttachmentIntentDbRow = (
    Uuid,
    Option<String>,
    Option<chrono::DateTime<chrono::Utc>>,
    i32,
    bool,
);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BatchResult {
    pub scanned: i32,
    pub anonymized: i32,
    pub skipped: i32,
    pub conversations: Vec<Uuid>,
    pub scan_cursor: Option<Uuid>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExpirationCandidatePage {
    pub candidates: Vec<Uuid>,
    pub scanned: i32,
    pub skipped: i32,
    pub scan_cursor: Option<Uuid>,
}

pub const MAX_SCANNED: i64 = 100;

/// Locks a customer's conversations in ascending ID order and checks the inactive-customer
/// retention guards. The caller must already hold the customer row lock.
pub async fn customer_retention_eligibility(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
    cutoff: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<bool> {
    let rows: Vec<(Uuid, bool, String)> = sqlx::query_as(
        "SELECT id, legal_hold_at IS NOT NULL, status FROM conversations
         WHERE tenant_id=$1 AND customer_id=$2 ORDER BY id FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_all(&mut *conn)
    .await?;
    if rows
        .iter()
        .any(|(_, held, status)| *held || !matches!(status.as_str(), "resolved" | "closed"))
    {
        return Ok(false);
    }
    let latest_customer_message: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT max(m.created_at) FROM messages m
         JOIN conversations c ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
         WHERE c.tenant_id=$1 AND c.customer_id=$2 AND m.kind='customer'",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_one(&mut *conn)
    .await?;
    let Some(created_at) = customers::retention::created_at(conn, tenant_id, customer_id).await?
    else {
        return Ok(false);
    };
    let activity_at: Option<chrono::DateTime<chrono::Utc>> =
        customers::retention::activity_at(conn, tenant_id, customer_id).await?;
    let age_anchor = latest_customer_message
        .unwrap_or(created_at)
        .max(activity_at.unwrap_or(created_at));
    Ok(age_anchor < cutoff)
}

/// Filters an already bounded customer page without taking conversation locks. The worker locks
/// only returned customer rows, then calls `customer_retention_eligibility` to lock and recheck.
pub async fn inactive_customer_candidates(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_ids: &[Uuid],
    cutoff: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT page.customer_id FROM unnest($2::uuid[]) AS page(customer_id)
         WHERE NOT EXISTS (
             SELECT 1 FROM conversations c
              WHERE c.tenant_id=$1 AND c.customer_id=page.customer_id
                AND (c.legal_hold_at IS NOT NULL OR c.status NOT IN ('resolved','closed'))
         )
           AND NOT EXISTS (
             SELECT 1 FROM messages m
             JOIN conversations c ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
              WHERE c.tenant_id=$1 AND c.customer_id=page.customer_id
                AND m.kind='customer' AND m.created_at >= $3
         )
         ORDER BY page.customer_id",
    )
    .bind(tenant_id)
    .bind(customer_ids)
    .bind(cutoff)
    .fetch_all(conn)
    .await
}

/// Locks all linked customer rows first and then conversations in ascending ID order.
/// Attributed AI data is protected by either hold or any active/unknown conversation status.
pub async fn ai_log_eligibility(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    conversation_ids: &[Uuid],
) -> sqlx::Result<bool> {
    if conversation_ids.is_empty() {
        return Ok(true);
    }
    let mut parents: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, customer_id FROM conversations WHERE tenant_id=$1 AND id=ANY($2)
         ORDER BY customer_id NULLS FIRST, id",
    )
    .bind(tenant_id)
    .bind(conversation_ids)
    .fetch_all(&mut *conn)
    .await?;
    if parents.len() != conversation_ids.len() {
        return Ok(false);
    }
    let mut customer_ids: Vec<Uuid> = parents
        .iter()
        .filter_map(|(_, customer)| *customer)
        .collect();
    customer_ids.sort_unstable();
    customer_ids.dedup();
    for customer_id in customer_ids {
        let Some(hold) =
            customers::customer_privacy::lock_retention_hold(conn, tenant_id, customer_id).await?
        else {
            return Ok(false);
        };
        if hold.held_at.is_some() {
            return Ok(false);
        }
    }
    parents.sort_by_key(|(id, _)| *id);
    for (id, expected_customer) in parents {
        let row: Option<(Option<Uuid>, bool, String)> = sqlx::query_as(
            "SELECT customer_id, legal_hold_at IS NOT NULL, status FROM conversations
             WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((locked_customer_id, held, status)) = row else {
            return Ok(false);
        };
        if locked_customer_id != expected_customer {
            return Ok(false);
        }
        if held
            || matches!(status.as_str(), "open" | "pending")
            || !matches!(status.as_str(), "resolved" | "closed")
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttachmentDeletionIntent {
    pub attachment_id: Uuid,
    pub message_id: Uuid,
    pub conversation_id: Uuid,
    pub customer_id: Option<Uuid>,
    pub storage_key: String,
    pub intent_at: chrono::DateTime<chrono::Utc>,
    pub lease_token: Uuid,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AttachmentCandidatePage {
    pub candidates: Vec<Uuid>,
    pub scanned: i32,
    pub skipped: i32,
    pub scan_cursor: Option<Uuid>,
}

/// Lists eligible stored attachments and retryable intents in a bounded page.
pub async fn attachment_candidates(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
    start_after: Option<Uuid>,
) -> sqlx::Result<AttachmentCandidatePage> {
    let page: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT a.id, c.customer_id FROM message_attachments a
         JOIN messages m ON m.tenant_id = a.tenant_id AND m.id = a.message_id
         JOIN conversations c ON c.tenant_id = m.tenant_id AND c.id = m.conversation_id
         WHERE a.tenant_id = $1 AND a.id > COALESCE($3, '00000000-0000-0000-0000-000000000000'::uuid)
           AND a.status = 'stored' AND a.storage_key IS NOT NULL AND c.legal_hold_at IS NULL
           AND (a.retention_delete_intent_at IS NOT NULL OR
                (c.status IN ('resolved', 'closed') AND c.closed_at IS NOT NULL
                 AND GREATEST(c.closed_at, c.last_activity_at) < $2
                ))
           AND (a.retention_delete_next_attempt_at IS NULL OR a.retention_delete_next_attempt_at <= now())
           AND (a.retention_delete_lease_until IS NULL OR a.retention_delete_lease_until < clock_timestamp())
         ORDER BY a.id LIMIT $4",
    )
    .bind(tenant_id)
    .bind(cutoff)
    .bind(start_after)
    .bind(MAX_SCANNED)
    .fetch_all(&mut *conn)
    .await?;
    let scanned = i32::try_from(page.len()).unwrap_or(i32::MAX);
    let Some(last_id) = page.last().map(|(id, _)| *id) else {
        return Ok(AttachmentCandidatePage::default());
    };
    let customer_ids: Vec<Uuid> = page.iter().filter_map(|(_, id)| *id).collect();
    let held: HashSet<Uuid> =
        customers::customer_privacy::held_customer_ids(conn, tenant_id, &customer_ids)
            .await?
            .into_iter()
            .collect();
    let candidates: Vec<Uuid> = page
        .iter()
        .filter_map(|(id, customer)| {
            (!customer.is_some_and(|customer| held.contains(&customer))).then_some(*id)
        })
        .collect();
    let candidate_count = i32::try_from(candidates.len()).unwrap_or(i32::MAX);
    let more: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM message_attachments a
         JOIN messages m ON m.tenant_id=a.tenant_id AND m.id=a.message_id
         JOIN conversations c ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
         WHERE a.tenant_id=$1 AND a.id>$2 AND a.status='stored' AND a.storage_key IS NOT NULL
           AND c.legal_hold_at IS NULL
           AND (a.retention_delete_intent_at IS NOT NULL OR
                (c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
                 AND GREATEST(c.closed_at,c.last_activity_at)<$3))
           AND (a.retention_delete_next_attempt_at IS NULL OR a.retention_delete_next_attempt_at<=now())
           AND (a.retention_delete_lease_until IS NULL OR a.retention_delete_lease_until<clock_timestamp()))",
    ).bind(tenant_id).bind(last_id).bind(cutoff).fetch_one(&mut *conn).await?;
    Ok(AttachmentCandidatePage {
        candidates,
        scanned,
        skipped: scanned - candidate_count,
        scan_cursor: more.then_some(last_id),
    })
}

/// Under customer then conversation locks, persists/leases one attachment intent. Existing
/// intents remain executable even when attachment retention is currently disabled.
pub async fn lease_attachment_deletion(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    attachment_id: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
    policy_enabled: bool,
    lease_token: Uuid,
) -> sqlx::Result<Option<AttachmentDeletionIntent>> {
    let parent: Option<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT m.conversation_id, c.id, c.customer_id FROM message_attachments a
         JOIN messages m ON m.tenant_id = a.tenant_id AND m.id = a.message_id
         JOIN conversations c ON c.tenant_id = m.tenant_id AND c.id = m.conversation_id
         WHERE a.tenant_id = $1 AND a.id = $2",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((conversation_id, _, customer_id)) = parent else {
        return Ok(None);
    };
    if let Some(customer_id) = customer_id {
        let Some(hold) =
            customers::customer_privacy::lock_retention_hold(conn, tenant_id, customer_id).await?
        else {
            return Ok(None);
        };
        if hold.held_at.is_some() {
            return Ok(None);
        }
    }
    let Some((current_customer, held, eligible, finished)): Option<(
        Option<Uuid>,
        bool,
        bool,
        bool,
    )> = sqlx::query_as(
        "SELECT customer_id, legal_hold_at IS NOT NULL,
                status IN ('resolved','closed') AND closed_at IS NOT NULL
                AND GREATEST(closed_at,last_activity_at) < $3,
                status IN ('resolved','closed')
         FROM conversations WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(cutoff)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    if current_customer != customer_id || held {
        return Ok(None);
    }
    let row: Option<AttachmentIntentDbRow> = sqlx::query_as(
        "SELECT message_id, storage_key, retention_delete_intent_at, retention_delete_attempts,
                COALESCE(retention_delete_lease_until > clock_timestamp(), false)
         FROM message_attachments WHERE tenant_id=$1 AND id=$2 AND status='stored' FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((message_id, Some(storage_key), intent_at, attempts, lease_active)) = row else {
        return Ok(None);
    };
    if lease_active {
        return Ok(None);
    }
    if intent_at.is_none() && (!policy_enabled || !eligible) {
        return Ok(None);
    }
    let valid_intent = if let Some(intent_at) = intent_at {
        sqlx::query_scalar::<_, bool>(
            "SELECT $3 AND closed_at IS NOT NULL AND closed_at <= $4 AND last_activity_at <= $4
             FROM conversations WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .bind(finished)
        .bind(intent_at)
        .fetch_optional(&mut *conn)
        .await?
        .unwrap_or(false)
    } else {
        false
    };
    if intent_at.is_some() && !valid_intent {
        sqlx::query(
            "UPDATE message_attachments SET retention_delete_intent_at=NULL, retention_delete_attempts=0,
             retention_delete_next_attempt_at=NULL, retention_delete_lease_token=NULL, retention_delete_lease_until=NULL
             WHERE tenant_id=$1 AND id=$2",
        ).bind(tenant_id).bind(attachment_id).execute(&mut *conn).await?;
        return Ok(None);
    }
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=COALESCE(retention_delete_intent_at,clock_timestamp()),
         retention_delete_lease_token=$3, retention_delete_lease_until=clock_timestamp()+interval '5 minutes'
         WHERE tenant_id=$1 AND id=$2",
    ).bind(tenant_id).bind(attachment_id).bind(lease_token).execute(&mut *conn).await?;
    let _ = attempts;
    Ok(Some(AttachmentDeletionIntent {
        attachment_id,
        message_id,
        conversation_id,
        customer_id,
        storage_key,
        intent_at: intent_at.unwrap_or_else(chrono::Utc::now),
        lease_token,
    }))
}

/// Removes an attachment locator only after storage deletion succeeded or returned NotFound.
pub async fn complete_attachment_deletion(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    intent: &AttachmentDeletionIntent,
) -> sqlx::Result<bool> {
    if let Some(customer_id) = intent.customer_id {
        let Some(hold) =
            customers::customer_privacy::lock_retention_hold(conn, tenant_id, customer_id).await?
        else {
            return Ok(false);
        };
        if hold.held_at.is_some() {
            return Ok(false);
        }
    }
    let current =
        super::customer_privacy::lock_legal_hold(conn, tenant_id, intent.conversation_id).await?;
    let Some((customer_id, held)) = current else {
        return Ok(false);
    };
    if customer_id != intent.customer_id || held {
        return Ok(false);
    }
    let deleted = sqlx::query(
        "DELETE FROM message_attachments WHERE tenant_id=$1 AND id=$2
         AND retention_delete_lease_token=$3 AND retention_delete_intent_at IS NOT NULL",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0;
    Ok(deleted)
}

/// Confirms the intent and current conversation authorization immediately before storage access.
pub async fn lock_current_attachment_deletion(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    intent: &AttachmentDeletionIntent,
) -> sqlx::Result<bool> {
    if let Some(customer_id) = intent.customer_id {
        let Some(hold) =
            customers::customer_privacy::lock_retention_hold(conn, tenant_id, customer_id).await?
        else {
            return Ok(false);
        };
        if hold.held_at.is_some() {
            return Ok(false);
        }
    }
    let current_parent: Option<(Option<Uuid>, bool, bool)> = sqlx::query_as(
        "SELECT c.customer_id, c.legal_hold_at IS NOT NULL,
                COALESCE((c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
                 AND c.closed_at <= $3 AND c.last_activity_at <= $3)
                OR (c.status IN ('open','pending') AND c.closed_at IS NULL
                    AND a.retention_delete_lease_token=$4
                    AND a.retention_delete_lease_until > clock_timestamp()), false)
         FROM conversations c
         JOIN messages m ON m.tenant_id=c.tenant_id AND m.conversation_id=c.id
         JOIN message_attachments a ON a.tenant_id=m.tenant_id AND a.message_id=m.id
         WHERE c.tenant_id=$1 AND c.id=$2 AND a.id=$5",
    )
    .bind(tenant_id)
    .bind(intent.conversation_id)
    .bind(intent.intent_at)
    .bind(intent.lease_token)
    .bind(intent.attachment_id)
    .fetch_optional(&mut *conn)
    .await?;
    if !current_parent.is_some_and(|(customer_id, held, valid)| {
        customer_id == intent.customer_id && !held && valid
    }) {
        return Ok(false);
    }
    let current: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM message_attachments
         WHERE tenant_id=$1 AND id=$2 AND retention_delete_intent_at IS NOT NULL
           AND retention_delete_lease_token=$3 AND retention_delete_lease_until > clock_timestamp()
         FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .fetch_optional(&mut *conn)
    .await?;
    if current.is_none() {
        return Ok(false);
    }
    let renewed = sqlx::query(
        "UPDATE message_attachments SET retention_delete_lease_until=clock_timestamp()+interval '5 minutes'
         WHERE tenant_id=$1 AND id=$2 AND retention_delete_lease_token=$3
           AND retention_delete_lease_until > clock_timestamp()",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(renewed == 1)
}

/// Releases a deletion lease when storage has not been called. Invalid intents are cancelled.
pub async fn release_attachment_deletion_before_storage(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    intent: &AttachmentDeletionIntent,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE message_attachments a SET
           retention_delete_intent_at=CASE WHEN EXISTS (
             SELECT 1 FROM messages m JOIN conversations c
               ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
             WHERE m.tenant_id=$1 AND m.id=a.message_id
               AND c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
               AND c.closed_at <= $4 AND c.last_activity_at <= $4 AND c.legal_hold_at IS NULL
           ) THEN a.retention_delete_intent_at ELSE NULL END,
           retention_delete_attempts=CASE WHEN EXISTS (
             SELECT 1 FROM messages m JOIN conversations c
               ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
             WHERE m.tenant_id=$1 AND m.id=a.message_id
               AND c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
               AND c.closed_at <= $4 AND c.last_activity_at <= $4 AND c.legal_hold_at IS NULL
           ) THEN a.retention_delete_attempts ELSE 0 END,
           retention_delete_next_attempt_at=CASE WHEN EXISTS (
             SELECT 1 FROM messages m JOIN conversations c
               ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
             WHERE m.tenant_id=$1 AND m.id=a.message_id
               AND c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
               AND c.closed_at <= $4 AND c.last_activity_at <= $4 AND c.legal_hold_at IS NULL
           ) THEN COALESCE(a.retention_delete_next_attempt_at, now()) ELSE NULL END,
           retention_delete_lease_token=NULL, retention_delete_lease_until=NULL
         WHERE a.tenant_id=$1 AND a.id=$2 AND a.retention_delete_lease_token=$3",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .bind(intent.intent_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Defers an ambiguous storage outcome while retaining its intent and lease until expiry.
pub async fn defer_unknown_attachment_deletion(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    intent: &AttachmentDeletionIntent,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_attempts=retention_delete_attempts+1,
         retention_delete_next_attempt_at=retention_delete_lease_until +
           LEAST(interval '1 hour', interval '1 minute' * power(2, LEAST(retention_delete_attempts, 6)))
         WHERE tenant_id=$1 AND id=$2 AND retention_delete_lease_token=$3",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .execute(conn)
    .await?;
    Ok(())
}

/// Backs off an intent whose storage key cannot be verified without exposing the key.
pub async fn defer_unverifiable_attachment_deletion(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    intent: &AttachmentDeletionIntent,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_attempts=retention_delete_attempts+1,
         retention_delete_next_attempt_at=now()+interval '24 hours',
         retention_delete_lease_token=NULL, retention_delete_lease_until=NULL
         WHERE tenant_id=$1 AND id=$2 AND retention_delete_lease_token=$3",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .execute(conn)
    .await?;
    Ok(())
}

/// Releases an intent after a retryable storage failure, with capped exponential backoff.
pub async fn retry_attachment_deletion(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    intent: &AttachmentDeletionIntent,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE message_attachments a SET retention_delete_intent_at=NULL,
         retention_delete_attempts=0, retention_delete_next_attempt_at=NULL,
         retention_delete_lease_token=NULL, retention_delete_lease_until=NULL
         WHERE a.tenant_id=$1 AND a.id=$2 AND a.retention_delete_lease_token=$3
           AND NOT EXISTS (SELECT 1 FROM messages m JOIN conversations c
             ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
             WHERE m.tenant_id=$1 AND m.id=a.message_id
               AND c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
               AND c.closed_at <= $4 AND c.last_activity_at <= $4)",
    )
    .bind(tenant_id)
    .bind(intent.attachment_id)
    .bind(intent.lease_token)
    .bind(intent.intent_at)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_attempts=retention_delete_attempts+1,
         retention_delete_next_attempt_at=now()+LEAST(interval '1 hour', interval '1 minute' * power(2, LEAST(retention_delete_attempts, 6))),
         retention_delete_lease_token=NULL, retention_delete_lease_until=NULL
         WHERE tenant_id=$1 AND id=$2 AND retention_delete_lease_token=$3
           AND EXISTS (SELECT 1 FROM messages m JOIN conversations c
             ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
             WHERE m.tenant_id=$1 AND m.id=message_attachments.message_id
               AND c.status IN ('resolved','closed') AND c.closed_at IS NOT NULL
               AND c.closed_at <= $4 AND c.last_activity_at <= $4)",
    ).bind(tenant_id).bind(intent.attachment_id).bind(intent.lease_token).bind(intent.intent_at).execute(conn).await?;
    Ok(())
}

/// Returns the next due time for outstanding attachment intents without exposing their keys.
pub async fn next_attachment_retry_at(
    conn: &mut PgConnection,
    tenant_id: Uuid,
) -> sqlx::Result<Option<chrono::DateTime<chrono::Utc>>> {
    sqlx::query_scalar(
        "SELECT min(retention_delete_next_attempt_at) FROM message_attachments
         WHERE tenant_id=$1 AND retention_delete_intent_at IS NOT NULL",
    )
    .bind(tenant_id)
    .fetch_one(conn)
    .await
}

/// Returns one bounded page of retention subjects after the cursor. The cursor advances across
/// customer-held subjects too, so a worker call never scans an unbounded held-customer tail.
pub async fn expiration_candidate_page(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
    start_after: Option<Uuid>,
) -> sqlx::Result<ExpirationCandidatePage> {
    let page: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, customer_id FROM conversations
         WHERE tenant_id = $1 AND ($2::uuid IS NULL OR id > $2)
           AND status IN ('resolved', 'closed') AND content_expired_at IS NULL
           AND closed_at IS NOT NULL AND legal_hold_at IS NULL
           AND GREATEST(closed_at, last_activity_at) < $3
         ORDER BY id LIMIT $4",
    )
    .bind(tenant_id)
    .bind(start_after)
    .bind(cutoff)
    .bind(MAX_SCANNED)
    .fetch_all(&mut *conn)
    .await?;
    let scanned = i32::try_from(page.len()).unwrap_or(i32::MAX);
    let Some(last_id) = page.last().map(|(id, _)| *id) else {
        return Ok(ExpirationCandidatePage::default());
    };
    let customer_ids: Vec<Uuid> = page.iter().filter_map(|(_, customer)| *customer).collect();
    let held: HashSet<Uuid> =
        customers::customer_privacy::held_customer_ids(&mut *conn, tenant_id, &customer_ids)
            .await?
            .into_iter()
            .collect();
    let candidates: Vec<Uuid> = page
        .iter()
        .filter_map(|(conversation_id, customer_id)| {
            (!customer_id.is_some_and(|customer| held.contains(&customer)))
                .then_some(*conversation_id)
        })
        .collect();
    let more: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM conversations
             WHERE tenant_id = $1 AND id > $2
               AND status IN ('resolved', 'closed') AND content_expired_at IS NULL
               AND closed_at IS NOT NULL AND legal_hold_at IS NULL
               AND GREATEST(closed_at, last_activity_at) < $3
         )",
    )
    .bind(tenant_id)
    .bind(last_id)
    .bind(cutoff)
    .fetch_one(&mut *conn)
    .await?;
    Ok(ExpirationCandidatePage {
        skipped: scanned - i32::try_from(candidates.len()).unwrap_or(i32::MAX),
        candidates,
        scanned,
        scan_cursor: more.then_some(last_id),
    })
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
