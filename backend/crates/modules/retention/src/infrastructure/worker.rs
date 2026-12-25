use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::Category;

const BATCH_LIMIT: i64 = 100;

pub async fn run(
    pool: PgPool,
    notification_scrubber: Arc<dyn crate::application::NotificationScrubber>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    loop {
        interval.tick().await;
        if let Err(error) = process_one(&pool, notification_scrubber.as_ref()).await {
            tracing::warn!(%error, "retention worker batch failed");
        }
    }
}

pub async fn process_one(
    pool: &PgPool,
    notification_scrubber: &dyn crate::application::NotificationScrubber,
) -> sqlx::Result<bool> {
    process_one_for_tenant(pool, None, notification_scrubber).await
}

pub async fn process_one_for_tenant(
    pool: &PgPool,
    only_tenant: Option<Uuid>,
    notification_scrubber: &dyn crate::application::NotificationScrubber,
) -> sqlx::Result<bool> {
    let token = Uuid::now_v7();
    let claim: Option<(Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT tenant_id, category, lease_token FROM xtenant.retention_claim($1, $2)",
    )
    .bind(token)
    .bind(only_tenant)
    .fetch_optional(pool)
    .await?;
    let Some((tenant_id, category, lease_token)) = claim else {
        return Ok(false);
    };
    if category != Category::ConversationsMessages.as_str() {
        return Ok(true);
    }
    let result = process_claimed(
        pool,
        tenant_id,
        category.clone(),
        lease_token,
        notification_scrubber,
    )
    .await;
    if result.is_err() {
        if let Err(record_error) =
            record_batch_failure(pool, tenant_id, &category, lease_token).await
        {
            tracing::error!(%record_error, %tenant_id, "failed to persist retention batch failure");
        }
    }
    result
}

