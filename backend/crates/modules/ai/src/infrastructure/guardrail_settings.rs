use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::domain::guardrail_settings::{GuardrailSettings, SettingMode};

/// Load the tenant's settings through its RLS-bound unit of work. A missing row means defaults.
pub async fn load(pool: &PgPool, tenant_id: Uuid) -> sqlx::Result<GuardrailSettings> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result = sqlx::query_as::<_, (String, String, Vec<String>, i32)>(
        "SELECT output_personal_data, output_links, link_allowlist, version \
         FROM ai_guardrail_settings WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(uow.conn())
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result.map(|row| {
        row.map_or_else(
            GuardrailSettings::default,
            |(personal, links, hosts, version)| GuardrailSettings {
                output_personal_data: parse_mode(&personal),
                output_links: parse_mode(&links),
                link_allowlist: hosts,
                version,
            },
        )
    })
}

pub async fn upsert(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    settings: &GuardrailSettings,
) -> sqlx::Result<bool> {
    let current: Option<i32> = sqlx::query_scalar(
        "SELECT version FROM ai_guardrail_settings WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?;

    match current {
        None if settings.version == 0 => {
            let inserted = sqlx::query(
                "INSERT INTO ai_guardrail_settings \
                 (tenant_id, output_personal_data, output_links, link_allowlist) \
                 VALUES ($1, $2, $3, $4) ON CONFLICT (tenant_id) DO NOTHING",
            )
            .bind(tenant_id)
            .bind(settings.output_personal_data.as_str())
            .bind(settings.output_links.as_str())
            .bind(&settings.link_allowlist)
            .execute(&mut *conn)
            .await?;
            Ok(inserted.rows_affected() == 1)
        }
        Some(current_version) if current_version == settings.version => {
            let updated = sqlx::query(
                "UPDATE ai_guardrail_settings SET output_personal_data = $2, output_links = $3, \
                 link_allowlist = $4, version = version + 1, updated_at = now() \
                 WHERE tenant_id = $1 AND version = $5",
            )
            .bind(tenant_id)
            .bind(settings.output_personal_data.as_str())
            .bind(settings.output_links.as_str())
            .bind(&settings.link_allowlist)
            .bind(settings.version)
            .execute(&mut *conn)
            .await?;
            Ok(updated.rows_affected() == 1)
        }
        _ => Ok(false),
    }
}

fn parse_mode(value: &str) -> SettingMode {
    match value {
        "off" => SettingMode::Off,
        "block" => SettingMode::Block,
        _ => SettingMode::Redact,
    }
}
