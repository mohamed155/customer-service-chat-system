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
    let existing_enabled: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM notification_email_preferences \
         WHERE tenant_id = $1 AND membership_id = $2 AND kind = $3",
    )
    .bind(tenant_id)
    .bind(membership_id)
    .bind(kind.as_str())
    .fetch_optional(&mut *conn)
    .await?;
    let tenant_default: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM notification_email_defaults WHERE tenant_id = $1 AND kind = $2",
    )
    .bind(tenant_id)
    .bind(kind.as_str())
    .fetch_optional(&mut *conn)
    .await?;
    let default_enabled = tenant_default.unwrap_or(preference::platform_default(kind).enabled);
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
    let should_audit = match existing_enabled {
        Some(enabled) => enabled,
        None => default_enabled,
    };
    Ok((changed.is_some() && should_audit, changed))
}
