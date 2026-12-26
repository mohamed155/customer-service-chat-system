use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::Category;

const CUSTOMER_BATCH_SIZE: usize = 100;
const CUSTOMER_SCAN_LIMIT: i32 = 500;

pub async fn run(
    pool: PgPool,
    notification_scrubber: Arc<dyn crate::application::NotificationScrubber>,
    storage: Arc<dyn storage::ObjectStorage>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    loop {
        interval.tick().await;
        if let Err(error) =
            process_one_with_storage(&pool, notification_scrubber.as_ref(), storage.as_ref()).await
        {
            tracing::warn!(%error, "retention worker batch failed");
        }
    }
}

pub async fn process_one_with_storage(
    pool: &PgPool,
    notification_scrubber: &dyn crate::application::NotificationScrubber,
    storage: &dyn storage::ObjectStorage,
) -> sqlx::Result<bool> {
    process_one_for_tenant_with_storage(pool, None, notification_scrubber, storage).await
}

pub async fn process_one_for_tenant_with_storage(
    pool: &PgPool,
    only_tenant: Option<Uuid>,
    notification_scrubber: &dyn crate::application::NotificationScrubber,
    storage: &dyn storage::ObjectStorage,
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
    if category == Category::Attachments.as_str() {
        let result = process_attachments_claimed(pool, tenant_id, lease_token, storage).await;
        if result.is_err() {
            if let Err(record_error) =
                record_batch_failure(pool, tenant_id, &category, lease_token).await
            {
                tracing::error!(%record_error, %tenant_id, "failed to persist attachment retention failure");
            }
        }
        return result;
    }
    if category == Category::AiLogs.as_str() || category == Category::InactiveCustomers.as_str() {
        let result =
            process_ai_or_customer_claimed(pool, tenant_id, category.clone(), lease_token).await;
        if result.is_err() {
            if let Err(record_error) =
                record_batch_failure(pool, tenant_id, &category, lease_token).await
            {
                tracing::error!(%record_error, %tenant_id, "failed to persist retention batch failure");
            }
        }
        return result;
    }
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

async fn process_ai_or_customer_claimed(
    pool: &PgPool,
    tenant_id: Uuid,
    category: String,
    lease_token: Uuid,
) -> sqlx::Result<bool> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    crate::application::policy::activate_pending_on_conn(
        work.conn(),
        tenant_id,
        None,
        if category == Category::AiLogs.as_str() {
            Category::AiLogs
        } else {
            Category::InactiveCustomers
        },
    )
    .await?;
    let row: Option<(bool, Option<i32>, Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT enabled, period_days, lease_token, scan_cursor FROM tenant_retention_policies
         WHERE tenant_id=$1 AND category=$2 AND lease_token=$3 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(&category)
    .bind(lease_token)
    .fetch_optional(work.conn())
    .await?;
    let Some((true, Some(days), _, cursor)) = row else {
        work.commit().await?;
        return Ok(true);
    };
    let cutoff = Utc::now() - ChronoDuration::days(i64::from(days));
    let outcome: Uuid = sqlx::query_scalar(
        "INSERT INTO retention_batch_outcomes (tenant_id,category,cutoff,lease_token)
         VALUES ($1,$2,$3,$4) RETURNING id",
    )
    .bind(tenant_id)
    .bind(&category)
    .bind(cutoff)
    .bind(lease_token)
    .fetch_one(work.conn())
    .await?;

    let (scanned, scan_cursor, anonymized, skipped, failed) = if category
        == Category::AiLogs.as_str()
    {
        let (records, next_cursor) =
            ai::retention::retention_candidates(work.conn(), tenant_id, cutoff, cursor).await?;
        let scanned = i32::try_from(records.len()).unwrap_or(i32::MAX);
        let mut anonymized = 0;
        let mut skipped = 0;
        let mut failed = 0;
        for record in records {
            sqlx::query("SAVEPOINT retention_ai_log")
                .execute(&mut *work.conn())
                .await?;
            let result = async {
                let conversations =
                    ai::retention::record_conversation_ids(work.conn(), tenant_id, record).await?;
                if !conversations::retention::ai_log_eligibility(
                    work.conn(),
                    tenant_id,
                    &conversations,
                )
                .await?
                {
                    return Ok::<bool, sqlx::Error>(false);
                }
                ai::retention::scrub_record(work.conn(), tenant_id, record, cutoff).await
            }
            .await;
            match result {
                Ok(true) => {
                    sqlx::query("RELEASE SAVEPOINT retention_ai_log")
                        .execute(&mut *work.conn())
                        .await?;
                    anonymized += 1;
                }
                Ok(false) => {
                    sqlx::query("RELEASE SAVEPOINT retention_ai_log")
                        .execute(&mut *work.conn())
                        .await?;
                    skipped += 1;
                }
                Err(error) => {
                    tracing::warn!(%error, %tenant_id, record_id=%record.id, "AI retention item failed");
                    sqlx::query("ROLLBACK TO SAVEPOINT retention_ai_log")
                        .execute(&mut *work.conn())
                        .await?;
                    sqlx::query("RELEASE SAVEPOINT retention_ai_log")
                        .execute(&mut *work.conn())
                        .await?;
                    failed += 1;
                }
            }
        }
        (scanned, next_cursor, anonymized, skipped, failed)
    } else {
        let mut scan_cursor = cursor;
        let mut scanned = 0_i32;
        let mut skipped = 0_i32;
        let mut customers = Vec::with_capacity(CUSTOMER_BATCH_SIZE);
        while scanned < CUSTOMER_SCAN_LIMIT && customers.len() < CUSTOMER_BATCH_SIZE {
            let (customer_page, next_cursor) =
                customers::retention::candidates(work.conn(), tenant_id, cutoff, scan_cursor)
                    .await?;
            if customer_page.is_empty() {
                scan_cursor = None;
                break;
            }
            scanned += i32::try_from(customer_page.len()).unwrap_or(i32::MAX);
            scan_cursor = next_cursor;
            let eligible = conversations::retention::inactive_customer_candidates(
                work.conn(),
                tenant_id,
                &customer_page,
                cutoff,
            )
            .await?;
            skipped += i32::try_from(customer_page.len().saturating_sub(eligible.len()))
                .unwrap_or(i32::MAX);
            let remaining_capacity = CUSTOMER_BATCH_SIZE - customers.len();
            if eligible.len() > remaining_capacity {
                customers.extend(eligible.iter().take(remaining_capacity).copied());
                scan_cursor = eligible.get(remaining_capacity - 1).copied();
            } else {
                customers.extend(eligible);
            }
        }
        if scanned == 0 {
            sqlx::query("DELETE FROM retention_batch_outcomes WHERE tenant_id=$1 AND id=$2")
                .bind(tenant_id)
                .bind(outcome)
                .execute(work.conn())
                .await?;
            sqlx::query(
                "UPDATE tenant_retention_policies SET lease_token=NULL,lease_until=NULL,scan_cursor=NULL,
                    next_run_at=now()+interval '1 day',updated_at=now()
                 WHERE tenant_id=$1 AND category=$2 AND lease_token=$3",
            )
            .bind(tenant_id)
            .bind(&category)
            .bind(lease_token)
            .execute(work.conn())
            .await?;
            work.commit().await?;
            return Ok(true);
        }
        let mut anonymized = 0;
        let mut failed = 0;
        for customer_id in customers {
            sqlx::query("SAVEPOINT retention_customer")
                .execute(&mut *work.conn())
                .await?;
            let result = async {
                let Some(customer) =
                    customers::retention::lock_for_retention(work.conn(), tenant_id, customer_id)
                        .await?
                else {
                    return Ok::<bool, sqlx::Error>(false);
                };
                if customer.held
                    || customer.erasure_pending
                    || customer.erased
                    || customer.already_anonymized
                {
                    return Ok(false);
                }
                if !conversations::retention::customer_retention_eligibility(
                    work.conn(),
                    tenant_id,
                    customer_id,
                    cutoff,
                )
                .await?
                {
                    return Ok(false);
                }
                let done =
                    customers::retention::anonymize(work.conn(), tenant_id, customer_id, cutoff)
                        .await?;
                if done {
                    widgets::customer_privacy::erase_customer(work.conn(), tenant_id, customer_id)
                        .await?;
                }
                Ok(done)
            }
            .await;
            match result {
                Ok(true) => {
                    sqlx::query("RELEASE SAVEPOINT retention_customer")
                        .execute(&mut *work.conn())
                        .await?;
                    anonymized += 1;
                }
                Ok(false) => {
                    sqlx::query("RELEASE SAVEPOINT retention_customer")
                        .execute(&mut *work.conn())
                        .await?;
                    skipped += 1;
                }
                Err(error) => {
                    tracing::warn!(%error, %tenant_id, %customer_id, "customer retention item failed");
                    sqlx::query("ROLLBACK TO SAVEPOINT retention_customer")
                        .execute(&mut *work.conn())
                        .await?;
                    sqlx::query("RELEASE SAVEPOINT retention_customer")
                        .execute(&mut *work.conn())
                        .await?;
                    failed += 1;
                }
            }
        }
        (scanned, scan_cursor, anonymized, skipped, failed)
    };
    sqlx::query(
        "UPDATE retention_batch_outcomes SET status='completed',completed_at=now(),
            scanned=$3,anonymized=$4,skipped=$5,failed=$6
         WHERE tenant_id=$1 AND id=$2 AND lease_token=$7 AND status='running'",
    )
    .bind(tenant_id)
    .bind(outcome)
    .bind(scanned)
    .bind(anonymized)
    .bind(skipped)
    .bind(failed)
    .bind(lease_token)
    .execute(work.conn())
    .await?;
    sqlx::query(
        "UPDATE tenant_retention_policies SET lease_token=NULL,lease_until=NULL,scan_cursor=$4,
            next_run_at=CASE WHEN $4::uuid IS NULL THEN now()+interval '1 day' ELSE NULL END,updated_at=now()
         WHERE tenant_id=$1 AND category=$2 AND lease_token=$3",
    )
    .bind(tenant_id).bind(&category).bind(lease_token).bind(scan_cursor).execute(work.conn()).await?;
    work.commit().await?;
    Ok(true)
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
    let candidate_page = conversations::retention::expiration_candidate_page(
        work.conn(),
        tenant_id,
        cutoff,
        scan_cursor,
    )
    .await?;
    let mut result = conversations::retention::BatchResult {
        scanned: candidate_page.scanned,
        skipped: candidate_page.skipped,
        scan_cursor: candidate_page.scan_cursor,
        ..Default::default()
    };
    let mut failed = 0_i32;
    for conversation_id in candidate_page.candidates {
        sqlx::query("SAVEPOINT retention_conversation")
            .execute(work.conn())
            .await?;
        let scrub = async {
            let eligible = conversations::retention::lock_expiration_eligibility(
                work.conn(),
                tenant_id,
                conversation_id,
                cutoff,
            )
            .await?;
            if !eligible {
                return Ok::<bool, sqlx::Error>(false);
            }
            if tools::retention::has_executable_request(work.conn(), tenant_id, conversation_id)
                .await?
            {
                return Ok::<bool, sqlx::Error>(false);
            }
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
         WHERE tenant_id = $1 AND id = $2 AND lease_token = $7 AND status = 'running'",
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

async fn process_attachments_claimed(
    pool: &PgPool,
    tenant_id: Uuid,
    lease_token: Uuid,
    storage: &dyn storage::ObjectStorage,
) -> sqlx::Result<bool> {
    let mut scan = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    crate::application::policy::activate_pending_on_conn(
        scan.conn(),
        tenant_id,
        None,
        Category::Attachments,
    )
    .await?;
    let (days, scan_cursor): (Option<i32>, Option<Uuid>) = sqlx::query_as(
        "SELECT period_days, scan_cursor FROM tenant_retention_policies
         WHERE tenant_id=$1 AND category='attachments' AND lease_token=$2",
    )
    .bind(tenant_id)
    .bind(lease_token)
    .fetch_one(scan.conn())
    .await?;
    let cutoff = Utc::now() - ChronoDuration::days(i64::from(days.unwrap_or(3650)));
    let page = conversations::retention::attachment_candidates(
        scan.conn(),
        tenant_id,
        cutoff,
        scan_cursor,
    )
    .await?;
    let scanned = page.scanned;
    let next_cursor = page.scan_cursor;
    let outcome: Uuid = sqlx::query_scalar(
        "INSERT INTO retention_batch_outcomes (tenant_id,category,cutoff,lease_token,scanned,skipped)
         VALUES ($1,'attachments',$2,$3,$4,$5) RETURNING id",
    )
    .bind(tenant_id)
    .bind(cutoff)
    .bind(lease_token)
    .bind(scanned)
    .bind(page.skipped)
    .fetch_one(scan.conn())
    .await?;
    scan.commit().await?;

    for attachment_id in page.candidates {
        let token = Uuid::now_v7();
        let mut intent_work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let (current_enabled, current_days): (bool, Option<i32>) = sqlx::query_as(
            "SELECT enabled, period_days FROM tenant_retention_policies
             WHERE tenant_id=$1 AND category='attachments' AND lease_token=$2 FOR SHARE",
        )
        .bind(tenant_id)
        .bind(lease_token)
        .fetch_one(intent_work.conn())
        .await?;
        let current_cutoff =
            Utc::now() - ChronoDuration::days(i64::from(current_days.unwrap_or(3650)));
        let intent = conversations::retention::lease_attachment_deletion(
            intent_work.conn(),
            tenant_id,
            attachment_id,
            current_cutoff,
            current_enabled,
            token,
        )
        .await?;
        intent_work.commit().await?;
        let Some(intent) = intent else {
            persist_attachment_progress(pool, tenant_id, outcome, lease_token, 0, 1, 0).await?;
            continue;
        };
        let expected = format!("whatsapp-media/{tenant_id}/{}", intent.attachment_id);
        if intent.storage_key != expected {
            tracing::error!(%tenant_id, attachment_id = %intent.attachment_id,
                "attachment retention intent has unverifiable storage key");
            let mut retry = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            conversations::retention::defer_unverifiable_attachment_deletion(
                retry.conn(),
                tenant_id,
                &intent,
            )
            .await?;
            retry.commit().await?;
            persist_attachment_progress(pool, tenant_id, outcome, lease_token, 0, 0, 1).await?;
            continue;
        }
        let mut deletion = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        if !conversations::retention::lock_current_attachment_deletion(
            deletion.conn(),
            tenant_id,
            &intent,
        )
        .await?
        {
            conversations::retention::release_attachment_deletion_before_storage(
                deletion.conn(),
                tenant_id,
                &intent,
            )
            .await?;
            deletion.commit().await?;
            persist_attachment_progress(pool, tenant_id, outcome, lease_token, 0, 1, 0).await?;
            continue;
        }
        deletion.commit().await?;
        let result =
            tokio::time::timeout(Duration::from_secs(10), storage.delete(&intent.storage_key))
                .await;
        let storage_ok = matches!(
            &result,
            Ok(Ok(())) | Ok(Err(storage::StorageError::NotFound))
        );
        if !storage_ok {
            let mut retry = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            conversations::retention::defer_unknown_attachment_deletion(
                retry.conn(),
                tenant_id,
                &intent,
            )
            .await?;
            retry.commit().await?;
            persist_attachment_progress(pool, tenant_id, outcome, lease_token, 0, 0, 1).await?;
            continue;
        }
        let mut deletion = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        let deleted = conversations::retention::complete_attachment_deletion(
            deletion.conn(),
            tenant_id,
            &intent,
        )
        .await?;
        deletion.commit().await?;
        if deleted {
            persist_attachment_progress(pool, tenant_id, outcome, lease_token, 1, 0, 0).await?;
        } else {
            persist_attachment_progress(pool, tenant_id, outcome, lease_token, 0, 1, 0).await?;
        }
    }
    let mut finish = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let owns_policy_lease: Option<Uuid> = sqlx::query_scalar(
        "SELECT lease_token FROM tenant_retention_policies
         WHERE tenant_id=$1 AND category='attachments' AND lease_token=$2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(lease_token)
    .fetch_optional(finish.conn())
    .await?;
    if owns_policy_lease.is_none() {
        finish.rollback().await?;
        return Ok(true);
    }
    let next_retry =
        conversations::retention::next_attachment_retry_at(finish.conn(), tenant_id).await?;
    sqlx::query(
        "UPDATE retention_batch_outcomes SET status='completed',completed_at=now(),
         error_code=CASE WHEN failed>0 THEN 'attachment_storage_failure' END
         WHERE tenant_id=$1 AND id=$2 AND lease_token=$3 AND status='running'",
    )
    .bind(tenant_id)
    .bind(outcome)
    .bind(lease_token)
    .execute(finish.conn())
    .await?;
    sqlx::query(
        "UPDATE tenant_retention_policies SET lease_token=NULL,lease_until=NULL,
         scan_cursor=$3,
         next_run_at=CASE WHEN $4::uuid IS NOT NULL THEN now()
                          ELSE COALESCE($5,now()+interval '1 day') END,updated_at=now()
         WHERE tenant_id=$1 AND category='attachments' AND lease_token=$2",
    )
    .bind(tenant_id)
    .bind(lease_token)
    .bind(next_cursor)
    .bind(next_cursor)
    .bind(next_retry)
    .execute(finish.conn())
    .await?;
    finish.commit().await?;
    Ok(true)
}

async fn persist_attachment_progress(
    pool: &PgPool,
    tenant_id: Uuid,
    outcome: Uuid,
    lease_token: Uuid,
    deleted: i32,
    skipped: i32,
    failed: i32,
) -> sqlx::Result<()> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    sqlx::query(
        "UPDATE retention_batch_outcomes SET deleted=deleted+$3,skipped=skipped+$4,failed=failed+$5
         WHERE tenant_id=$1 AND id=$2 AND lease_token=$6 AND status='running'",
    )
    .bind(tenant_id)
    .bind(outcome)
    .bind(deleted)
    .bind(skipped)
    .bind(failed)
    .bind(lease_token)
    .execute(work.conn())
    .await?;
    work.commit().await
}

async fn record_batch_failure(
    pool: &PgPool,
    tenant_id: Uuid,
    category: &str,
    lease_token: Uuid,
) -> sqlx::Result<()> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let days: Option<Option<i32>> = sqlx::query_scalar(
        "SELECT CASE WHEN enabled THEN period_days ELSE pending_period_days END
         FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = $2 AND lease_token = $3
         FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(category)
    .bind(lease_token)
    .fetch_optional(work.conn())
    .await?;
    if let Some(days) = days {
        let cutoff = Utc::now() - ChronoDuration::days(i64::from(days.unwrap_or(3650)));
        let running: Option<Uuid> = sqlx::query_scalar(
            "UPDATE retention_batch_outcomes
             SET status='failed', completed_at=now(), failed=failed+1,
                 error_code='retention_batch_failed'
             WHERE tenant_id=$1 AND category=$2 AND lease_token=$3 AND status='running'
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(category)
        .bind(lease_token)
        .fetch_optional(work.conn())
        .await?;
        if running.is_none() {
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
        }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    struct NoNotifications;

    #[async_trait::async_trait]
    impl crate::application::NotificationScrubber for NoNotifications {
        async fn scrub_conversation(
            &self,
            _conn: &mut sqlx::PgConnection,
            _tenant_id: Uuid,
            _conversation_id: Uuid,
            _escalation_ids: &[Uuid],
            _tool_request_ids: &[Uuid],
        ) -> sqlx::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn failed_pending_enable_records_the_attempted_cutoff() {
        let required = std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1");
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            assert!(!required, "DATABASE_URL is required");
            return;
        };
        let pool = db::lazy_pool(&database_url, 4, Duration::from_secs(5));
        if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
            assert!(!required, "DATABASE_URL is unreachable");
            return;
        }
        db::testing::migrate().await;
        let owner = db::testing::seed_pool();
        let tenant = db::testing::insert_tenant(
            &pool,
            "retention-pending-failure",
            &format!("retention-pending-{}", Uuid::now_v7().simple()),
        )
        .await;
        let mut setup = db::testing::owner_tx().await;
        sqlx::query("ALTER TABLE retention_batch_outcomes DROP CONSTRAINT IF EXISTS retention_test_reject_running")
            .execute(&mut *setup)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE retention_batch_outcomes ADD CONSTRAINT retention_test_reject_running
             CHECK (tenant_id <> '{tenant}'::uuid OR status <> 'running') NOT VALID"
        )))
        .execute(&mut *setup)
        .await
        .unwrap();
        setup.commit().await.unwrap();
        sqlx::query(
            "INSERT INTO tenant_retention_policies
                (tenant_id, category, enabled, pending_enabled, pending_period_days,
                 pending_change_id, pending_effective_at)
             VALUES ($1, 'conversations_messages', false, true, 47, $2,
                     now() - interval '1 second')",
        )
        .bind(tenant)
        .bind(Uuid::now_v7())
        .execute(&owner)
        .await
        .unwrap();

        assert!(process_one_for_tenant_with_storage(
            &pool,
            Some(tenant),
            &NoNotifications,
            &storage::InMemoryStorage::default(),
        )
        .await
        .is_err());
        let (status, failed, cutoff): (String, i32, chrono::DateTime<Utc>) = sqlx::query_as(
            "SELECT status, failed, cutoff FROM retention_batch_outcomes
             WHERE tenant_id = $1 ORDER BY started_at DESC LIMIT 1",
        )
        .bind(tenant)
        .fetch_one(&owner)
        .await
        .unwrap();
        let expected_cutoff = Utc::now() - ChronoDuration::days(47);
        assert_eq!((status.as_str(), failed), ("failed", 1));
        assert!((cutoff - expected_cutoff).num_seconds().abs() < 5);
        let mut cleanup = db::testing::owner_tx().await;
        sqlx::query(
            "ALTER TABLE retention_batch_outcomes DROP CONSTRAINT retention_test_reject_running",
        )
        .execute(&mut *cleanup)
        .await
        .unwrap();
        cleanup.commit().await.unwrap();
    }
}
