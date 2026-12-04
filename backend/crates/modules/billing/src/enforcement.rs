use sqlx::PgPool;
use uuid::Uuid;

use crate::queries;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    SubscriptionStatus,
    TokenLimit,
    ConversationLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnforcementDecision {
    pub allowed: bool,
    pub reason: Option<PauseReason>,
}

pub async fn check(pool: &PgPool, tenant_id: Uuid) -> Result<EnforcementDecision, sqlx::Error> {
    check_at(pool, tenant_id, chrono::Utc::now()).await
}

/// The controlled-clock variant used by grace-period verification and tests.
pub async fn check_at(
    pool: &PgPool,
    tenant_id: Uuid,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<EnforcementDecision, sqlx::Error> {
    let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;

    // Serialize concurrent enforcement checks for this tenant via advisory lock.
    // Uses the lower 64 bits of tenant_id as the lock key.
    let lock_key = (tenant_id.as_u128() & 0xFFFF_FFFF_FFFF_FFFF) as i64;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key)
        .execute(tx.conn())
        .await?;

    let (start, end) = queries::current_period(now);
    let subscription = queries::effective_plan(pool, tenant_id).await?;

    if crate::domain::policy::subscription_pause(
        &subscription.status,
        subscription.past_due_since,
        subscription.cancel_scheduled_at,
        now,
    )
    .paused
    {
        tx.commit().await?;
        return Ok(EnforcementDecision {
            allowed: false,
            reason: Some(PauseReason::SubscriptionStatus),
        });
    }

    if let Some(limit) = subscription.plan.token_allowance {
        let tokens = queries::token_usage(pool, tenant_id, start, end).await?;
        if tokens >= limit {
            tx.commit().await?;
            return Ok(EnforcementDecision {
                allowed: false,
                reason: Some(PauseReason::TokenLimit),
            });
        }
    }

    if let Some(limit) = subscription.plan.conversation_allowance {
        let conversations = queries::conversation_usage(pool, tenant_id, start, end).await?;
        if conversations >= limit as i64 {
            tx.commit().await?;
            return Ok(EnforcementDecision {
                allowed: false,
                reason: Some(PauseReason::ConversationLimit),
            });
        }
    }

    tx.commit().await?;

    Ok(EnforcementDecision {
        allowed: true,
        reason: None,
    })
}
