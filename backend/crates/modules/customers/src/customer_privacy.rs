use sqlx::PgConnection;
use uuid::Uuid;

/// Returns customer IDs currently protected by a legal hold for the validated tenant.
///
/// This is a bounded read helper for owner modules filtering candidates before their batch limit;
/// mutation paths still take the customer row lock and recheck the authoritative hold value.
pub async fn held_customer_ids(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_ids: &[Uuid],
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM customers WHERE tenant_id = $1 AND id = ANY($2) AND legal_hold_at IS NOT NULL",
    )
    .bind(tenant_id)
    .bind(customer_ids)
    .fetch_all(conn)
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegalHold {
    pub held_at: Option<sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>>,
}

/// Locks a customer and returns whether the customer itself is on legal hold.
/// Callers that mutate customer descendants must lock conversations afterwards in ID order.
pub async fn lock_legal_hold(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<Option<LegalHold>> {
    sqlx::query_as::<_, (Option<sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>>,)>(
        "SELECT legal_hold_at FROM customers WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_optional(conn)
    .await
    .map(|row| row.map(|(held_at,)| LegalHold { held_at }))
}

/// Locks a customer against a concurrent hold change without excluding ordinary replies and
/// notes that also need a shared customer reference while they update a conversation.
pub async fn lock_retention_hold(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<Option<LegalHold>> {
    sqlx::query_as::<_, (Option<sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>>,)>(
        "SELECT legal_hold_at FROM customers WHERE tenant_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_optional(conn)
    .await
    .map(|row| row.map(|(held_at,)| LegalHold { held_at }))
}

/// Changes hold state under the customer lock and records the change atomically.
pub async fn set_legal_hold(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
    actor_user_id: Uuid,
    held: bool,
    reason: Option<&str>,
) -> sqlx::Result<Option<LegalHold>> {
    let Some(current) = lock_legal_hold(conn, tenant_id, customer_id).await? else {
        return Ok(None);
    };
    if current.held_at.is_some() == held {
        return Ok(Some(current));
    }
    let membership_id =
        tenancy::directory::active_membership_id_of_user(&mut *conn, tenant_id, actor_user_id)
            .await?;
    let Some(membership_id) = membership_id else {
        return Ok(None);
    };
    let next =
        sqlx::query_as::<_, (Option<sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>>,)>(
            "UPDATE customers SET legal_hold_at = CASE WHEN $3 THEN now() END,
             legal_hold_by_membership_id = CASE WHEN $3 THEN $4 END,
             legal_hold_reason = CASE WHEN $3 THEN $5 END
         WHERE tenant_id = $1 AND id = $2 RETURNING legal_hold_at",
        )
        .bind(tenant_id)
        .bind(customer_id)
        .bind(held)
        .bind(membership_id)
        .bind(reason)
        .fetch_one(&mut *conn)
        .await?;
    audit_log::record_in_tx(
        &mut *conn,
        if held {
            "customer.legal_hold_set"
        } else {
            "customer.legal_hold_cleared"
        },
        Some(actor_user_id),
        Some(tenant_id),
        "customer",
        Some(&customer_id.to_string()),
        &serde_json::json!({ "held": held }),
    )
    .await?;
    Ok(Some(LegalHold { held_at: next.0 }))
}

pub async fn lock_customer(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        "SELECT erasure_pending_at IS NOT NULL OR erased_at IS NOT NULL FROM customers
         WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_optional(conn)
    .await
}

pub async fn is_active(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM customers WHERE tenant_id = $1 AND id = $2
         AND erasure_pending_at IS NULL AND erased_at IS NULL)",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_one(conn)
    .await
}

pub async fn mark_pending(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE customers SET erasure_pending_at = COALESCE(erasure_pending_at, now()),
                              display_name = '[erasure pending]', email = NULL, phone = NULL,
                              metadata = '{}'::jsonb, updated_at = now()
         WHERE tenant_id = $1 AND id = $2 AND erased_at IS NULL",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn export_customer(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
    export: &mut dyn db::json_export::JsonExport,
) -> sqlx::Result<()> {
    db::json_export::write_rows(
        conn,
        export,
        "customer.json",
        sqlx::query_scalar(
            "SELECT to_jsonb(c) - 'legal_hold_at' - 'legal_hold_by_membership_id' - 'legal_hold_reason' FROM customers c
         WHERE tenant_id = $1 AND id = $2
           AND erasure_pending_at IS NULL AND erased_at IS NULL",
        )
        .bind(tenant_id)
        .bind(customer_id),
    )
    .await?;
    db::json_export::write_rows(
        conn,
        export,
        "channel_identifiers.json",
        sqlx::query_scalar(
            "SELECT to_jsonb(c) FROM customer_channel_identifiers c
         WHERE tenant_id = $1 AND customer_id = $2 ORDER BY id",
        )
        .bind(tenant_id)
        .bind(customer_id),
    )
    .await?;
    Ok(())
}

pub async fn erase_customer(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM customer_channel_identifiers WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn finalize_erasure(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE customers
         SET display_name = '[erased]', email = NULL, phone = NULL, metadata = '{}'::jsonb,
             erased_at = COALESCE(erased_at, now()), erasure_pending_at = NULL, updated_at = now()
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .execute(conn)
    .await?;
    Ok(())
}
