//! Tenant-scoped PostgreSQL implementation of the preference storage port.

use async_trait::async_trait;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::email_channel::{
    application::preferences::{PreferenceStore, StoreError},
    domain::{
        kind::{EmailKind, Mode},
        preference::Choice,
    },
};

/// Preference storage backed by the caller's tenant Unit of Work connection.
pub struct PgPreferenceStore<'a> {
    conn: &'a mut PgConnection,
}

impl<'a> PgPreferenceStore<'a> {
    /// Wraps the connection of an already tenant-scoped Unit of Work.
    pub fn new(conn: &'a mut PgConnection) -> Self {
        Self { conn }
    }
}

fn decode_choices(
    rows: Vec<(String, bool, String)>,
) -> Result<Vec<(EmailKind, Choice)>, StoreError> {
    rows.into_iter()
        .map(|(kind, enabled, mode)| {
            let kind = EmailKind::parse(&kind).ok_or_else(|| {
                tracing::error!("database returned an unsupported notification email kind");
                StoreError
            })?;
            let mode = Mode::parse(&mode).ok_or_else(|| {
                tracing::error!("database returned an unsupported notification email mode");
                StoreError
            })?;
            Ok((kind, Choice { enabled, mode }))
        })
        .collect()
}

#[async_trait]
impl PreferenceStore for PgPreferenceStore<'_> {
    async fn member_choices(
        &mut self,
        tenant_id: Uuid,
        membership_id: Uuid,
    ) -> Result<Vec<(EmailKind, Choice)>, StoreError> {
        let rows = sqlx::query_as::<_, (String, bool, String)>(
            "SELECT kind, enabled, mode FROM notification_email_preferences \
             WHERE tenant_id = $1 AND membership_id = $2",
        )
        .bind(tenant_id)
        .bind(membership_id)
        .fetch_all(&mut *self.conn)
        .await
        .map_err(|error| {
            tracing::error!(%error, "read member notification email preferences failed");
            StoreError
        })?;
        decode_choices(rows)
    }

    async fn upsert_member_choices(
        &mut self,
        tenant_id: Uuid,
        membership_id: Uuid,
        choices: &[(EmailKind, Choice)],
    ) -> Result<(), StoreError> {
        for (kind, choice) in choices {
            sqlx::query(
                "INSERT INTO notification_email_preferences \
                    (tenant_id, membership_id, kind, enabled, mode) VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (tenant_id, membership_id, kind) DO UPDATE \
                    SET enabled = EXCLUDED.enabled, mode = EXCLUDED.mode, updated_at = now()",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .bind(kind.as_str())
            .bind(choice.enabled)
            .bind(choice.mode.as_str())
            .execute(&mut *self.conn)
            .await
            .map_err(|error| {
                tracing::error!(%error, "upsert member notification email preference failed");
                StoreError
            })?;
        }
        Ok(())
    }

    async fn tenant_choices(
        &mut self,
        tenant_id: Uuid,
    ) -> Result<Vec<(EmailKind, Choice)>, StoreError> {
        let rows = sqlx::query_as::<_, (String, bool, String)>(
            "SELECT kind, enabled, mode FROM notification_email_defaults WHERE tenant_id = $1",
        )
        .bind(tenant_id)
        .fetch_all(&mut *self.conn)
        .await
        .map_err(|error| {
            tracing::error!(%error, "read tenant notification email defaults failed");
            StoreError
        })?;
        decode_choices(rows)
    }

    async fn upsert_tenant_choices(
        &mut self,
        tenant_id: Uuid,
        updated_by_membership_id: Uuid,
        choices: &[(EmailKind, Choice)],
    ) -> Result<Vec<EmailKind>, StoreError> {
        let mut changed = Vec::new();
        for (kind, choice) in choices {
            let stored_kind: Option<String> = sqlx::query_scalar(
                "INSERT INTO notification_email_defaults \
                    (tenant_id, kind, enabled, mode, updated_by_membership_id) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (tenant_id, kind) DO UPDATE \
                    SET enabled = EXCLUDED.enabled, mode = EXCLUDED.mode, \
                        updated_by_membership_id = EXCLUDED.updated_by_membership_id, updated_at = now() \
                    WHERE notification_email_defaults.enabled IS DISTINCT FROM EXCLUDED.enabled \
                       OR notification_email_defaults.mode IS DISTINCT FROM EXCLUDED.mode \
                 RETURNING kind",
            )
            .bind(tenant_id)
            .bind(kind.as_str())
            .bind(choice.enabled)
            .bind(choice.mode.as_str())
            .bind(updated_by_membership_id)
            .fetch_optional(&mut *self.conn)
            .await
            .map_err(|error| {
                tracing::error!(%error, "upsert tenant notification email default failed");
                StoreError
            })?;
            if stored_kind.is_some() {
                changed.push(*kind);
            }
        }
        Ok(changed)
    }

    async fn current_address_is_suppressed(
        &mut self,
        tenant_id: Uuid,
        membership_id: Uuid,
        user_id: Uuid,
    ) -> Result<bool, StoreError> {
        let addresses = identity::directory::contact_addresses(&mut *self.conn, &[user_id])
            .await
            .map_err(|error| {
                tracing::error!(%error, "read current notification email address failed");
                StoreError
            })?;
        let Some(address) = addresses.get(&user_id) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM notification_email_suppressions \
             WHERE tenant_id = $1 AND membership_id = $2 AND address = $3::citext AND lifted_at IS NULL)",
        )
        .bind(tenant_id)
        .bind(membership_id)
        .bind(address)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(|error| {
            tracing::error!(%error, "read notification email suppression failed");
            StoreError
        })
    }
}
