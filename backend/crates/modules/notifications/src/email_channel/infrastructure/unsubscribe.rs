//! Tenant-scoped persistence for public email unsubscription.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::email_channel::domain::{kind::EmailKind, preference};

/// Disables the requested kind and returns whether the stored preference changed.
pub async fn disable(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    membership_id: Uuid,
    kind: EmailKind,
) -> sqlx::Result<(bool, Option<Uuid>)> {
    let default_mode = preference::platform_default(kind).mode;
    let changed: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO notification_email_preferences \
            (tenant_id, membership_id, kind, enabled, mode) VALUES ($1, $2, $3, false, $4) \
         ON CONFLICT (tenant_id, membership_id, kind) DO UPDATE \
            SET enabled = false, updated_at = now() \
            WHERE notification_email_preferences.enabled \
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .bind(kind.as_str())
    .bind(default_mode.as_str())
    .fetch_optional(conn)
    .await?;
    // Inserting an explicit disabled override is a persistent state change too; the upsert's
    // WHERE clause returns nothing for an already-disabled row, so repeats remain unaudited.
    Ok((changed.is_some(), changed))
}
