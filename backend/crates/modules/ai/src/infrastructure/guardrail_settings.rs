use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::domain::guardrail_settings::{AbuseAction, GuardrailSettings, SettingMode};

/// Load the tenant's settings through its RLS-bound unit of work. A missing row means defaults.
pub async fn load(pool: &PgPool, tenant_id: Uuid) -> sqlx::Result<GuardrailSettings> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result = sqlx::query_as::<_, (String, String, Vec<String>, bool, String, Vec<String>, i32)>(
        "SELECT output_personal_data, output_links, link_allowlist, mask_provider_input, abuse_action, abuse_terms, version \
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
            |(personal, links, hosts, mask_provider_input, abuse_action, abuse_terms, version)| {
                GuardrailSettings {
                    output_personal_data: parse_mode(&personal),
                    output_links: parse_mode(&links),
                    link_allowlist: hosts,
                    mask_provider_input,
                    abuse_action: parse_abuse_action(&abuse_action),
                    abuse_terms,
                    version,
                }
            },
        )
    })
}

pub async fn upsert(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    settings: &GuardrailSettings,
    mask_provider_input: Option<bool>,
    abuse_action: Option<AbuseAction>,
    abuse_terms: Option<&[String]>,
) -> sqlx::Result<Option<(bool, String, Vec<String>)>> {
    let current: Option<i32> = sqlx::query_scalar(
        "SELECT version FROM ai_guardrail_settings WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?;

    match current {
        None if settings.version == 0 => {
            let inserted = sqlx::query_as::<_, (bool, String, Vec<String>)>(
                "INSERT INTO ai_guardrail_settings \
                 (tenant_id, output_personal_data, output_links, link_allowlist, mask_provider_input, abuse_action, abuse_terms) \
                 VALUES ($1, $2, $3, $4, COALESCE($5, FALSE), COALESCE($6, 'off'), COALESCE($7, '{}')) \
                 ON CONFLICT (tenant_id) DO NOTHING RETURNING mask_provider_input, abuse_action, abuse_terms",
            )
            .bind(tenant_id)
            .bind(settings.output_personal_data.as_str())
            .bind(settings.output_links.as_str())
            .bind(&settings.link_allowlist)
            .bind(mask_provider_input)
            .bind(abuse_action.map(AbuseAction::as_str))
            .bind(abuse_terms)
            .fetch_optional(&mut *conn)
            .await?;
            Ok(inserted)
        }
        Some(current_version) if current_version == settings.version => {
            let updated = sqlx::query_as::<_, (bool, String, Vec<String>)>(
                "UPDATE ai_guardrail_settings SET output_personal_data = $2, output_links = $3, \
                 link_allowlist = $4, mask_provider_input = COALESCE($5, mask_provider_input), \
                 abuse_action = COALESCE($6, abuse_action), abuse_terms = COALESCE($7, abuse_terms), \
                 version = version + 1, updated_at = now() \
                 WHERE tenant_id = $1 AND version = $8 RETURNING mask_provider_input, abuse_action, abuse_terms",
            )
            .bind(tenant_id)
            .bind(settings.output_personal_data.as_str())
            .bind(settings.output_links.as_str())
            .bind(&settings.link_allowlist)
            .bind(mask_provider_input)
            .bind(abuse_action.map(AbuseAction::as_str))
            .bind(abuse_terms)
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

fn parse_abuse_action(value: &str) -> AbuseAction {
    AbuseAction::parse(value).unwrap_or_default()
}