async fn process_claimed(
    pool: &PgPool,
    tenant_id: Uuid,
    category: String,
    lease_token: Uuid,
    notification_scrubber: &dyn crate::application::NotificationScrubber,
) -> sqlx::Result<bool> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let pending: Option<(bool, Option<i32>, Uuid)> = sqlx::query_as(
        "SELECT pending_enabled, pending_period_days, pending_change_id
         FROM tenant_retention_policies WHERE tenant_id = $1 AND category = $2
           AND pending_effective_at <= now() FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(&category)
    .fetch_optional(work.conn())
    .await?;
    if let Some((pending_enabled, pending_days, pending_id)) = pending {
        sqlx::query(
            "UPDATE tenant_retention_policies SET enabled=$3, period_days=$4,
                pending_enabled=NULL, pending_period_days=NULL, pending_change_id=NULL,
                pending_effective_at=NULL, version=version+1, updated_at=now()
             WHERE tenant_id=$1 AND category=$2",
        )
        .bind(tenant_id)
        .bind(&category)
        .bind(pending_enabled)
        .bind(pending_days)
        .execute(work.conn())
        .await?;
        audit_log::record_in_tx(work.conn(), "tenant.retention_change_activated", None, Some(tenant_id),
            "retention_policy", Some(&category),
            &serde_json::json!({"change_id": pending_id, "enabled": pending_enabled, "period_days": pending_days})).await?;
    }
    let row: Option<(bool, Option<i32>, Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT enabled, period_days, lease_token, scan_cursor FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(&category)
    .fetch_optional(work.conn())
    .await?;
    let Some((_, Some(days), _, scan_cursor)) = row.filter(|(enabled, days, current, _)| {
        *enabled && days.is_some() && *current == lease_token
    }) else {
        work.commit().await?;
        return Ok(true);
    };
    let cutoff = Utc::now() - ChronoDuration::days(i64::from(days));
    let outcome: Uuid = sqlx::query_scalar(
        "INSERT INTO retention_batch_outcomes (tenant_id, category, cutoff, lease_token)
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(tenant_id)
    .bind(&category)
    .bind(cutoff)
    .bind(lease_token)
    .fetch_one(work.conn())
    .await?;

    // Holding the policy row lock across the owner call fences API changes until this batch ends.
    // Conversation and child rows are still locked only by their owner and in subject order.
    let mut result = conversations::retention::BatchResult::default();
    let mut failed = 0_i32;
    let mut cursor = scan_cursor;
    for _ in 0..BATCH_LIMIT {
        let candidate = conversations::retention::next_expiration_candidate(
            work.conn(),
            tenant_id,
            cutoff,
            cursor,
        )
        .await?;
        let Some(conversation_id) = candidate else {
            result.scan_cursor = None;
            break;
        };
        cursor = Some(conversation_id);
        result.scan_cursor = cursor;
        result.scanned += 1;
        sqlx::query("SAVEPOINT retention_conversation")
            .execute(work.conn())
            .await?;
        let scrub = async {
            let expired = conversations::retention::expire_conversation_content(
                work.conn(),
                tenant_id,
                conversation_id,
                cutoff,
            )
            .await?;
            if !expired {
                return Ok::<bool, sqlx::Error>(false);
            }
            ai::retention::scrub_conversation(work.conn(), tenant_id, conversation_id).await?;
            let escalation_ids = escalations::retention::notification_subject_ids(
                work.conn(),
                tenant_id,
                conversation_id,
            )
            .await?;
            let tool_request_ids =
                tools::retention::notification_subject_ids(work.conn(), tenant_id, conversation_id)
                    .await?;
            feedback::retention::scrub_conversation(work.conn(), tenant_id, conversation_id)
                .await?;
            escalations::retention::scrub_conversation(work.conn(), tenant_id, conversation_id)
                .await?;
            tools::retention::scrub_conversation(work.conn(), tenant_id, conversation_id).await?;
            notification_scrubber
                .scrub_conversation(
                    work.conn(),
                    tenant_id,
                    conversation_id,
                    &escalation_ids,
                    &tool_request_ids,
                )
                .await?;
            whatsapp::retention::scrub_conversation(work.conn(), tenant_id, conversation_id)
                .await?;
            Ok::<bool, sqlx::Error>(true)
        }
        .await;
        match scrub {
            Ok(true) => {
                sqlx::query("RELEASE SAVEPOINT retention_conversation")
                    .execute(work.conn())
                    .await?;
                result.anonymized += 1;
                result.conversations.push(conversation_id);
            }
            Ok(false) => {
                sqlx::query("RELEASE SAVEPOINT retention_conversation")
                    .execute(work.conn())
                    .await?;
                result.skipped += 1;
            }
            Err(error) => {
                tracing::warn!(%error, %tenant_id, %conversation_id, "retention conversation scrub failed");
                sqlx::query("ROLLBACK TO SAVEPOINT retention_conversation")
                    .execute(work.conn())
                    .await?;
                sqlx::query("RELEASE SAVEPOINT retention_conversation")
                    .execute(work.conn())
                    .await?;
                failed += 1;
            }
        }
    }
    sqlx::query(
        "UPDATE retention_batch_outcomes SET status = 'completed', completed_at = now(),
            scanned = $3, anonymized = $4, skipped = $5, failed = $6
         WHERE tenant_id = $1 AND id = $2 AND lease_token = $7",
    )
    .bind(tenant_id)
    .bind(outcome)
    .bind(result.scanned)
    .bind(result.anonymized)
    .bind(result.skipped)
    .bind(failed)
    .bind(lease_token)
    .execute(work.conn())
    .await?;
    sqlx::query(
        "UPDATE tenant_retention_policies SET lease_token = NULL, lease_until = NULL,
             scan_cursor = $4,
             next_run_at = CASE WHEN $4::uuid IS NULL THEN now() + interval '1 day' ELSE NULL END,
             updated_at = now()
         WHERE tenant_id = $1 AND category = $2 AND lease_token = $3",
    )
    .bind(tenant_id)
    .bind(&category)
    .bind(lease_token)
    .bind(result.scan_cursor)
    .execute(work.conn())
    .await?;
    work.commit().await?;
    Ok(true)
}

async fn record_batch_failure(
    pool: &PgPool,
    tenant_id: Uuid,
    category: &str,
    lease_token: Uuid,
) -> sqlx::Result<()> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let days: Option<i32> = sqlx::query_scalar(
        "SELECT period_days FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = $2 AND enabled AND lease_token = $3 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(category)
    .bind(lease_token)
    .fetch_optional(work.conn())
    .await?;
    if let Some(days) = days {
        let cutoff = Utc::now() - ChronoDuration::days(i64::from(days));
        sqlx::query(
            "INSERT INTO retention_batch_outcomes
                (tenant_id, category, cutoff, status, completed_at, failed, error_code, lease_token)
             VALUES ($1, $2, $3, 'failed', now(), 1, 'retention_batch_failed', $4)",
        )
        .bind(tenant_id)
        .bind(category)
        .bind(cutoff)
        .bind(lease_token)
        .execute(work.conn())
        .await?;
        sqlx::query(
            "UPDATE tenant_retention_policies
             SET lease_token = NULL, lease_until = NULL, next_run_at = now() + interval '1 minute'
             WHERE tenant_id = $1 AND category = $2 AND lease_token = $3",
        )
        .bind(tenant_id)
        .bind(category)
        .bind(lease_token)
        .execute(work.conn())
        .await?;
    }
    work.commit().await
}
