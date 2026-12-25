use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::domain::{classify_change, Category, ChangeClass, Policy};

type PolicyDbRow = (bool, Option<i32>, Option<Uuid>, Option<DateTime<Utc>>);

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolicyInput {
    pub category: String,
    pub enabled: bool,
    pub period_days: Option<i32>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyView {
    pub category: Category,
    pub enabled: bool,
    pub period_days: Option<i32>,
    pub effective_at: Option<DateTime<Utc>>,
    pub pending_change: Option<Uuid>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyResponse {
    pub available_categories: Vec<Category>,
    pub policies: Vec<PolicyView>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplacePolicyRequest {
    pub policies: Vec<PolicyInput>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    pub id: Uuid,
    pub category: Category,
    pub cutoff: DateTime<Utc>,
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub scanned: i32,
    pub deleted: i32,
    pub anonymized: i32,
    pub skipped: i32,
    pub failed: i32,
    pub error_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunPage {
    pub items: Vec<RunView>,
    pub next_cursor: Option<String>,
}

pub async fn get_policy(pool: &PgPool, tenant_id: Uuid) -> sqlx::Result<PolicyResponse> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    activate_pending(work.conn(), tenant_id, None).await?;
    let row: Option<PolicyDbRow> = sqlx::query_as(
        "SELECT enabled, period_days, pending_change_id, pending_effective_at
             FROM tenant_retention_policies WHERE tenant_id = $1 AND category = $2",
    )
    .bind(tenant_id)
    .bind(Category::ConversationsMessages.as_str())
    .fetch_optional(work.conn())
    .await?;
    work.commit().await?;
    let (enabled, period_days, pending_change, effective_at) =
        row.unwrap_or((false, None, None, None));
    Ok(PolicyResponse {
        available_categories: vec![Category::ConversationsMessages],
        policies: vec![PolicyView {
            category: Category::ConversationsMessages,
            enabled,
            period_days,
            effective_at,
            pending_change,
        }],
    })
}

pub async fn replace_policy(
    pool: &PgPool,
    tenant_id: Uuid,
    actor: Uuid,
    request: ReplacePolicyRequest,
) -> Result<PolicyResponse, ReplaceError> {
    if request.policies.len() != 1
        || request.policies[0].category != Category::ConversationsMessages.as_str()
    {
        return Err(ReplaceError::UnavailableCategory);
    }
    let input = &request.policies[0];
    let next = Policy {
        enabled: input.enabled,
        period_days: input.period_days,
    }
    .validate()
    .map_err(|_| ReplaceError::InvalidPeriod)?;
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category)
         VALUES ($1, $2) ON CONFLICT (tenant_id, category) DO NOTHING",
    )
    .bind(tenant_id)
    .bind(Category::ConversationsMessages.as_str())
    .execute(work.conn())
    .await?;
    activate_pending(work.conn(), tenant_id, Some(actor)).await?;
    let current: (bool, Option<i32>) = sqlx::query_as(
        "SELECT enabled, period_days FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(Category::ConversationsMessages.as_str())
    .fetch_one(work.conn())
    .await?;
    let current = Policy {
        enabled: current.0,
        period_days: current.1,
    };
    let id = Uuid::now_v7();
    let change = classify_change(current, next);
    let effective_at = if change == ChangeClass::Delayed {
        let at: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT now() + interval '24 hours'")
            .fetch_one(work.conn())
            .await?;
        sqlx::query(
            "UPDATE tenant_retention_policies SET pending_enabled = $3,
                pending_period_days = $4, pending_change_id = $5,
                pending_effective_at = $6, updated_at = now()
             WHERE tenant_id = $1 AND category = $2",
        )
        .bind(tenant_id)
        .bind(Category::ConversationsMessages.as_str())
        .bind(next.enabled)
        .bind(next.period_days)
        .bind(id)
        .bind(at)
        .execute(work.conn())
        .await?;
        Some(at)
    } else {
        sqlx::query(
            "UPDATE tenant_retention_policies SET enabled = $3, period_days = $4,
                pending_enabled = NULL, pending_period_days = NULL, pending_change_id = NULL,
                pending_effective_at = NULL, version = version + 1, updated_at = now()
             WHERE tenant_id = $1 AND category = $2",
        )
        .bind(tenant_id)
        .bind(Category::ConversationsMessages.as_str())
        .bind(next.enabled)
        .bind(next.period_days)
        .execute(work.conn())
        .await?;
        None
    };
    audit_log::record_in_tx(
        work.conn(),
        if effective_at.is_some() { "tenant.retention_change_scheduled" } else { "tenant.retention_policy_changed" },
        Some(actor), Some(tenant_id), "retention_policy", Some(Category::ConversationsMessages.as_str()),
        &serde_json::json!({"enabled": next.enabled, "period_days": next.period_days, "change_id": effective_at.map(|_| id), "effective_at": effective_at}),
    ).await?;
    let response = get_policy_on_conn(work.conn(), tenant_id).await?;
    work.commit().await?;
    Ok(response)
}

pub async fn cancel_pending(
    pool: &PgPool,
    tenant_id: Uuid,
    actor: Uuid,
    change_id: Uuid,
) -> Result<(), CancelError> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let effective: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT pending_effective_at FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = $2 AND pending_change_id = $3 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(Category::ConversationsMessages.as_str())
    .bind(change_id)
    .fetch_optional(work.conn())
    .await?;
    let Some(effective) = effective else {
        return Err(CancelError::NotFound);
    };
    let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(work.conn())
        .await?;
    if effective <= now {
        return Err(CancelError::Conflict);
    }
    sqlx::query(
        "UPDATE tenant_retention_policies SET pending_enabled = NULL, pending_period_days = NULL,
            pending_change_id = NULL, pending_effective_at = NULL, updated_at = now()
         WHERE tenant_id = $1 AND category = $2 AND pending_change_id = $3",
    )
    .bind(tenant_id)
    .bind(Category::ConversationsMessages.as_str())
    .bind(change_id)
    .execute(work.conn())
    .await?;
    audit_log::record_in_tx(
        work.conn(),
        "tenant.retention_change_cancelled",
        Some(actor),
        Some(tenant_id),
        "retention_policy",
        Some(Category::ConversationsMessages.as_str()),
        &serde_json::json!({"change_id": change_id}),
    )
    .await?;
    work.commit().await?;
    Ok(())
}

pub async fn list_runs(
    pool: &PgPool,
    tenant_id: Uuid,
    cursor: Option<Uuid>,
    limit: i64,
) -> sqlx::Result<RunPage> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let before: Option<(chrono::DateTime<Utc>, Uuid)> = if let Some(cursor) = cursor {
        Some(
            sqlx::query_as::<_, (chrono::DateTime<Utc>, Uuid)>(
                "SELECT started_at, id FROM retention_batch_outcomes WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant_id)
            .bind(cursor)
            .fetch_optional(work.conn())
            .await?
            .ok_or(sqlx::Error::RowNotFound)?,
        )
    } else {
        None
    };
    let mut rows: Vec<RunView> = sqlx::query_as::<_, RunRow>(
        "SELECT id, cutoff, status, started_at, completed_at, scanned, deleted,
                anonymized, skipped, failed, error_code FROM retention_batch_outcomes
         WHERE tenant_id = $1 AND ($2::timestamptz IS NULL OR (started_at, id) < ($2, $3))
         ORDER BY started_at DESC, id DESC LIMIT $4",
    )
    .bind(tenant_id)
    .bind(before.map(|row| row.0))
    .bind(before.map(|row| row.1))
    .bind(limit + 1)
    .fetch_all(work.conn())
    .await?
    .into_iter()
    .map(Into::into)
    .collect();
    let has_more = rows.len() as i64 > limit;
    if has_more {
        rows.pop();
    }
    let next_cursor = if has_more {
        rows.last().map(|row| row.id.to_string())
    } else {
        None
    };
    work.commit().await?;
    Ok(RunPage {
        items: rows,
        next_cursor,
    })
}

#[derive(sqlx::FromRow)]
struct RunRow {
    id: Uuid,
    cutoff: chrono::DateTime<Utc>,
    status: String,
    started_at: chrono::DateTime<Utc>,
    completed_at: Option<chrono::DateTime<Utc>>,
    scanned: i32,
    deleted: i32,
    anonymized: i32,
    skipped: i32,
    failed: i32,
    error_code: Option<String>,
}
impl From<RunRow> for RunView {
    fn from(row: RunRow) -> Self {
        Self {
            id: row.id,
            category: Category::ConversationsMessages,
            cutoff: row.cutoff,
            status: row.status,
            started_at: row.started_at,
            completed_at: row.completed_at,
            scanned: row.scanned,
            deleted: row.deleted,
            anonymized: row.anonymized,
            skipped: row.skipped,
            failed: row.failed,
            error_code: row.error_code,
        }
    }
}

async fn activate_pending(
    conn: &mut sqlx::PgConnection,
    tenant: Uuid,
    actor: Option<Uuid>,
) -> sqlx::Result<()> {
    let row: Option<(bool, Option<i32>, Uuid)> = sqlx::query_as(
        "SELECT pending_enabled, pending_period_days, pending_change_id FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = $2 AND pending_effective_at <= now() FOR UPDATE",
    ).bind(tenant).bind(Category::ConversationsMessages.as_str()).fetch_optional(&mut *conn).await?;
    if let Some((enabled, days, change)) = row {
        sqlx::query(
            "UPDATE tenant_retention_policies SET enabled=$3, period_days=$4,
            pending_enabled=NULL, pending_period_days=NULL, pending_change_id=NULL,
            pending_effective_at=NULL, version=version+1, updated_at=now()
            WHERE tenant_id=$1 AND category=$2",
        )
        .bind(tenant)
        .bind(Category::ConversationsMessages.as_str())
        .bind(enabled)
        .bind(days)
        .execute(&mut *conn)
        .await?;
        audit_log::record_in_tx(
            &mut *conn,
            "tenant.retention_change_activated",
            actor,
            Some(tenant),
            "retention_policy",
            Some(Category::ConversationsMessages.as_str()),
            &serde_json::json!({"change_id": change, "enabled": enabled, "period_days": days}),
        )
        .await?;
    }
    Ok(())
}

async fn get_policy_on_conn(
    conn: &mut sqlx::PgConnection,
    tenant: Uuid,
) -> sqlx::Result<PolicyResponse> {
    let row: Option<PolicyDbRow> = sqlx::query_as(
        "SELECT enabled, period_days, pending_change_id, pending_effective_at FROM tenant_retention_policies
         WHERE tenant_id=$1 AND category=$2")
        .bind(tenant).bind(Category::ConversationsMessages.as_str()).fetch_optional(&mut *conn).await?;
    let (enabled, period_days, pending_change, effective_at) =
        row.unwrap_or((false, None, None, None));
    Ok(PolicyResponse {
        available_categories: vec![Category::ConversationsMessages],
        policies: vec![PolicyView {
            category: Category::ConversationsMessages,
            enabled,
            period_days,
            effective_at,
            pending_change,
        }],
    })
}

#[derive(Debug)]
pub enum ReplaceError {
    UnavailableCategory,
    InvalidPeriod,
    Database(sqlx::Error),
}
impl From<sqlx::Error> for ReplaceError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}
#[derive(Debug)]
pub enum CancelError {
    NotFound,
    Conflict,
    Database(sqlx::Error),
}
impl From<sqlx::Error> for CancelError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}
