//! Creation and delivery of daily notification digests.

use std::collections::HashMap;

use chrono::{DateTime, Timelike, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::email_channel::{
    application::preferences::PreferenceStore,
    domain::{
        decision, digest as digest_domain,
        kind::EmailKind,
        preference,
        retry::{self, MAX_ATTEMPTS},
    },
    infrastructure::{
        preferences::PgPreferenceStore,
        templates::{self, DigestItem, DigestLinks},
        unsubscribe_token,
        worker::{DeliveryConfig, Outcome},
    },
};

/// Creates due digests for every live tenant and returns the number inserted.
pub async fn create_due_digests(
    pool: &PgPool,
    now: DateTime<Utc>,
    digest_hour_utc: u8,
) -> Result<u64, sqlx::Error> {
    if now.hour() < u32::from(digest_hour_utc) {
        return Ok(0);
    }
    let tenants = tenancy::directory::live_tenant_ids(pool).await?;
    let mut created = 0;

    for tenant_id in tenants {
        let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let members = sqlx::query_scalar::<_, Uuid>(
            "SELECT DISTINCT membership_id FROM notification_email_deliveries \
             WHERE tenant_id = $1 AND status = 'digest_pending' ORDER BY membership_id",
        )
        .bind(tenant_id)
        .fetch_all(uow.conn())
        .await?;

        for membership_id in members {
            sqlx::query(
                "SELECT pg_advisory_xact_lock(hashtextextended($1::text || ':digest:' || $2::text, 0))",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .execute(uow.conn())
            .await?;

            let last_day: Option<chrono::NaiveDate> = sqlx::query_scalar(
                "SELECT max(digest_day) FROM notification_email_digests \
                 WHERE tenant_id = $1 AND membership_id = $2",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .fetch_one(uow.conn())
            .await?;
            let Some(digest_day) = digest_domain::digest_due(now, digest_hour_utc, last_day) else {
                continue;
            };

            sqlx::query(
                "UPDATE notification_email_deliveries d \
                 SET status = 'skipped', skip_reason = 'item_resolved', claimed_until = NULL \
                 FROM notifications n \
                 WHERE d.tenant_id = $1 AND d.membership_id = $2 \
                   AND d.status = 'digest_pending' AND n.tenant_id = d.tenant_id \
                   AND n.id = d.notification_id AND n.state = 'resolved'",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .execute(uow.conn())
            .await?;

            let (member_choices, tenant_choices) = {
                let mut store = PgPreferenceStore::new(uow.conn());
                let member_choices = store
                    .member_choices(tenant_id, membership_id)
                    .await
                    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
                let tenant_choices = store
                    .tenant_choices(tenant_id)
                    .await
                    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
                (member_choices, tenant_choices)
            };
            let pending = sqlx::query_as::<_, (Uuid, String)>(
                "SELECT d.id, d.kind FROM notification_email_deliveries d \
                 JOIN notifications n ON n.id = d.notification_id AND n.tenant_id = d.tenant_id \
                 WHERE d.tenant_id = $1 AND d.membership_id = $2 \
                   AND d.status = 'digest_pending' AND d.digest_id IS NULL AND n.state <> 'resolved' \
                 FOR UPDATE OF d",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .fetch_all(uow.conn())
            .await?;
            let mut eligible_ids = Vec::new();
            for (delivery_id, kind_str) in pending {
                let kind = EmailKind::parse(&kind_str).ok_or_else(|| {
                    sqlx::Error::Protocol("unsupported notification email kind".to_owned())
                })?;
                let enabled = preference::resolve(
                    kind,
                    member_choices
                        .iter()
                        .find(|(candidate, _)| *candidate == kind)
                        .map(|(_, choice)| *choice),
                    tenant_choices
                        .iter()
                        .find(|(candidate, _)| *candidate == kind)
                        .map(|(_, choice)| *choice),
                )
                .0
                .enabled;
                if !enabled {
                    sqlx::query(
                        "UPDATE notification_email_deliveries \
                         SET status = 'skipped', skip_reason = 'preference_off', claimed_until = NULL \
                         WHERE id = $1 AND tenant_id = $2 AND membership_id = $3 \
                           AND status = 'digest_pending' AND digest_id IS NULL",
                    )
                    .bind(delivery_id)
                    .bind(tenant_id)
                    .bind(membership_id)
                    .execute(uow.conn())
                    .await?;
                } else {
                    eligible_ids.push(delivery_id);
                }
            }

            let item_count = i32::try_from(eligible_ids.len())
                .map_err(|_| sqlx::Error::Protocol("digest item count overflow".to_owned()))?;
            if eligible_ids.is_empty() {
                continue;
            }

            let digest_id = sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO notification_email_digests \
                 (tenant_id, membership_id, digest_day, status, item_count) \
                 VALUES ($1, $2, $3, 'sending', $4) \
                 ON CONFLICT (tenant_id, membership_id, digest_day) DO NOTHING RETURNING id",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .bind(digest_day)
            .bind(item_count)
            .fetch_optional(uow.conn())
            .await?;
            let Some(digest_id) = digest_id else {
                continue;
            };

            sqlx::query(
                "UPDATE notification_email_deliveries d SET digest_id = $3 \
                 WHERE d.tenant_id = $1 AND d.membership_id = $2 \
                   AND d.id = ANY($4) AND d.status = 'digest_pending' AND d.digest_id IS NULL",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .bind(digest_id)
            .bind(&eligible_ids)
            .execute(uow.conn())
            .await?;
            created += 1;
        }
        uow.commit().await?;
    }
    Ok(created)
}

/// Processes one claimed digest. The mail provider is called only after the first transaction commits.
pub async fn process_digest(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &DeliveryConfig,
    now: DateTime<Utc>,
    tenant_id: Uuid,
    digest_id: Uuid,
    claimed_attempts: i32,
) -> Result<Outcome, sqlx::Error> {
    let (membership_id, attempts, address, items) = {
        let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let row = sqlx::query(
            "SELECT status, claimed_until, membership_id, attempts FROM notification_email_digests \
             WHERE id = $1 AND tenant_id = $2 FOR UPDATE",
        )
        .bind(digest_id)
        .bind(tenant_id)
        .fetch_optional(uow.conn())
        .await?;
        let Some(row) = row else {
            return Ok(Outcome::NotClaimed);
        };
        let status: String = row.try_get("status")?;
        let claimed_until: Option<DateTime<Utc>> = row.try_get("claimed_until")?;
        if status != "sending"
            || row.try_get::<i32, _>("attempts")? != claimed_attempts
            || claimed_until.is_none_or(|until| until <= now)
        {
            return Ok(Outcome::NotClaimed);
        }
        let membership_id: Uuid = row.try_get("membership_id")?;
        let attempts: i32 = claimed_attempts;

        let member_active =
            tenancy::directory::is_active_member(uow.conn(), tenant_id, membership_id).await?;
        let user_id =
            tenancy::directory::membership_user_id(uow.conn(), tenant_id, membership_id).await?;
        let addresses = match user_id {
            Some(id) => identity::directory::contact_addresses(uow.conn(), &[id]).await?,
            None => HashMap::new(),
        };
        let address = user_id.and_then(|id| addresses.get(&id).cloned());
        let reason = if !member_active {
            Some(SkipReason::MemberInactive)
        } else if !address.as_deref().is_some_and(decision::address_is_valid) {
            Some(SkipReason::AddressInvalid)
        } else {
            let suppressed = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM notification_email_suppressions \
                 WHERE tenant_id = $1 AND membership_id = $2 AND address = $3::citext \
                   AND lifted_at IS NULL)",
            )
            .bind(tenant_id)
            .bind(membership_id)
            .bind(address.as_deref().unwrap_or_default())
            .fetch_one(uow.conn())
            .await?;
            suppressed.then_some(SkipReason::AddressSuppressed)
        };
        if let Some(reason) = reason {
            fail_digest_and_deliveries(uow.conn(), tenant_id, digest_id, reason).await?;
            uow.commit().await?;
            tracing::info!(%digest_id, %tenant_id, outcome = "skipped", attempts, "notification email digest decided");
            return Ok(Outcome::Skipped(reason));
        }

        let rows = sqlx::query(
            "SELECT d.id, d.kind, n.title, n.subject_type, n.subject_id, n.state \
             FROM notification_email_deliveries d \
             JOIN notifications n ON n.id = d.notification_id AND n.tenant_id = d.tenant_id \
             WHERE d.tenant_id = $1 AND d.digest_id = $2 AND d.status = 'digest_pending' \
             ORDER BY d.created_at, d.id FOR UPDATE OF d",
        )
        .bind(tenant_id)
        .bind(digest_id)
        .fetch_all(uow.conn())
        .await?;
        let (member_choices, tenant_choices) = {
            let mut store = PgPreferenceStore::new(uow.conn());
            let member_choices = store
                .member_choices(tenant_id, membership_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            let tenant_choices = store
                .tenant_choices(tenant_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            (member_choices, tenant_choices)
        };
        let mut items = Vec::new();
        for row in rows {
            let delivery_id: Uuid = row.try_get("id")?;
            let state: String = row.try_get("state")?;
            if state == "resolved" {
                sqlx::query(
                    "UPDATE notification_email_deliveries SET status = 'skipped', \
                     skip_reason = 'item_resolved', claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'digest_pending'",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .execute(uow.conn())
                .await?;
                continue;
            }
            let kind_str: String = row.try_get("kind")?;
            let kind = EmailKind::parse(&kind_str).ok_or_else(|| {
                sqlx::Error::Protocol("unsupported notification email kind".to_owned())
            })?;
            let enabled = preference::resolve(
                kind,
                member_choices
                    .iter()
                    .find(|(candidate, _)| *candidate == kind)
                    .map(|(_, choice)| *choice),
                tenant_choices
                    .iter()
                    .find(|(candidate, _)| *candidate == kind)
                    .map(|(_, choice)| *choice),
            )
            .0
            .enabled;
            if !enabled {
                sqlx::query(
                    "UPDATE notification_email_deliveries SET status = 'skipped', \
                     skip_reason = 'preference_off', claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'digest_pending'",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .execute(uow.conn())
                .await?;
                continue;
            }
            let subject_type: String = row.try_get("subject_type")?;
            let subject_id: Uuid = row.try_get("subject_id")?;
            let Some(conversation_id) = super::worker::resolve_conversation_id(
                uow.conn(),
                tenant_id,
                &subject_type,
                subject_id,
            )
            .await?
            else {
                return Ok(Outcome::NotClaimed);
            };
            items.push(OwnedDigestItem {
                kind,
                title: row.try_get("title")?,
                subject_id: conversation_id,
            });
        }
        if items.is_empty() {
            sqlx::query(
                "UPDATE notification_email_digests SET status = 'sent', sent_at = $3, claimed_until = NULL \
                 WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                   AND attempts = $4 AND claimed_until > clock_timestamp()",
            )
            .bind(digest_id)
            .bind(tenant_id)
            .bind(now)
            .bind(claimed_attempts)
            .execute(uow.conn())
            .await?;
            uow.commit().await?;
            tracing::info!(%digest_id, %tenant_id, outcome = "skipped", attempts, "notification email digest decided");
            return Ok(Outcome::Skipped(SkipReason::ItemResolved));
        }
        uow.commit().await?;
        (membership_id, attempts.max(0) as u32, address, items)
    };

    let address = address.ok_or_else(|| {
        sqlx::Error::Protocol("recipient address missing after digest decision".to_owned())
    })?;
    let tokens = EmailKind::ALL
        .into_iter()
        .filter(|kind| items.iter().any(|item| item.kind == *kind))
        .map(|kind| {
            let claims = unsubscribe_token::claims_for(
                tenant_id,
                membership_id,
                kind,
                now,
                cfg.unsubscribe_ttl_days,
            );
            (
                kind,
                unsubscribe_token::sign(&cfg.unsubscribe_keys, &claims),
            )
        })
        .collect::<Vec<_>>();
    let rendered = templates::render_digest(
        &items
            .iter()
            .map(|item| DigestItem {
                kind: item.kind,
                title: &item.title,
                subject_id: item.subject_id,
            })
            .collect::<Vec<_>>(),
        &DigestLinks {
            dashboard_base: &cfg.dashboard_base,
            tokens: &tokens,
        },
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10 * 60),
        sender.send(email::EmailMessage {
            to: address.clone(),
            extra_headers: rendered.headers,
            subject: rendered.subject,
            body_text: rendered.text,
            body_html: Some(rendered.html),
        }),
    )
    .await
    .unwrap_or_else(|_| email::EmailDeliveryStatus::Failed("send timeout".to_owned()));

    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let outcome = match result {
        email::EmailDeliveryStatus::Sent
        | email::EmailDeliveryStatus::Queued
        | email::EmailDeliveryStatus::Unconfigured => {
            let updated = sqlx::query(
                "UPDATE notification_email_digests SET status = 'sent', sent_at = $3, claimed_until = NULL \
                 WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                   AND attempts = $4 AND claimed_until > clock_timestamp()",
            ).bind(digest_id).bind(tenant_id).bind(Utc::now()).bind(claimed_attempts).execute(uow.conn()).await?;
            if updated.rows_affected() == 0 {
                Outcome::NotClaimed
            } else {
                sqlx::query("UPDATE notification_email_deliveries SET status = 'sent', claimed_until = NULL WHERE tenant_id = $1 AND digest_id = $2 AND status = 'digest_pending'")
                    .bind(tenant_id).bind(digest_id).execute(uow.conn()).await?;
                Outcome::Sent
            }
        }
        email::EmailDeliveryStatus::Failed(_) => {
            let terminal = attempts >= MAX_ATTEMPTS;
            let updated = if terminal {
                sqlx::query("UPDATE notification_email_digests SET status = 'failed', claimed_until = NULL WHERE id = $1 AND tenant_id = $2 AND status = 'sending' AND attempts = $3 AND claimed_until > clock_timestamp()")
                    .bind(digest_id).bind(tenant_id).bind(claimed_attempts).execute(uow.conn()).await?
            } else {
                let available_at = now + retry::backoff(attempts, rand::random::<f64>());
                sqlx::query("UPDATE notification_email_digests SET status = 'retry', available_at = $3, claimed_until = NULL WHERE id = $1 AND tenant_id = $2 AND status = 'sending' AND attempts = $4 AND claimed_until > clock_timestamp()")
                    .bind(digest_id).bind(tenant_id).bind(available_at).bind(claimed_attempts).execute(uow.conn()).await?
            };
            if updated.rows_affected() == 0 {
                Outcome::NotClaimed
            } else if terminal {
                sqlx::query("UPDATE notification_email_deliveries SET status = 'failed', claimed_until = NULL WHERE tenant_id = $1 AND digest_id = $2 AND status = 'digest_pending'")
                    .bind(tenant_id).bind(digest_id).execute(uow.conn()).await?;
                Outcome::Failed
            } else {
                Outcome::Retried
            }
        }
        email::EmailDeliveryStatus::Rejected(_) => {
            let updated = sqlx::query("UPDATE notification_email_digests SET status = 'failed', claimed_until = NULL WHERE id = $1 AND tenant_id = $2 AND status = 'sending' AND attempts = $3 AND claimed_until > clock_timestamp()")
                .bind(digest_id).bind(tenant_id).bind(claimed_attempts).execute(uow.conn()).await?;
            if updated.rows_affected() == 0 {
                Outcome::NotClaimed
            } else {
                sqlx::query("UPDATE notification_email_deliveries SET status = 'failed', claimed_until = NULL WHERE tenant_id = $1 AND digest_id = $2 AND status = 'digest_pending'")
                    .bind(tenant_id).bind(digest_id).execute(uow.conn()).await?;
                let suppression_id = sqlx::query_scalar::<_, Uuid>(
                    "INSERT INTO notification_email_suppressions \
                     (tenant_id, membership_id, address, reason) \
                     VALUES ($1, $2, $3, 'permanent_failure') \
                     ON CONFLICT (tenant_id, membership_id, address) WHERE lifted_at IS NULL \
                     DO NOTHING RETURNING id",
                )
                .bind(tenant_id)
                .bind(membership_id)
                .bind(&address)
                .fetch_optional(uow.conn())
                .await?;
                if let Some(suppression_id) = suppression_id {
                    let resource_id = suppression_id.to_string();
                    let details = serde_json::json!({ "kind": "digest" });
                    audit_log::record_in_tx(
                        uow.conn(),
                        "notification_email.suppressed",
                        None,
                        Some(tenant_id),
                        "notification_email_suppression",
                        Some(&resource_id),
                        &details,
                    )
                    .await?;
                }
                Outcome::Failed
            }
        }
    };
    uow.commit().await?;
    tracing::info!(%digest_id, %tenant_id, outcome = outcome.as_str(), attempts, "notification email digest processed");
    Ok(outcome)
}

#[derive(Debug)]
struct OwnedDigestItem {
    kind: EmailKind,
    title: String,
    subject_id: Uuid,
}

async fn fail_digest_and_deliveries(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    digest_id: Uuid,
    reason: SkipReason,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE notification_email_digests SET status = 'failed', claimed_until = NULL WHERE id = $1 AND tenant_id = $2 AND status = 'sending'")
        .bind(digest_id).bind(tenant_id).execute(&mut *conn).await?;
    sqlx::query("UPDATE notification_email_deliveries SET status = 'skipped', skip_reason = $3, claimed_until = NULL WHERE tenant_id = $1 AND digest_id = $2 AND status = 'digest_pending'")
        .bind(tenant_id).bind(digest_id).bind(reason.as_str()).execute(&mut *conn).await?;
    Ok(())
}

use crate::email_channel::domain::decision::SkipReason;
