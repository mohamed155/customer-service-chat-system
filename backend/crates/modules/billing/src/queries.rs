use chrono::{DateTime, Datelike, NaiveDate, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::model;

#[derive(Debug, Clone)]
pub struct EffectivePlan {
    pub plan: model::PlanDto,
    pub status: String,
    pub source: String,
    pub past_due_since: Option<DateTime<Utc>>,
    pub cancel_scheduled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct TenantLifecycle {
    pub next_billed_at: Option<DateTime<Utc>>,
    pub cancel_scheduled_at: Option<DateTime<Utc>>,
    pub pending_change: Option<model::PendingPlanDto>,
    pub any_purchasable_plan: bool,
}

type TenantLifecycleRow = (
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<Uuid>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    bool,
    Option<DateTime<Utc>>,
);

pub async fn tenant_lifecycle(pool: &PgPool, tenant_id: Uuid) -> sqlx::Result<TenantLifecycle> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let row: sqlx::Result<Option<TenantLifecycleRow>> = sqlx::query_as(
        "SELECT s.next_billed_at,s.cancel_scheduled_at,s.pending_plan_id,p.name, \
                s.pending_plan_effective_at,s.pending_plan_confirmed_at, \
                EXISTS(SELECT 1 FROM billing_plans purchasable WHERE purchasable.status='active' AND purchasable.provider_price_id IS NOT NULL), \
                s.pending_plan_undo_requested_at \
         FROM tenant_subscriptions s LEFT JOIN billing_plans p ON p.id=s.pending_plan_id \
         WHERE s.tenant_id=$1",
    )
    .bind(tenant_id)
    .fetch_optional(work.conn())
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            let purchasable = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM billing_plans WHERE status='active' AND provider_price_id IS NOT NULL)",
            )
            .fetch_one(work.conn())
            .await?;
            (None, None, None, None, None, None, purchasable, None)
        }
        Err(error) => return Err(error),
    };
    work.commit().await?;
    let _undo_reservation = row.7; // Exposed in the row shape but intentionally ignored by lifecycle reads.
    let now = Utc::now();
    let pending_change = match (row.2, row.3, row.4) {
        (Some(plan_id), Some(plan_name), Some(effective_at))
            if effective_at > now || row.5.is_some() =>
        {
            Some(model::PendingPlanDto {
                plan_id,
                plan_name,
                effective_at,
                confirmed: row.5.is_some(),
            })
        }
        _ => None,
    };
    Ok(TenantLifecycle {
        next_billed_at: row.0,
        cancel_scheduled_at: row.1,
        pending_change,
        any_purchasable_plan: row.6,
    })
}

