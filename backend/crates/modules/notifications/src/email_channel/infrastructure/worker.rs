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
    pub attempts: i32,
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
    sqlx::query_as::<_, (Uuid, Uuid, String, String, i32)>(
        "SELECT id, tenant_id, kind, row_type, attempts FROM xtenant.notification_email_claim()",
    )
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(id, tenant_id, kind, row_type, attempts)| Claimed {
                id,
                tenant_id,
                kind,
                row_type,
                attempts,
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
        "delivery" => {
            process_delivery(
                pool,
                sender,
                cfg,
                now,
                claimed.tenant_id,
                claimed.id,
                claimed.attempts,
            )
            .await
        }
        "digest" => {
            super::digest::process_digest(
                pool,
                sender,
                cfg,
                now,
                claimed.tenant_id,
                claimed.id,
                claimed.attempts,
            )
            .await
        }
        unknown => {
            tracing::warn!(%unknown, id = %claimed.id, tenant_id = %claimed.tenant_id, "unknown notification email claim type");
            Ok(Outcome::NotClaimed)
        }
    }
}

/// Resolves an email link target through the owning module's tenant-scoped query interface.
pub async fn resolve_conversation_id(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    subject_type: &str,
    subject_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    match subject_type {
        "conversation" => {
            conversations::queries::conversation_id_for_notification(conn, tenant_id, subject_id)
                .await
        }
        "escalation" => {
            escalations::queries::conversation_id_for_notification(conn, tenant_id, subject_id)
                .await
        }
        "tool_request" => Ok(
            tools::queries::find_request_in_tx(conn, tenant_id, subject_id)
                .await?
                .map(|request| request.conversation_id),
        ),
        _ => Ok(None),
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
    claimed_attempts: i32,
) -> Result<Outcome, sqlx::Error> {
    let (kind_str, membership_id, attempts, title, body, conversation_id, address) = {
        let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let row = sqlx::query(
            "SELECT d.status, d.kind, d.membership_id, d.attempts, n.title, n.body, \
                    n.subject_type, n.subject_id, n.state, d.claimed_until \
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
        let row_attempts: i32 = row.try_get("attempts")?;
        let claimed_until: Option<DateTime<Utc>> = row.try_get("claimed_until")?;
        if status != "sending"
            || row_attempts != claimed_attempts
            || claimed_until.is_none_or(|until| until <= now)
        {
            return Ok(Outcome::NotClaimed);
        }

        let kind_str: String = row.try_get("kind")?;
        let kind = EmailKind::parse(&kind_str).ok_or_else(|| {
            sqlx::Error::Protocol("unsupported notification email kind".to_owned())
        })?;
        let membership_id: Uuid = row.try_get("membership_id")?;
        let attempts: i32 = row_attempts;
        let title: String = row.try_get("title")?;
        let body: Option<String> = row.try_get("body")?;
        let subject_id: Uuid = row.try_get("subject_id")?;
        let subject_type: String = row.try_get("subject_type")?;
        let Some(conversation_id) =
            resolve_conversation_id(uow.conn(), tenant_id, &subject_type, subject_id).await?
        else {
            return Ok(Outcome::NotClaimed);
        };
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
             WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
               AND attempts = $4 AND claimed_until > clock_timestamp()",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .bind(reason.as_str())
                .bind(claimed_attempts)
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
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                       AND attempts = $3 AND claimed_until > clock_timestamp()",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .bind(claimed_attempts)
                .execute(uow.conn())
                .await?;
                uow.commit().await?;
                tracing::info!(%delivery_id, %tenant_id, outcome = "digested", attempts, "notification email delivery decided");
                return Ok(Outcome::Digested);
            }
            Decision::SendNow => {}
        }
        let reserved = sqlx::query(
            "UPDATE notification_email_deliveries SET sent_at = $3 \
             WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
               AND attempts = $4 AND claimed_until > clock_timestamp()",
        )
        .bind(delivery_id)
        .bind(tenant_id)
        .bind(now)
        .bind(claimed_attempts)
        .execute(uow.conn())
        .await?;
        if reserved.rows_affected() == 0 {
            return Ok(Outcome::NotClaimed);
        }
        uow.commit().await?;
        (
            kind_str,
            membership_id,
            attempts.max(0) as u32,
            title,
            body.unwrap_or_default(),
            conversation_id,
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
            subject_id: conversation_id,
        },
        &Links {
            dashboard_base: &cfg.dashboard_base,
            unsubscribe_token: &token,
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

    let outcome = match result {
        email::EmailDeliveryStatus::Sent
        | email::EmailDeliveryStatus::Queued
        | email::EmailDeliveryStatus::Unconfigured => {
            let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            let updated = sqlx::query(
                "UPDATE notification_email_deliveries \
                 SET status = 'sent', sent_at = $3, claimed_until = NULL \
                 WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                   AND attempts = $4 AND claimed_until > clock_timestamp()",
            )
            .bind(delivery_id)
            .bind(tenant_id)
            .bind(now)
            .bind(claimed_attempts)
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
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                       AND attempts = $3 AND claimed_until > clock_timestamp()",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .bind(claimed_attempts)
                .execute(uow.conn())
                .await?
            } else {
                let available_at = now + retry::backoff(attempts, rand::random::<f64>());
                sqlx::query(
                    "UPDATE notification_email_deliveries \
                     SET status = 'retry', sent_at = NULL, available_at = $3, claimed_until = NULL \
                     WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                       AND attempts = $4 AND claimed_until > clock_timestamp()",
                )
                .bind(delivery_id)
                .bind(tenant_id)
                .bind(available_at)
                .bind(claimed_attempts)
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
                 WHERE id = $1 AND tenant_id = $2 AND status = 'sending' \
                   AND attempts = $3 AND claimed_until > clock_timestamp()",
            )
            .bind(delivery_id)
            .bind(tenant_id)
            .bind(claimed_attempts)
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
