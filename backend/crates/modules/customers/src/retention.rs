//! Customer-owned anonymization operations for tenant retention.

use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetentionCustomer {
    pub id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub held: bool,
    pub erasure_pending: bool,
    pub erased: bool,
    pub already_anonymized: bool,
}

pub async fn candidates(
    conn: &mut PgConnection,
    tenant: Uuid,
    cutoff: chrono::DateTime<chrono::Utc>,
    after: Option<Uuid>,
) -> sqlx::Result<(Vec<Uuid>, Option<Uuid>)> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM customers WHERE tenant_id=$1
           AND id>COALESCE($2,'00000000-0000-0000-0000-000000000000'::uuid)
           AND created_at<$3 AND legal_hold_at IS NULL
           AND COALESCE(retention_activity_at, created_at)<$3
           AND retention_anonymized_at IS NULL AND erasure_pending_at IS NULL AND erased_at IS NULL
         ORDER BY id LIMIT 100",
    )
    .bind(tenant)
    .bind(after)
    .bind(cutoff)
    .fetch_all(&mut *conn)
    .await?;
    let cursor = ids.last().copied();
    Ok((ids, cursor))
}

/// Locks the customer first, matching the retention/erasure subject lock order.
pub async fn lock_for_retention(
    conn: &mut PgConnection,
    tenant: Uuid,
    customer: Uuid,
) -> sqlx::Result<Option<RetentionCustomer>> {
    sqlx::query_as::<_, (Uuid, chrono::DateTime<chrono::Utc>, bool, bool, bool, bool)>(
        "SELECT id, created_at, legal_hold_at IS NOT NULL, erasure_pending_at IS NOT NULL,
                erased_at IS NOT NULL, retention_anonymized_at IS NOT NULL
         FROM customers WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(customer)
    .fetch_optional(&mut *conn)
    .await
    .map(|row| {
        row.map(
            |(id, created_at, held, erasure_pending, erased, already_anonymized)| {
                RetentionCustomer {
                    id,
                    created_at,
                    held,
                    erasure_pending,
                    erased,
                    already_anonymized,
                }
            },
        )
    })
}

pub async fn created_at(
    conn: &mut PgConnection,
    tenant: Uuid,
    customer: Uuid,
) -> sqlx::Result<Option<chrono::DateTime<chrono::Utc>>> {
    sqlx::query_scalar("SELECT created_at FROM customers WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(customer)
        .fetch_optional(conn)
        .await
}

pub async fn activity_at(
    conn: &mut PgConnection,
    tenant: Uuid,
    customer: Uuid,
) -> sqlx::Result<Option<chrono::DateTime<chrono::Utc>>> {
    sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
        "SELECT retention_activity_at FROM customers WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(customer)
    .fetch_one(conn)
    .await
}

/// Clears profile identifiers and channel identifiers while preserving the customer tombstone.
pub async fn anonymize(
    conn: &mut PgConnection,
    tenant: Uuid,
    customer: Uuid,
    cutoff: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<bool> {
    let updated = sqlx::query(
        "UPDATE customers SET display_name='[retained customer]', email=NULL, phone=NULL,
             metadata='{}'::jsonb, retention_anonymized_at=now(), updated_at=now()
         WHERE tenant_id=$1 AND id=$2 AND created_at<$3 AND legal_hold_at IS NULL
           AND erasure_pending_at IS NULL AND erased_at IS NULL AND retention_anonymized_at IS NULL",
    )
    .bind(tenant)
    .bind(customer)
    .bind(cutoff)
    .execute(&mut *conn)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM customer_channel_identifiers WHERE tenant_id=$1 AND customer_id=$2")
        .bind(tenant)
        .bind(customer)
        .execute(conn)
        .await?;
    Ok(true)
}