/// The calendar month `now` falls in, as `[start, end)` in UTC.
// The dates are the 1st of a month at midnight, always valid. Only a year beyond chrono's range
// (262142) could make `from_ymd_opt` return `None`, and `now` itself is already inside it.
#[allow(clippy::unwrap_used)]
pub fn current_period(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc();
    let end = if now.month() == 12 {
        NaiveDate::from_ymd_opt(now.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(now.year(), now.month() + 1, 1)
    }
    .unwrap()
    .and_hms_opt(0, 0, 0)
    .unwrap()
    .and_utc();
    (start, end)
}

pub async fn effective_plan(pool: &PgPool, tenant_id: Uuid) -> sqlx::Result<EffectivePlan> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<EffectivePlan> = async {
        let row = sqlx::query_as::<
            _,
            (
                Uuid,
                String,
                i32,
                Option<i64>,
                Option<i32>,
                bool,
                String,
                Option<String>,
                String,
                String,
                Option<DateTime<Utc>>,
                Option<DateTime<Utc>>,
            ),
        >(
            r#"
        SELECT p.id, p.name, p.monthly_price_cents, p.token_allowance,
               p.conversation_allowance, p.is_default, p.status,p.provider_price_id,
               s.status AS subscription_status, s.source, s.past_due_since,s.cancel_scheduled_at
        FROM tenant_subscriptions s
        JOIN billing_plans p ON p.id = s.plan_id
        WHERE s.tenant_id = $1
        "#,
        )
        .bind(tenant_id)
        .fetch_optional(uow.conn())
        .await?;

        if let Some((
            id,
            name,
            monthly_price_cents,
            token_allowance,
            conversation_allowance,
            is_default,
            status,
            provider_price_id,
            subscription_status,
            source,
            past_due_since,
            cancel_scheduled_at,
        )) = row
        {
            Ok(EffectivePlan {
                plan: model::PlanDto {
                    id,
                    name,
                    monthly_price_cents,
                    token_allowance,
                    conversation_allowance,
                    is_default,
                    status,
                    provider_price_id,
                },
                status: subscription_status,
                source,
                past_due_since,
                cancel_scheduled_at,
            })
        } else {
            let default = sqlx::query_as::<_, model::PlanDto>(
                r#"
            SELECT id, name, monthly_price_cents, token_allowance,
                   conversation_allowance, is_default, status,provider_price_id
            FROM billing_plans
            WHERE is_default = true
            LIMIT 1
            "#,
            )
            .fetch_one(uow.conn())
            .await?;

            Ok(EffectivePlan {
                plan: default,
                status: "active".into(),
                source: "manual".into(),
                past_due_since: None,
                cancel_scheduled_at: None,
            })
        }
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn token_usage(
    pool: &PgPool,
    tenant_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> sqlx::Result<i64> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<i64> = async {
        sqlx::query_scalar::<_, i64>(
            r#"
        SELECT COALESCE(SUM(COALESCE(input_tokens, 0) + COALESCE(output_tokens, 0)), 0)::BIGINT
        FROM ai_usage_records
        WHERE tenant_id = $1 AND created_at >= $2 AND created_at < $3
        "#,
        )
        .bind(tenant_id)
        .bind(start)
        .bind(end)
        .fetch_one(uow.conn())
        .await
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn conversation_usage(
    pool: &PgPool,
    tenant_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> sqlx::Result<i64> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<i64> = async {
        sqlx::query_scalar::<_, i64>(
            r#"
        SELECT COUNT(*)::BIGINT FROM conversations
        WHERE tenant_id = $1 AND created_at >= $2 AND created_at < $3 AND deleted_at IS NULL
        "#,
        )
        .bind(tenant_id)
        .bind(start)
        .bind(end)
        .fetch_one(uow.conn())
        .await
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

// ── T040: Platform plan catalog / subscription queries ─────────────────────

pub async fn list_plans(pool: &PgPool) -> sqlx::Result<Vec<model::PlanDto>> {
    sqlx::query_as::<_, model::PlanDto>(
        "SELECT id, name, monthly_price_cents, token_allowance, conversation_allowance, \
         is_default, status,provider_price_id FROM billing_plans ORDER BY created_at ASC",
    )
    .fetch_all(pool)
    .await
}

pub async fn create_plan(
    tx: &mut Transaction<'_, Postgres>,
    req: &model::CreatePlanRequest,
) -> sqlx::Result<model::PlanDto> {
    sqlx::query_as::<_, model::PlanDto>(
        "INSERT INTO billing_plans (name, monthly_price_cents, token_allowance, \
         conversation_allowance, is_default, status) \
         VALUES ($1, $2, $3, $4, false, 'active') \
         RETURNING id, name, monthly_price_cents, token_allowance, \
         conversation_allowance, is_default, status,provider_price_id",
    )
    .bind(&req.name)
    .bind(req.monthly_price_cents)
    .bind(req.token_allowance)
    .bind(req.conversation_allowance)
    .fetch_one(&mut **tx)
    .await
}

pub async fn plan_by_id(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<Option<model::PlanDto>> {
    sqlx::query_as::<_, model::PlanDto>(
        "SELECT id, name, monthly_price_cents, token_allowance, conversation_allowance, \
         is_default, status,provider_price_id FROM billing_plans WHERE id = $1",
    )
    .bind(plan_id)
    .fetch_optional(pool)
    .await
}

pub async fn plan_by_id_for_update(
    tx: &mut Transaction<'_, Postgres>,
    plan_id: Uuid,
) -> sqlx::Result<Option<model::PlanDto>> {
    sqlx::query_as::<_, model::PlanDto>(
        "SELECT id, name, monthly_price_cents, token_allowance, conversation_allowance, \
         is_default, status,provider_price_id FROM billing_plans WHERE id = $1 FOR UPDATE",
    )
    .bind(plan_id)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn set_plan_status(
    tx: &mut Transaction<'_, Postgres>,
    plan_id: Uuid,
    status: &str,
) -> sqlx::Result<model::PlanDto> {
    sqlx::query_as::<_, model::PlanDto>(
        "UPDATE billing_plans SET status = $1 WHERE id = $2 \
         RETURNING id, name, monthly_price_cents, token_allowance, \
         conversation_allowance, is_default, status,provider_price_id",
    )
    .bind(status)
    .bind(plan_id)
    .fetch_one(&mut **tx)
    .await
}

/// Every tenant's subscription, for the platform billing page. Spans tenants, so it goes through
/// the audited function `xtenant.platform_subscriptions_list`.
pub async fn list_subscriptions(pool: &PgPool) -> sqlx::Result<Vec<model::SubscriptionRowDto>> {
    let rows = sqlx::query_as::<_, (Uuid, String, Uuid, String, bool, String, bool)>(
        "SELECT tenant_id, tenant_name, plan_id, plan_name, plan_is_default, status, explicit \
         FROM xtenant.platform_subscriptions_list()",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(tenant_id, tenant_name, plan_id, plan_name, plan_is_default, status, explicit)| {
                model::SubscriptionRowDto {
                    tenant_id,
                    tenant_name,
                    plan_id,
                    plan_name,
                    plan_is_default,
                    status,
                    explicit,
                }
            },
        )
        .collect())
}

/// Returns (subscription_id, plan_id, status) for a tenant, if explicit.
pub async fn subscription_for_tenant(
    pool: &PgPool,
    tenant_id: Uuid,
) -> sqlx::Result<Option<(Uuid, Uuid, String)>> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<Option<(Uuid, Uuid, String)>> = async {
        sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT id, plan_id, status FROM tenant_subscriptions WHERE tenant_id = $1",
        )
        .bind(tenant_id)
        .fetch_optional(uow.conn())
        .await
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn subscription_for_tenant_for_update(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
) -> sqlx::Result<Option<(Uuid, Uuid, String)>> {
    sqlx::query_as::<_, (Uuid, Uuid, String)>(
        "SELECT id, plan_id, status FROM tenant_subscriptions WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(tenant_id)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn upsert_subscription(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    plan_id: Uuid,
    status: &str,
    assigned_by: Uuid,
) -> sqlx::Result<(Uuid, model::SubscriptionDto)> {
    let row = sqlx::query_as::<_, (Uuid, Uuid, Uuid, String)>(
        "INSERT INTO tenant_subscriptions (tenant_id, plan_id, status, assigned_by) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id) DO UPDATE SET \
         plan_id = EXCLUDED.plan_id, status = EXCLUDED.status, \
         assigned_by = EXCLUDED.assigned_by \
         RETURNING id, tenant_id, plan_id, status",
    )
    .bind(tenant_id)
    .bind(plan_id)
    .bind(status)
    .bind(assigned_by)
    .fetch_one(&mut **tx)
    .await?;
    Ok((
        row.0,
        model::SubscriptionDto {
            tenant_id: row.1,
            plan_id: row.2,
            status: row.3,
        },
    ))
}
