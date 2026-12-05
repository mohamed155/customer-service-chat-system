//! One-at-a-time processing for claimed notification email deliveries.

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::email_channel::{
    application::preferences::PreferenceStore,
    domain::{
        decision::{self, Decision, DecisionInput, SkipReason},
        kind::EmailKind,
        preference,
        retry::{self, MAX_ATTEMPTS},
    },
    infrastructure::{
        preferences::PgPreferenceStore,
        templates::{self, Links, NotificationContent},
        unsubscribe_token::{self, TokenKeys},
    },
};

/// Runtime configuration for a single email delivery.
pub struct DeliveryConfig {
    pub hourly_cap: u32,
    pub dashboard_base: String,
    pub unsubscribe_keys: TokenKeys,
    pub unsubscribe_ttl_days: u32,
}

impl std::fmt::Debug for DeliveryConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DeliveryConfig")
            .field("hourly_cap", &self.hourly_cap)
            .field("dashboard_base", &self.dashboard_base)
            .field("unsubscribe_keys", &self.unsubscribe_keys)
            .field("unsubscribe_ttl_days", &self.unsubscribe_ttl_days)
            .finish()
    }
}

/// A row returned by the cross-tenant notification email claim function.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claimed {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub kind: String,
    pub row_type: String,
}

/// Result of handling a claimed delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Sent,
    Retried,
    Failed,
    Skipped(SkipReason),
    Digested,
    NotClaimed,
}

impl Outcome {
    pub(crate) const fn as_str(&self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Retried => "retried",
            Self::Failed => "failed",
            Self::Skipped(_) => "skipped",
            Self::Digested => "digested",
            Self::NotClaimed => "not_claimed",
        }
    }
}

/// Claims due delivery and digest rows through the audited cross-tenant function.
pub async fn claim_batch(pool: &PgPool) -> Result<Vec<Claimed>, sqlx::Error> {
    sqlx::query_as::<_, (Uuid, Uuid, String, String)>(
        "SELECT id, tenant_id, kind, row_type FROM xtenant.notification_email_claim()",
    )
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(id, tenant_id, kind, row_type)| Claimed {
                id,
                tenant_id,
                kind,
                row_type,
            })
            .collect()
    })
}

/// Dispatches a claimed email row to its delivery or digest processor.
pub async fn process_claimed(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &DeliveryConfig,
    now: DateTime<Utc>,
    claimed: &Claimed,
) -> Result<Outcome, sqlx::Error> {
    match claimed.row_type.as_str() {
        "delivery" => process_delivery(pool, sender, cfg, now, claimed.tenant_id, claimed.id).await,
        "digest" => {
            super::digest::process_digest(pool, sender, cfg, now, claimed.tenant_id, claimed.id)
                .await
        }
        unknown => {
            tracing::warn!(%unknown, id = %claimed.id, tenant_id = %claimed.tenant_id, "unknown notification email claim type");
            Ok(Outcome::NotClaimed)
        }
    }
}

