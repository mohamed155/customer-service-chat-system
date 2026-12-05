//! Persistence for email delivery intents created with in-app notifications.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::email_channel::domain::kind::EmailKind;

/// Inserts pending email intents for newly created notifications.
pub async fn insert_email_intents(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    notifications: &[(Uuid, Uuid)],
    kind: EmailKind,
) -> Result<(), sqlx::Error> {
    if notifications.is_empty() {
        return Ok(());
    }

    let (notification_ids, membership_ids): (Vec<_>, Vec<_>) =
        notifications.iter().copied().unzip();
    sqlx::query(
        "INSERT INTO notification_email_deliveries \
         (tenant_id, notification_id, membership_id, kind, status) \
         SELECT $1, notification_id, membership_id, $4, 'pending' \
         FROM UNNEST($2::uuid[], $3::uuid[]) AS inserted(notification_id, membership_id) \
         ON CONFLICT (notification_id) DO NOTHING",
    )
    .bind(tenant_id)
    .bind(&notification_ids)
    .bind(&membership_ids)
    .bind(kind.as_str())
    .execute(conn)
    .await?;

    Ok(())
}
