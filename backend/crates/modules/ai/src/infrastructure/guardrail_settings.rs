use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::domain::guardrail_settings::{GuardrailSettings, SettingMode};

/// Load the tenant's settings through its RLS-bound unit of work. A missing row means defaults.
pub async fn load(pool: &PgPool, tenant_id: Uuid) -> sqlx::Result<GuardrailSettings> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result = sqlx::query_as::<_, (String, String, Vec<String>, bool, i32)>(
        "SELECT output_personal_data, output_links, link_allowlist, mask_provider_input, version \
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
            |(personal, links, hosts, mask_provider_input, version)| GuardrailSettings {
                output_personal_data: parse_mode(&personal),
                output_links: parse_mode(&links),
                link_allowlist: hosts,
                mask_provider_input,
                version,
            },
        )
    })
}

pub async fn upsert(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    settings: &GuardrailSettings,
    mask_provider_input: Option<bool>,
) -> sqlx::Result<Option<bool>> {
    let current: Option<i32> = sqlx::query_scalar(
        "SELECT version FROM ai_guardrail_settings WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?;

    match current {
        None if settings.version == 0 => {
            let inserted = sqlx::query_scalar::<_, bool>(
                "INSERT INTO ai_guardrail_settings \
                 (tenant_id, output_personal_data, output_links, link_allowlist, mask_provider_input) \
                 VALUES ($1, $2, $3, $4, COALESCE($5, FALSE)) \
                 ON CONFLICT (tenant_id) DO NOTHING RETURNING mask_provider_input",
            )
            .bind(tenant_id)
            .bind(settings.output_personal_data.as_str())
            .bind(settings.output_links.as_str())
            .bind(&settings.link_allowlist)
            .bind(mask_provider_input)
            .fetch_optional(&mut *conn)
            .await?;
            Ok(inserted)
        }
        Some(current_version) if current_version == settings.version => {
            let updated = sqlx::query_scalar::<_, bool>(
                "UPDATE ai_guardrail_settings SET output_personal_data = $2, output_links = $3, \
                 link_allowlist = $4, mask_provider_input = COALESCE($5, mask_provider_input), \
                 version = version + 1, updated_at = now() \
                 WHERE tenant_id = $1 AND version = $6 RETURNING mask_provider_input",
            )
            .bind(tenant_id)
            .bind(settings.output_personal_data.as_str())
            .bind(settings.output_links.as_str())
            .bind(&settings.link_allowlist)
            .bind(mask_provider_input)
            .bind(settings.version)
            .fetch_optional(&mut *conn)
            .await?;
            Ok(updated)
        }
        _ => Ok(None),
    }
}

fn parse_mode(value: &str) -> SettingMode {
    match value {
        "off" => SettingMode::Off,
        "block" => SettingMode::Block,
        _ => SettingMode::Redact,
    }
}