/// Processes one delivery row. SMTP runs only after the decision transaction has committed.
pub async fn process_delivery(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &DeliveryConfig,
    now: DateTime<Utc>,
    tenant_id: Uuid,
    delivery_id: Uuid,
) -> Result<Outcome, sqlx::Error> {
    let (kind_str, membership_id, attempts, title, body, subject_id, address) = {
        let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let row = sqlx::query(
            "SELECT d.status, d.kind, d.membership_id, d.attempts, n.title, n.body, \
                    n.subject_id, n.state \
             FROM notification_email_deliveries d \
             JOIN notifications n ON n.id = d.notification_id AND n.tenant_id = d.tenant_id \
             WHERE d.id = $1 AND d.tenant_id = $2 \
             FOR UPDATE OF d",
        )
        .bind(delivery_id)
        .bind(tenant_id)
        .fetch_optional(uow.conn())
        .await?;
        let Some(row) = row else {
            return Ok(Outcome::NotClaimed);
        };
        let status: String = row.try_get("status")?;
        if status != "sending" {
            return Ok(Outcome::NotClaimed);
        }

        let kind_str: String = row.try_get("kind")?;
        let kind = EmailKind::parse(&kind_str).ok_or_else(|| {
            sqlx::Error::Protocol("unsupported notification email kind".to_owned())
        })?;
        let membership_id: Uuid = row.try_get("membership_id")?;
        let attempts: i32 = row.try_get("attempts")?;
        let title: String = row.try_get("title")?;
        let body: Option<String> = row.try_get("body")?;
        let subject_id: Uuid = row.try_get("subject_id")?;
        let notification_state: String = row.try_get("state")?;

        // Serialize policy decisions for one recipient so concurrent claims cannot exceed the cap.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text || ':' || $2::text, 0))",
        )
        .bind(tenant_id)
        .bind(membership_id)
        .execute(uow.conn())
        .await?;

        let member_active =
            tenancy::directory::is_active_member(uow.conn(), tenant_id, membership_id).await?;
        let user_id =
            tenancy::directory::membership_user_id(uow.conn(), tenant_id, membership_id).await?;
        let addresses = match user_id {
            Some(user_id) => identity::directory::contact_addresses(uow.conn(), &[user_id]).await?,
            None => std::collections::HashMap::new(),
        };
        let address = user_id.and_then(|user_id| addresses.get(&user_id).cloned());
        let address_valid = address.as_deref().is_some_and(decision::address_is_valid);
        let address_suppressed = match address.as_deref() {
            Some(address) => {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT 1 FROM notification_email_suppressions \
                     WHERE tenant_id = $1 AND membership_id = $2 \
                       AND address = $3::citext AND lifted_at IS NULL)",
                )
                .bind(tenant_id)
                .bind(membership_id)
                .bind(address)
                .fetch_one(uow.conn())
                .await?
            }
            None => false,
        };

        let choice = {
            let mut store = PgPreferenceStore::new(uow.conn());
            let member_choices = store
                .member_choices(tenant_id, membership_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            let tenant_choices = store
                .tenant_choices(tenant_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            preference::resolve(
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
        };

        let sent_in_last_hour: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM notification_email_deliveries \
             WHERE tenant_id = $1 AND membership_id = $2 AND sent_at > $3 AND id <> $4",
        )
        .bind(tenant_id)
        .bind(membership_id)
        .bind(now - Duration::hours(1))
        .bind(delivery_id)
        .fetch_one(uow.conn())
        .await?;
        let result = decision::decide(&DecisionInput {
            member_active,
            address_valid,
            address_suppressed,
            item_resolved: notification_state == "resolved",
            choice,
            sent_in_last_hour: u32::try_from(sent_in_last_hour).unwrap_or(u32::MAX),
            hourly_cap: cfg.hourly_cap,
        });

        match result {
            Decision::Skip(reason) => {
                sqlx::query(
                    "UPDATE notification_email_deliveries \
                     SET status = 'skipped', skip_reason = $3, claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .bind(reason.as_str())
                .execute(uow.conn())
                .await?;
                uow.commit().await?;
                tracing::info!(%delivery_id, %tenant_id, outcome = "skipped", attempts, "notification email delivery decided");
                return Ok(Outcome::Skipped(reason));
            }
            Decision::Digest => {
                sqlx::query(
                    "UPDATE notification_email_deliveries \
                     SET status = 'digest_pending', claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .execute(uow.conn())
                .await?;
                uow.commit().await?;
                tracing::info!(%delivery_id, %tenant_id, outcome = "digested", attempts, "notification email delivery decided");
                return Ok(Outcome::Digested);
            }
            Decision::SendNow => {}
        }
        sqlx::query(
            "UPDATE notification_email_deliveries SET sent_at = $3 \
             WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
        )
        .bind(delivery_id)
        .bind(tenant_id)
        .bind(now)
        .execute(uow.conn())
        .await?;
        uow.commit().await?;
        (
            kind_str,
            membership_id,
            attempts.max(0) as u32,
            title,
            body.unwrap_or_default(),
            subject_id,
            address,
        )
    };

    let kind = EmailKind::parse(&kind_str)
        .ok_or_else(|| sqlx::Error::Protocol("unsupported notification email kind".to_owned()))?;
    let address = address.ok_or_else(|| {
        sqlx::Error::Protocol("recipient address missing after send decision".to_owned())
    })?;
    let claims = unsubscribe_token::claims_for(
        tenant_id,
        membership_id,
        kind,
        now,
        cfg.unsubscribe_ttl_days,
    );
    let token = unsubscribe_token::sign(&cfg.unsubscribe_keys, &claims);
    let rendered = templates::render_notification(
        &NotificationContent {
            kind,
            title: &title,
            body: &body,
            subject_id,
        },
        &Links {
            dashboard_base: &cfg.dashboard_base,
            unsubscribe_token: &token,
        },
    );
    let result = sender
        .send(email::EmailMessage {
            to: address.clone(),
            extra_headers: rendered.headers,
            subject: rendered.subject,
            body_text: rendered.text,
            body_html: Some(rendered.html),
        })
        .await;

    let outcome = match result {
        email::EmailDeliveryStatus::Sent
        | email::EmailDeliveryStatus::Queued
        | email::EmailDeliveryStatus::Unconfigured => {
            let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            let updated = sqlx::query(
                "UPDATE notification_email_deliveries \
                 SET status = 'sent', sent_at = $3, claimed_until = NULL \
                 WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
            )
            .bind(delivery_id)
            .bind(tenant_id)
            .bind(now)
            .execute(uow.conn())
            .await?;
            uow.commit().await?;
            if updated.rows_affected() > 0 {
                Outcome::Sent
            } else {
                Outcome::NotClaimed
            }
        }
        email::EmailDeliveryStatus::Failed(_) => {
            let terminal = attempts >= MAX_ATTEMPTS;
            let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            let updated = if terminal {
                sqlx::query(
                    "UPDATE notification_email_deliveries \
                     SET status = 'failed', sent_at = NULL, claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .execute(uow.conn())
                .await?
            } else {
                let available_at = now + retry::backoff(attempts, rand::random::<f64>());
                sqlx::query(
                    "UPDATE notification_email_deliveries \
                     SET status = 'retry', sent_at = NULL, available_at = $3, claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .bind(available_at)
                .execute(uow.conn())
                .await?
            };
            uow.commit().await?;
            if updated.rows_affected() == 0 {
                Outcome::NotClaimed
            } else if terminal {
                Outcome::Failed
            } else {
                Outcome::Retried
            }
        }
        email::EmailDeliveryStatus::Rejected(_) => {
            let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            let updated = sqlx::query(
                "UPDATE notification_email_deliveries \
                 SET status = 'failed', sent_at = NULL, claimed_until = NULL \
                 WHERE id = $1 AND tenant_id = $2 AND status = 'sending'",
            )
            .bind(delivery_id)
            .bind(tenant_id)
            .execute(uow.conn())
            .await?;
            if updated.rows_affected() > 0 {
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
                    let details = serde_json::json!({ "kind": kind.as_str() });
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
                uow.commit().await?;
                Outcome::Failed
            } else {
                uow.commit().await?;
                Outcome::NotClaimed
            }
        }
    };
    tracing::info!(%delivery_id, %tenant_id, outcome = outcome.as_str(), attempts, "notification email delivery processed");
    Ok(outcome)
}
