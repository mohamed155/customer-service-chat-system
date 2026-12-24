//! Tenant-scoped SLA breach processing.
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Due {
    id: Uuid,
    conversation_id: Uuid,
    first_response_due_at: Option<DateTime<Utc>>,
    resolution_due_at: Option<DateTime<Utc>>,
    first_response_met_at: Option<DateTime<Utc>>,
    first_response_breached_at: Option<DateTime<Utc>>,
    resolution_breached_at: Option<DateTime<Utc>>,
}

/// Process one bounded batch per tenant. Locks and every side effect share one transaction.
pub async fn sweep(pool: &PgPool) -> sqlx::Result<u64> {
    let tenants: Vec<Uuid> = sqlx::query_scalar("SELECT * FROM xtenant.sla_due_tenants()")
        .fetch_all(pool)
        .await?;
    let mut count = 0;
    for tenant_id in tenants {
        let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let rows: Vec<Due> = sqlx::query_as("SELECT id, conversation_id, first_response_due_at, resolution_due_at, first_response_met_at, first_response_breached_at, resolution_breached_at FROM escalations e WHERE tenant_id = $1 AND status IN ('queued','assigned') AND sla_paused_at IS NULL AND ((first_response_due_at <= now() AND first_response_met_at IS NULL AND first_response_breached_at IS NULL) OR (resolution_due_at <= now() AND resolution_breached_at IS NULL)) AND NOT EXISTS (SELECT 1 FROM outbox_events o WHERE o.tenant_id = $1::text AND o.event_type IN ('conversation.human_reply','conversation.status_changed') AND o.payload->>'conversationId' = e.conversation_id::text AND o.processed_at IS NULL AND o.dead_lettered_at IS NULL) ORDER BY escalated_at LIMIT 50 FOR UPDATE SKIP LOCKED")
            .bind(tenant_id).fetch_all(tx.conn()).await?;
        let now = Utc::now();
        for row in rows {
            if !conversations::directory::try_lock_for_update(
                tx.conn(),
                tenant_id,
                row.conversation_id,
            )
            .await?
            {
                continue;
            }
            // Conversation writes serialize on the conversation row. Recheck after acquiring it:
            // an event may have committed while this sweep was waiting for the lock.
            let pending: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM outbox_events WHERE tenant_id = $1 AND event_type IN ('conversation.human_reply','conversation.status_changed') AND payload->>'conversationId' = $2 AND processed_at IS NULL AND dead_lettered_at IS NULL)")
                .bind(tenant_id.to_string()).bind(row.conversation_id.to_string()).fetch_one(tx.conn()).await?;
            if pending {
                continue;
            }
            let (_, assignee) = conversations::directory::status_and_assignee(
                tx.conn(),
                tenant_id,
                row.conversation_id,
            )
            .await?
            .unwrap_or_default();
            count += breach_due_in_tx(tx.conn(), tenant_id, &row, assignee, now).await?;
        }
        tx.commit().await?;
    }
    Ok(count)
}

async fn breach_due_in_tx(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    row: &Due,
    assigned_membership_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let mut count = 0;
    for (kind, due) in [
        (
            "first_response",
            row.first_response_due_at.filter(|due| {
                *due <= now
                    && row.first_response_met_at.is_none()
                    && row.first_response_breached_at.is_none()
            }),
        ),
        (
            "resolution",
            row.resolution_due_at
                .filter(|due| *due <= now && row.resolution_breached_at.is_none()),
        ),
    ] {
        let Some(due_at) = due else { continue };
        let inserted = sqlx::query("INSERT INTO sla_breaches (id, tenant_id, escalation_id, conversation_id, kind, due_at, breached_at) VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (escalation_id, kind) DO NOTHING")
                    .bind(kernel::ids::new_id()).bind(tenant_id).bind(row.id).bind(row.conversation_id).bind(kind).bind(due_at).bind(now).execute(&mut *conn).await?.rows_affected();
        if inserted > 0 {
            let payload = serde_json::json!({"tenantId": tenant_id, "escalationId": row.id, "conversationId": row.conversation_id, "kind": kind, "dueAt": due_at, "breachedAt": now});
            sqlx::query("INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at) VALUES ($1, 'escalation', $2, $3, 'sla.breached', $4, clock_timestamp())")
                        .bind(kernel::ids::new_id()).bind(row.id).bind(tenant_id).bind(payload).execute(&mut *conn).await?;
            let request = serde_json::json!({"tenantId": tenant_id, "kind": "sla.breached", "subjectType": "conversation", "subjectId": row.conversation_id, "actorMembershipId": null, "targetMembershipId": assigned_membership_id, "dedupeKey": format!("sla:{}:{kind}", row.id), "title": "SLA breached", "body": format!("Conversation {} exceeded its SLA", row.conversation_id)});
            sqlx::query("INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at) VALUES ($1, 'notification', $2, $3, 'notification.requested', $4, clock_timestamp())")
                        .bind(kernel::ids::new_id()).bind(row.id).bind(tenant_id).bind(request).execute(&mut *conn).await?;
            count += 1;
        }
        sqlx::query("UPDATE escalations SET first_response_breached_at = CASE WHEN $3 = 'first_response' THEN $4 ELSE first_response_breached_at END, resolution_breached_at = CASE WHEN $3 = 'resolution' THEN $4 ELSE resolution_breached_at END WHERE tenant_id = $1 AND id = $2")
                    .bind(tenant_id).bind(row.id).bind(kind).bind(now).execute(&mut *conn).await?;
    }
    Ok(count)
}

/// Record deadlines that had already elapsed when a conversation event occurred.
pub(crate) async fn breach_before_event(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    conversation_id: Uuid,
    at: DateTime<Utc>,
) -> sqlx::Result<()> {
    let row: Option<Due> = sqlx::query_as("SELECT id, conversation_id, first_response_due_at, resolution_due_at, first_response_met_at, first_response_breached_at, resolution_breached_at FROM escalations WHERE tenant_id=$1 AND conversation_id=$2 AND status IN ('queued','assigned') AND sla_paused_at IS NULL AND escalated_at <= $3 FOR UPDATE")
        .bind(tenant_id).bind(conversation_id).bind(at).fetch_optional(&mut *conn).await?;
    if let Some(row) = row {
        let (_, assignee) =
            conversations::directory::status_and_assignee(&mut *conn, tenant_id, conversation_id)
                .await?
                .unwrap_or_default();
        breach_due_in_tx(conn, tenant_id, &row, assignee, at).await?;
    }
    Ok(())
}
