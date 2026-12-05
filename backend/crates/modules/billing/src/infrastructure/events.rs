//! Durable Paddle event processing. Claims are short lived, ordered, and always released on a
//! normal error path so one malformed event cannot hold the queue behind it.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::{PaddleProvider, ProviderError};
use crate::domain::provider_status::{
    event_is_newer, map_provider_status, paddle_subscription_is_live,
};

pub async fn run_worker(pool: PgPool, provider: Option<std::sync::Arc<dyn PaddleProvider>>) {
    if let Some(provider) = provider {
        tokio::join!(
            run_event_worker(pool.clone()),
            run_pending_plan_undo_worker(&pool, provider.as_ref()),
        );
    } else {
        run_event_worker(pool).await;
    }
}

async fn run_event_worker(pool: PgPool) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    let retention_pool = pool.clone();
    tokio::spawn(async move {
        let mut retention_interval = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            retention_interval.tick().await;
            loop {
                match delete_applied_events_batch(&retention_pool).await {
                    Ok(0) => break,
                    Ok(_) => tokio::task::yield_now().await,
                    Err(error) => {
                        tracing::warn!(error=%error, "billing provider event retention batch failed");
                        break;
                    }
                }
            }
        }
    });
    loop {
        interval.tick().await;
        if let Err(error) = sweep_pending_plan_changes(&pool).await {
            tracing::warn!(error=%error, "billing pending plan sweep failed");
        }
        publish_metrics(&pool).await;
        for _ in 0..100 {
            match process_one(&pool).await {
                Ok(true) => tokio::task::yield_now().await,
                Ok(false) => break,
                Err(error) => {
                    tracing::error!(error = %error, "billing provider event worker iteration failed");
                    break;
                }
            }
        }
    }
}

/// Applies confirmed scheduled plan changes at their recorded effective time. The database
/// function takes each tenant row lock and writes the audit event in the same transaction.
pub async fn sweep_pending_plan_changes(pool: &PgPool) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT xtenant.billing_pending_plan_sweep()")
        .fetch_one(pool)
        .await
}

async fn run_pending_plan_undo_worker(pool: &PgPool, provider: &dyn PaddleProvider) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(error) = reconcile_pending_plan_undo(pool, provider, None).await {
            tracing::warn!(%error, "billing plan undo reconciliation failed");
        }
    }
}

#[derive(sqlx::FromRow)]
struct ClaimedPlanUndo {
    tenant_id: Uuid,
    id: Uuid,
    paddle_subscription_id: String,
    current_price_id: Option<String>,
    target_price_id: Option<String>,
    undo_token: DateTime<Utc>,
    recheck_at: DateTime<Utc>,
}

/// Reconcile one abandoned or uncertain undo. A failed or inconclusive read leaves its
/// reservation in place and the claim makes it eligible again after one minute.
pub async fn reconcile_pending_plan_undo(
    pool: &PgPool,
    provider: &dyn PaddleProvider,
    tenant_filter: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let claim: Option<ClaimedPlanUndo> =
        sqlx::query_as("SELECT * FROM xtenant.billing_pending_plan_undo_claim($1)")
            .bind(tenant_filter)
            .fetch_optional(pool)
            .await?;
    let Some(claim) = claim else {
        return Ok(false);
    };
    let observed = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        provider.get_subscription(&claim.paddle_subscription_id),
    )
    .await
    .unwrap_or(Err(ProviderError::Request));
    let subscription = match observed {
        Ok(subscription) if subscription.id == claim.paddle_subscription_id => subscription,
        Ok(_) => {
            tracing::warn!(tenant_id=%claim.tenant_id, "Paddle plan undo recheck returned a different subscription");
            return Ok(true);
        }
        Err(error) => {
            tracing::warn!(tenant_id=%claim.tenant_id, %error, "Paddle plan undo recheck could not read the subscription");
            return Ok(true);
        }
    };
    let outcome = if subscription.status == "canceled" {
        "canceled"
    } else {
        let [price] = subscription.price_ids.as_slice() else {
            tracing::warn!(tenant_id=%claim.tenant_id, "Paddle plan undo recheck returned an unexpected number of prices");
            return Ok(true);
        };
        if Some(price) == claim.current_price_id.as_ref() {
            "restored"
        } else if Some(price) == claim.target_price_id.as_ref() {
            "target_retained"
        } else {
            tracing::warn!(tenant_id=%claim.tenant_id, "Paddle plan undo recheck price matches neither plan");
            return Ok(true);
        }
    };
    let clear_pending = outcome != "target_retained";
    let confirm_target =
        !clear_pending && matches!(subscription.status.as_str(), "active" | "trialing");
    let mut work = db::UnitOfWork::begin_for_tenant(pool, claim.tenant_id).await?;
    let updated = sqlx::query(
        "UPDATE tenant_subscriptions SET
           pending_plan_id=CASE WHEN NOT $5 THEN pending_plan_id END,
           pending_plan_requested_at=CASE WHEN NOT $5 THEN pending_plan_requested_at END,
           pending_plan_effective_at=CASE WHEN NOT $5 THEN pending_plan_effective_at END,
           pending_plan_confirmed_at=CASE WHEN $5 THEN NULL
               WHEN $6 THEN COALESCE(pending_plan_confirmed_at,clock_timestamp())
               ELSE pending_plan_confirmed_at END,
           pending_plan_undo_requested_at=NULL,pending_plan_undo_recheck_at=NULL,
           pending_plan_undo_uncertain_at=NULL,
           pending_plan_undone_at=CASE WHEN $5 THEN GREATEST(pending_plan_undone_at,clock_timestamp())
               ELSE pending_plan_undone_at END
         WHERE tenant_id=$1 AND id=$2 AND pending_plan_undo_requested_at=$3
           AND pending_plan_undo_recheck_at=$4",
    )
    .bind(claim.tenant_id)
    .bind(claim.id)
    .bind(claim.undo_token)
    .bind(claim.recheck_at)
    .bind(clear_pending)
    .bind(confirm_target)
    .execute(work.conn())
    .await?;
    if updated.rows_affected() > 0 {
        audit_log::record_in_tx(
            work.conn(),
            "billing_plan.change_undo_reconciled",
            None,
            Some(claim.tenant_id),
            "billing_subscription",
            Some(&claim.id.to_string()),
            &serde_json::json!({"outcome":outcome}),
        )
        .await?;
    }
    work.commit().await?;
    Ok(true)
}

pub async fn event_queue_health(pool: &PgPool) -> Result<(i64, Option<f64>, i64), sqlx::Error> {
    event_queue_health_for(pool, None).await
}

async fn event_queue_health_for(
    pool: &PgPool,
    event_id_prefix: Option<&str>,
) -> Result<(i64, Option<f64>, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*) FILTER (WHERE state IN ('pending','failed') AND available_at<=now() AND error_code IS DISTINCT FROM 'incomplete_transaction_data')::bigint,
                extract(epoch FROM (now()-min(available_at) FILTER (WHERE state IN ('pending','failed') AND available_at<=now() AND error_code IS DISTINCT FROM 'incomplete_transaction_data')))::double precision,
                count(*) FILTER (WHERE state IN ('failed','unmatched','conflict','unknown_price'))::bigint
           FROM billing_provider_events WHERE ($1::text IS NULL OR paddle_event_id LIKE ($1 || '%'))",
    )
    .bind(event_id_prefix)
    .fetch_one(pool)
    .await
}

/// Makes a failed or unresolved event immediately retryable and invalidates any worker claim
/// already in flight for the previous attempt.
pub async fn retry_provider_event(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("UPDATE billing_provider_events SET state='pending',available_at=now(),claimed_at=NULL,attempts=attempts+1,error_code=NULL,updated_at=now() WHERE id=$1 AND state IN ('failed','unmatched','conflict','unknown_price')")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected())
}

async fn publish_metrics(pool: &PgPool) {
    let health = event_queue_health(pool).await;
    match health {
        Ok((due, age, issues)) => {
            metrics::gauge!("billing_provider_events_due").set(due as f64);
            metrics::gauge!("billing_provider_events_oldest_due_seconds").set(age.unwrap_or(0.0));
            metrics::gauge!("billing_provider_event_issues").set(issues as f64);
        }
        Err(error) => tracing::warn!(error = %error, "billing queue metrics query failed"),
    }
}

/// Deletes a bounded batch of successfully handled webhook rows after the FR-009 retention period.
pub async fn delete_applied_events_batch(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "WITH expired AS (
           SELECT id FROM billing_provider_events
            WHERE state IN ('applied','ignored') AND applied_at < now()-interval '90 days'
            ORDER BY applied_at,id LIMIT 500
         )
         DELETE FROM billing_provider_events e USING expired WHERE e.id=expired.id",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn run_reminder_worker(
    pool: PgPool,
    sender: std::sync::Arc<dyn email::EmailSender>,
    dashboard_url: String,
) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
    loop {
        interval.tick().await;
        match deliver_one_reminder(&pool, sender.as_ref(), &dashboard_url).await {
            Ok(true) => {}
            Ok(false) => tokio::time::sleep(std::time::Duration::from_secs(5)).await,
            Err(error) => {
                tracing::error!(error = %error, "billing reminder worker iteration failed");
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        }
    }
}

pub async fn deliver_one_reminder(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    dashboard_url: &str,
) -> Result<bool, sqlx::Error> {
    deliver_one_reminder_for_tenant(pool, sender, dashboard_url, None).await
}

pub async fn deliver_one_reminder_for_tenant(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    dashboard_url: &str,
    tenant_filter: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let row: Option<ClaimedReminder> = sqlx::query_as(
        "SELECT id,tenant_id,kind,period_started_at,attempts,delivered_user_ids FROM xtenant.billing_email_claim($1)",
    )
    .bind(tenant_filter)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let result = deliver_claimed_reminder(pool, sender, dashboard_url, &row).await;
    if let Err(error) = result {
        release_reminder_claim(
            pool,
            row.id,
            row.tenant_id,
            row.attempts,
            "lookup_or_storage_error",
        )
        .await?;
        return Err(error);
    }
    Ok(true)
}

#[derive(sqlx::FromRow)]
struct ClaimedReminder {
    id: Uuid,
    tenant_id: Uuid,
    kind: String,
    period_started_at: DateTime<Utc>,
    attempts: i32,
    delivered_user_ids: Vec<Uuid>,
}

#[derive(sqlx::FromRow)]
struct ReminderSubscriptionState {
    source: String,
    status: String,
    paddle_status: Option<String>,
    past_due_since: Option<DateTime<Utc>>,
}

async fn deliver_claimed_reminder(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    dashboard_url: &str,
    reminder: &ClaimedReminder,
) -> Result<(), sqlx::Error> {
    if !tenancy::directory::tenant_exists(pool, reminder.tenant_id).await? {
        let mut work = db::UnitOfWork::begin_for_tenant(pool, reminder.tenant_id).await?;
        complete_reminder_claim(work.conn(), reminder).await?;
        work.commit().await?;
        return Ok(());
    }
    let mut work = db::UnitOfWork::begin_for_tenant(pool, reminder.tenant_id).await?;
    let current: Option<ReminderSubscriptionState> =
        sqlx::query_as("SELECT source,status,paddle_status,past_due_since FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(reminder.tenant_id)
            .fetch_optional(work.conn())
            .await?;
    let now = Utc::now();
    let valid = match (reminder.kind.as_str(), current) {
        ("canceled", Some(subscription)) => {
            subscription.status == "canceled"
                && (subscription.source != "paddle"
                    || subscription.paddle_status.as_deref() == Some("canceled"))
        }
        ("paused", Some(subscription)) => {
            subscription.status == "past_due"
                && subscription.past_due_since.is_some_and(|started| {
                    started == reminder.period_started_at
                        && started + chrono::Duration::days(7) <= now
                })
        }
        ("past_due_started" | "past_due_day_3" | "past_due_day_6", Some(subscription)) => {
            subscription.status == "past_due"
                && subscription.past_due_since == Some(reminder.period_started_at)
        }
        _ => false,
    };
    if !valid {
        complete_reminder_claim(work.conn(), reminder).await?;
        work.commit().await?;
        return Ok(());
    }
    work.commit().await?;

    let member_ids = tenancy::members::billing_manager_user_ids(pool, reminder.tenant_id).await?;
    let profiles = identity::directory::profiles(pool, &member_ids).await?;
    let subject = match reminder.kind.as_str() {
        "past_due_started" => "Payment needed for your workspace",
        "past_due_day_3" => "Payment reminder for your workspace",
        "past_due_day_6" => "Final payment reminder for your workspace",
        "paused" => "AI replies paused for your workspace",
        "canceled" => "Subscription canceled for your workspace",
        _ => "Billing update for your workspace",
    };
    let billing_url = format!("{}/tenant/billing", dashboard_url.trim_end_matches('/'));
    let pause_date = (reminder.period_started_at + chrono::Duration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    let body_text = match reminder.kind.as_str() {
        "past_due_started" => format!("Your subscription is past due. AI replies will pause on {pause_date}. Review billing: {billing_url}"),
        "past_due_day_3" => format!("Your subscription payment is still past due. AI replies will pause on {pause_date}. Review billing: {billing_url}"),
        "past_due_day_6" => format!("Final reminder: your subscription is past due. AI replies will pause on {pause_date}. Review billing: {billing_url}"),
        "paused" => format!("Your subscription is past due and AI replies are paused. Review billing: {billing_url}"),
        "canceled" => format!("Your subscription was canceled. Review billing: {billing_url}"),
        _ => format!("Your workspace billing status changed. Review billing: {billing_url}"),
    };
    let mut failed = false;
    for member_id in member_ids {
        if reminder.delivered_user_ids.contains(&member_id) {
            continue;
        }
        let Some(profile) = profiles
            .get(&member_id)
            .filter(|profile| profile.deleted_at.is_none())
        else {
            continue;
        };
        if !reminder_claim_is_current(pool, reminder).await? {
            return Ok(());
        }
        let result = sender
            .send(email::EmailMessage {
                extra_headers: Vec::new(),
                to: profile.email.clone(),
                subject: subject.into(),
                body_text: body_text.clone(),
                body_html: None,
            })
            .await;
        if matches!(
            result,
            email::EmailDeliveryStatus::Sent | email::EmailDeliveryStatus::Queued
        ) {
            let mut work = db::UnitOfWork::begin_for_tenant(pool, reminder.tenant_id).await?;
            let recorded = sqlx::query("UPDATE billing_emails SET delivered_user_ids=array_append(delivered_user_ids,$2) WHERE id=$1 AND status='sending' AND attempts=$3 AND NOT ($2=ANY(delivered_user_ids))")
                .bind(reminder.id).bind(profile.id).bind(reminder.attempts).execute(work.conn()).await?;
            work.commit().await?;
            if recorded.rows_affected() == 0 {
                return Ok(());
            }
        } else {
            failed = true;
        }
    }
    if failed {
        release_reminder_claim(
            pool,
            reminder.id,
            reminder.tenant_id,
            reminder.attempts,
            "delivery_failed",
        )
        .await?;
    } else {
        let mut work = db::UnitOfWork::begin_for_tenant(pool, reminder.tenant_id).await?;
        complete_reminder_claim(work.conn(), reminder).await?;
        work.commit().await?;
    }
    Ok(())
}

async fn reminder_claim_is_current(
    pool: &PgPool,
    reminder: &ClaimedReminder,
) -> Result<bool, sqlx::Error> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, reminder.tenant_id).await?;
    let current: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM billing_emails WHERE id=$1 AND status='sending' AND attempts=$2)",
    )
    .bind(reminder.id)
    .bind(reminder.attempts)
    .fetch_one(work.conn())
    .await?;
    work.commit().await?;
    Ok(current)
}

async fn release_reminder_claim(
    pool: &PgPool,
    id: Uuid,
    tenant_id: Uuid,
    attempts: i32,
    error_code: &str,
) -> Result<(), sqlx::Error> {
    let delay = 5i64
        .saturating_mul(2i64.saturating_pow(attempts.saturating_sub(1).clamp(0, 16) as u32))
        .min(3600);
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    sqlx::query("UPDATE billing_emails SET status='pending',claimed_at=NULL,last_error=$2,available_at=now()+make_interval(secs => $3::double precision*(1.0+random())) WHERE id=$1 AND status='sending' AND attempts=$4")
        .bind(id).bind(error_code).bind(delay as f64).bind(attempts).execute(work.conn()).await?;
    work.commit().await?;
    Ok(())
}

async fn complete_reminder_claim(
    conn: &mut sqlx::PgConnection,
    reminder: &ClaimedReminder,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE billing_emails SET status='sent',sent_at=now(),claimed_at=NULL,last_error=NULL WHERE id=$1 AND status='sending' AND attempts=$2")
        .bind(reminder.id)
        .bind(reminder.attempts)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn run_deleted_tenant_cancellation_worker(
    pool: PgPool,
    provider: std::sync::Arc<dyn crate::application::PaddleProvider>,
) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        interval.tick().await;
        if let Err(error) = cancel_deleted_tenants_once(&pool, provider.as_ref()).await {
            tracing::error!(error = %error, "deleted-tenant Paddle cancellation worker iteration failed");
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    }
}

pub async fn cancel_deleted_tenants_once(
    pool: &PgPool,
    provider: &dyn crate::application::PaddleProvider,
) -> Result<(), sqlx::Error> {
    let deleted_tenant_ids = tenancy::directory::deleted_tenant_ids(pool).await?;
    if deleted_tenant_ids.is_empty() {
        return Ok(());
    }
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT tenant_id,subscription_id FROM xtenant.deleted_paddle_subscriptions($1)",
    )
    .bind(deleted_tenant_ids)
    .fetch_all(pool)
    .await?;
    for (tenant_id, subscription_id) in rows {
        let result: Result<(), DeletedTenantCancellationError> = async {
            let current = provider
                .get_subscription(&subscription_id)
                .await
                .map_err(DeletedTenantCancellationError::Provider)?;
            if current.status != "canceled" {
                provider
                    .cancel_immediately(&subscription_id)
                    .await
                    .map_err(DeletedTenantCancellationError::Provider)?;
            }
            let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id)
                .await
                .map_err(DeletedTenantCancellationError::Database)?;
            sqlx::query("UPDATE tenant_subscriptions SET status='canceled',paddle_status='canceled',past_due_since=NULL,deletion_cancel_claimed_at=NULL,deletion_cancel_available_at=NULL WHERE tenant_id=$1 AND paddle_subscription_id=$2")
                .bind(tenant_id).bind(&subscription_id).execute(work.conn()).await?;
            audit_log::record_in_tx(work.conn(), "billing_subscription.deleted_tenant_canceled", None, Some(tenant_id),
                "billing_subscription", Some(&subscription_id), &serde_json::json!({"provider":"paddle"})).await?;
            work.commit()
                .await
                .map_err(DeletedTenantCancellationError::Database)
        }.await;
        if let Err(error) = result {
            tracing::warn!(tenant_id=%tenant_id, error=%error, "Paddle cancellation for deleted tenant will retry");
            let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            sqlx::query("UPDATE tenant_subscriptions SET deletion_cancel_claimed_at=NULL,deletion_cancel_available_at=now()+make_interval(secs => LEAST(3600,5*power(2,LEAST(deletion_cancel_attempts,10)))::double precision*(1+random())) WHERE tenant_id=$1")
                .bind(tenant_id).execute(work.conn()).await?;
            work.commit().await?;
        }
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum DeletedTenantCancellationError {
    #[error("Paddle provider operation failed: {0}")]
    Provider(#[from] crate::application::ProviderError),
    #[error("billing database operation failed: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Deserialize, sqlx::FromRow)]
struct ProviderEvent {
    id: Uuid,
    paddle_event_id: String,
    event_type: String,
    occurred_at: DateTime<Utc>,
    paddle_subscription_id: Option<String>,
    paddle_transaction_id: Option<String>,
    paddle_customer_id: Option<String>,
    price_ids: Vec<String>,
    subscription_status: Option<String>,
    currency_code: Option<String>,
    total_amount_cents: Option<i64>,
    tax_amount_cents: Option<i64>,
    period_ends_at: Option<DateTime<Utc>>,
    scheduled_change_known: bool,
    scheduled_cancel_at: Option<DateTime<Utc>>,
    attempts: i32,
    created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct SubscriptionBefore {
    plan_id: Uuid,
    status: String,
    source: String,
    paddle_subscription_id: Option<String>,
    paddle_status: Option<String>,
    provider_occurred_at: Option<DateTime<Utc>>,
    provider_event_id: Option<String>,
    past_due_since: Option<DateTime<Utc>>,
    pending_plan_id: Option<Uuid>,
    pending_plan_requested_at: Option<DateTime<Utc>>,
    pending_plan_effective_at: Option<DateTime<Utc>>,
    pending_plan_confirmed_at: Option<DateTime<Utc>>,
    pending_plan_undo_requested_at: Option<DateTime<Utc>>,
    pending_plan_undo_uncertain_at: Option<DateTime<Utc>>,
    pending_plan_undo_recheck_at: Option<DateTime<Utc>>,
    pending_plan_undone_at: Option<DateTime<Utc>>,
    cancel_requested_at: Option<DateTime<Utc>>,
    cancel_undo_requested_at: Option<DateTime<Utc>>,
}

/// Process at most one due event. Returns true if an event was claimed.
pub async fn process_one(pool: &PgPool) -> Result<bool, sqlx::Error> {
    process_claimed(pool, None).await
}

/// Processes one named event without consuming another tenant's queue item.
pub async fn process_event(pool: &PgPool, event_id: Uuid) -> Result<bool, sqlx::Error> {
    process_claimed(pool, Some(event_id)).await
}

async fn process_claimed(pool: &PgPool, only_event: Option<Uuid>) -> Result<bool, sqlx::Error> {
    let event = match claim(pool, only_event).await? {
        Some(event) => event,
        None => return Ok(false),
    };
    let result = apply(pool, &event).await;
    match result {
        Ok(state) => {
            metrics::counter!("billing_provider_events_processed_total", "outcome" => state)
                .increment(1);
        }
        Err(ApplyError::MissingMapping) => {
            if Utc::now() - event.created_at >= chrono::Duration::days(3) {
                let result = sqlx::query("UPDATE billing_provider_events SET state='unmatched',error_code='mapping_not_found',claimed_at=NULL,updated_at=now() WHERE id=$1 AND attempts=$2")
                    .bind(event.id).bind(event.attempts).execute(pool).await?;
                if result.rows_affected() == 0 {
                    return Ok(true);
                }
                metrics::counter!("billing_provider_events_processed_total", "outcome" => "unmatched").increment(1);
            } else {
                if !release_failed(pool, &event, "mapping_not_found").await? {
                    return Ok(true);
                }
            }
        }
        Err(ApplyError::Database(error)) => {
            tracing::warn!(event_id = %event.paddle_event_id, error = %error, "billing provider event will retry");
            if !release_failed(pool, &event, "database_error").await? {
                return Ok(true);
            }
        }
        Err(ApplyError::StaleClaim) => return Ok(true),
    }
    Ok(true)
}

#[derive(Debug)]
enum ApplyError {
    MissingMapping,
    Database(sqlx::Error),
    StaleClaim,
}

impl From<sqlx::Error> for ApplyError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

async fn update_event_state(
    conn: &mut sqlx::PgConnection,
    event: &ProviderEvent,
    state: &str,
    error_code: Option<&str>,
) -> Result<(), ApplyError> {
    let result = sqlx::query("UPDATE billing_provider_events SET state=$2,error_code=$3,claimed_at=NULL,updated_at=now(),applied_at=CASE WHEN $2 IN ('applied','ignored') THEN now() ELSE applied_at END WHERE id=$1 AND attempts=$4")
        .bind(event.id)
        .bind(state)
        .bind(error_code)
        .bind(event.attempts)
        .execute(conn)
        .await?;
    if result.rows_affected() != 1 {
        return Err(ApplyError::StaleClaim);
    }
    Ok(())
}

async fn update_global_event_state(
    pool: &PgPool,
    event: &ProviderEvent,
    state: &str,
    error_code: Option<&str>,
) -> Result<(), ApplyError> {
    let result = sqlx::query("UPDATE billing_provider_events SET state=$2,error_code=$3,claimed_at=NULL,updated_at=now(),applied_at=CASE WHEN $2 IN ('applied','ignored') THEN now() ELSE applied_at END WHERE id=$1 AND attempts=$4")
        .bind(event.id)
        .bind(state)
        .bind(error_code)
        .bind(event.attempts)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(ApplyError::StaleClaim);
    }
    Ok(())
}

async fn claim(
    pool: &PgPool,
    only_event: Option<Uuid>,
) -> Result<Option<ProviderEvent>, sqlx::Error> {
    sqlx::query_as::<_, ProviderEvent>(
        "WITH due AS (
           SELECT id FROM billing_provider_events
            WHERE state IN ('pending','failed') AND available_at <= now()
              AND (claimed_at IS NULL OR claimed_at < now() - interval '5 minutes')
              AND error_code IS DISTINCT FROM 'incomplete_transaction_data'
              AND ($1::uuid IS NULL OR id=$1)
            ORDER BY available_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE billing_provider_events e SET claimed_at=now(), attempts=e.attempts+1, updated_at=now()
           FROM due WHERE e.id=due.id
         RETURNING e.id,e.paddle_event_id,e.event_type,e.occurred_at,e.paddle_subscription_id,
                   e.paddle_transaction_id,e.paddle_customer_id,e.price_ids,e.subscription_status,
                   e.currency_code,e.total_amount_cents,e.tax_amount_cents,e.period_ends_at,
                   e.scheduled_change_known,e.scheduled_cancel_at,
                   e.attempts,e.created_at",
    ).bind(only_event).fetch_optional(pool).await
}

async fn release_failed(
    pool: &PgPool,
    event: &ProviderEvent,
    error_code: &str,
) -> Result<bool, sqlx::Error> {
    let base = 5i64
        .saturating_mul(2i64.saturating_pow(event.attempts.saturating_sub(1).clamp(0, 16) as u32))
        .min(3600);
    let result = sqlx::query(
        "UPDATE billing_provider_events
            SET state='failed',error_code=$2,claimed_at=NULL,updated_at=now(),
                available_at=now() + make_interval(secs => $3::double precision * (1.0 + random()))
          WHERE id=$1 AND attempts=$4",
    )
    .bind(event.id)
    .bind(error_code)
    .bind(base as f64)
    .bind(event.attempts)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn apply(pool: &PgPool, event: &ProviderEvent) -> Result<&'static str, ApplyError> {
    if !is_supported_event_type(&event.event_type) {
        update_global_event_state(pool, event, "ignored", None).await?;
        return Ok("ignored");
    }
    let tenant_id: Option<Uuid> =
        sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
            .bind(event.paddle_transaction_id.as_deref())
            .bind(event.paddle_subscription_id.as_deref())
            .bind(&event.paddle_event_id)
            .fetch_one(pool)
            .await?;
    let Some(tenant_id) = tenant_id else {
        let detached: bool =
            sqlx::query_scalar("SELECT xtenant.billing_provider_event_is_detached($1,$2,$3)")
                .bind(event.paddle_transaction_id.as_deref())
                .bind(event.paddle_subscription_id.as_deref())
                .bind(&event.paddle_event_id)
                .fetch_one(pool)
                .await?;
        if detached {
            update_global_event_state(pool, event, "ignored", None).await?;
            return Ok("ignored");
        }
        return Err(ApplyError::MissingMapping);
    };

    apply_for_tenant(pool, event, tenant_id).await
}

async fn apply_for_tenant(
    pool: &PgPool,
    event: &ProviderEvent,
    tenant_id: Uuid,
) -> Result<&'static str, ApplyError> {
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(tenant_id.to_string())
        .execute(work.conn())
        .await?;
    let before: Option<SubscriptionBefore> = sqlx::query_as(
        "SELECT plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id,past_due_since,
                pending_plan_id,pending_plan_requested_at,pending_plan_effective_at,pending_plan_confirmed_at,
                pending_plan_undo_requested_at,pending_plan_undo_uncertain_at,pending_plan_undo_recheck_at,pending_plan_undone_at,
                cancel_requested_at,cancel_undo_requested_at
           FROM tenant_subscriptions WHERE tenant_id=$1 FOR UPDATE",
    )
    .bind(tenant_id)
    .fetch_optional(work.conn())
    .await?;
    let current_binding: Option<Uuid> =
        sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
            .bind(event.paddle_transaction_id.as_deref())
            .bind(event.paddle_subscription_id.as_deref())
            .bind(&event.paddle_event_id)
            .fetch_one(work.conn())
            .await?;
    if current_binding != Some(tenant_id) {
        update_event_state(work.conn(), event, "ignored", None).await?;
        work.commit().await?;
        return Ok("ignored");
    }

    if event.event_type == "transaction.completed" {
        let transaction = (
            event.paddle_transaction_id.as_deref(),
            event.currency_code.as_deref(),
            event.total_amount_cents,
        );
        let (Some(transaction_id), Some(currency), Some(total)) = transaction else {
            update_event_state(
                work.conn(),
                event,
                "failed",
                Some("incomplete_transaction_data"),
            )
            .await?;
            work.commit().await?;
            return Ok("failed");
        };
        {
            let insert = sqlx::query(
                "INSERT INTO billing_transactions (tenant_id,paddle_transaction_id,paddle_subscription_id,currency_code,total_amount_cents,tax_amount_cents,status,paid_at)
                 VALUES ($1,$2,$3,$4,$5,$6,'completed',$7)
                 ON CONFLICT (paddle_transaction_id) DO NOTHING",
            ).bind(tenant_id).bind(transaction_id).bind(event.paddle_subscription_id.as_deref())
                .bind(currency).bind(total).bind(event.tax_amount_cents.unwrap_or(0))
                .bind(event.occurred_at).execute(work.conn()).await?;
            if insert.rows_affected() == 1 {
                audit_log::record_in_tx(work.conn(), "billing_transaction.completed", None, Some(tenant_id),
                    "billing_transaction", Some(transaction_id),
                    &serde_json::json!({"event_id":event.paddle_event_id,"total_amount_cents":total,"currency_code":currency})).await?;
            }
        }
        update_event_state(work.conn(), event, "applied", None).await?;
        work.commit().await?;
        return Ok("applied");
    }

    let Some(subscription_id) = event.paddle_subscription_id.as_deref() else {
        update_event_state(work.conn(), event, "ignored", None).await?;
        work.commit().await?;
        return Ok("ignored");
    };
    let Some(provider_status) = event
        .subscription_status
        .as_deref()
        .and_then(map_provider_status)
    else {
        update_event_state(work.conn(), event, "ignored", None).await?;
        work.commit().await?;
        return Ok("ignored");
    };

    if let Some(before) = before.as_ref() {
        if before.source == "paddle"
            && before
                .paddle_subscription_id
                .as_deref()
                .is_some_and(|existing_id| existing_id != subscription_id)
            && before
                .paddle_status
                .as_deref()
                .is_none_or(paddle_subscription_is_live)
        {
            if let Some(transaction_id) = event.paddle_transaction_id.as_deref() {
                sqlx::query(
                    "UPDATE billing_checkouts SET status='conflict' WHERE paddle_transaction_id=$1",
                )
                .bind(transaction_id)
                .execute(work.conn())
                .await?;
            }
            update_event_state(
                work.conn(),
                event,
                "conflict",
                Some("subscription_conflict"),
            )
            .await?;
            work.commit().await?;
            return Ok("conflict");
        }
    }
    if let Some(before) = before.as_ref() {
        if before.paddle_subscription_id.as_deref() == Some(subscription_id)
            && before.provider_event_id.as_deref() != Some(event.paddle_event_id.as_str())
            && !event_is_newer(
                event.occurred_at,
                &event.paddle_event_id,
                before.provider_occurred_at,
                before.provider_event_id.as_deref(),
            )
        {
            update_event_state(work.conn(), event, "ignored", None).await?;
            work.commit().await?;
            return Ok("ignored");
        }
    }

    let mapped_plans: Vec<Uuid> = if event.price_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            "SELECT id FROM billing_plans WHERE provider_price_id = ANY($1) ORDER BY id",
        )
        .bind(&event.price_ids)
        .fetch_all(work.conn())
        .await?
    };
    let mapped_plan = mapped_plans.first().copied();
    // Intent and fence belong to this Paddle subscription. A replacement checkout starts fresh.
    let previous = before.as_ref().filter(|row| {
        row.source == "paddle" && row.paddle_subscription_id.as_deref() == Some(subscription_id)
    });
    let current_plan = before.as_ref().map(|row| row.plan_id);
    let pending_plan_id = previous.and_then(|row| row.pending_plan_id);
    let pending_plan_requested_at = previous.and_then(|row| row.pending_plan_requested_at);
    let pending_plan_effective_at = previous.and_then(|row| row.pending_plan_effective_at);
    let mut pending_plan_confirmed_at = previous.and_then(|row| row.pending_plan_confirmed_at);
    let mut undo_token = previous.and_then(|row| row.pending_plan_undo_requested_at);
    let undo_uncertain_at = previous.and_then(|row| row.pending_plan_undo_uncertain_at);
    let mut undone_at = previous.and_then(|row| row.pending_plan_undone_at);
    let mut keep_pending = pending_plan_id.is_some();
    let plan_is_stale = pending_plan_requested_at
        .into_iter()
        .chain(undone_at)
        .any(|fence| event.occurred_at < fence);
    let past_due = provider_status == crate::domain::provider_status::SubscriptionStatus::PastDue;
    let canceled = event.subscription_status.as_deref() == Some("canceled");
    // Resolve only an ambiguous outcome already recorded by the API. While the PATCH is
    // in flight, even a new target snapshot may describe Paddle's state before it runs.
    let undo_can_resolve = undo_token.is_some()
        && undo_uncertain_at.is_some_and(|at| event.occurred_at >= at)
        && event.price_ids.len() == 1
        && mapped_plans.len() == 1;
    let plan_id = if plan_is_stale {
        current_plan
    } else if undo_can_resolve && mapped_plan == current_plan {
        keep_pending = false;
        undone_at = Some(event.occurred_at);
        current_plan
    } else if undo_can_resolve && mapped_plan == pending_plan_id {
        // Paddle kept the target price. Release the reservation and let the usual sweep
        // apply the downgrade when due, just as with a worker price read.
        undo_token = None;
        if matches!(
            event.subscription_status.as_deref(),
            Some("active" | "trialing")
        ) {
            pending_plan_confirmed_at = Some(event.occurred_at);
        }
        current_plan
    } else {
        match mapped_plan {
            _ if undo_token.is_some() => {
                // Retain the local plan and the undo reservation. A target snapshot can
                // confirm the downgrade without making it eligible for application.
                if mapped_plans.len() == 1 && mapped_plan == pending_plan_id && !past_due {
                    pending_plan_confirmed_at = Some(event.occurred_at);
                }
                current_plan
            }
            Some(_) if past_due && current_plan.is_some() => {
                // A past-due price does not prove payment. Keep the last paid plan.
                keep_pending = false;
                current_plan
            }
            Some(reported) if Some(reported) == pending_plan_id => {
                if pending_plan_effective_at.is_some_and(|effective_at| effective_at <= Utc::now())
                {
                    keep_pending = false;
                    Some(reported)
                } else {
                    pending_plan_confirmed_at = Some(event.occurred_at);
                    current_plan
                }
            }
            Some(reported) if Some(reported) == current_plan => current_plan,
            Some(reported) => {
                keep_pending = false;
                Some(reported)
            }
            None => current_plan,
        }
    };
    if !plan_is_stale && canceled {
        keep_pending = false;
    }
    let pending_plan_id = pending_plan_id.filter(|_| keep_pending);
    let pending_plan_requested_at = pending_plan_requested_at.filter(|_| keep_pending);
    let pending_plan_effective_at = pending_plan_effective_at.filter(|_| keep_pending);
    let pending_plan_confirmed_at = pending_plan_confirmed_at.filter(|_| keep_pending);
    let undo_token = undo_token.filter(|_| keep_pending);
    let undo_uncertain_at = undo_uncertain_at.filter(|_| undo_token.is_some());
    let undo_recheck_at = previous
        .and_then(|row| row.pending_plan_undo_recheck_at)
        .filter(|_| undo_token.is_some());
    let Some(plan_id) = plan_id else {
        update_event_state(work.conn(), event, "unknown_price", Some("unknown_price")).await?;
        work.commit().await?;
        return Ok("unknown_price");
    };
    let status = provider_status.as_str();
    let cancellation_update_allowed = before.as_ref().is_none_or(|previous| {
        previous
            .cancel_requested_at
            .is_none_or(|requested_at| event.occurred_at >= requested_at)
            && previous
                .cancel_undo_requested_at
                .is_none_or(|requested_at| event.occurred_at >= requested_at)
    });
    let old_status = before.as_ref().map(|row| row.status.as_str());
    let past_due_since = if status == "past_due" {
        if old_status == Some("past_due") {
            before.as_ref().and_then(|row| row.past_due_since)
        } else {
            // Grace begins when this worker first applies the transition, not at Paddle's event time.
            Some(
                sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
                    .fetch_one(work.conn())
                    .await?,
            )
        }
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO tenant_subscriptions
           (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_customer_id,paddle_status,provider_occurred_at,provider_event_id,past_due_since,next_billed_at,
            pending_plan_id,pending_plan_requested_at,pending_plan_effective_at,pending_plan_confirmed_at,cancel_scheduled_at,cancel_requested_at,cancel_requested_effective_at,cancel_undo_requested_at,
            pending_plan_undo_requested_at,pending_plan_undo_uncertain_at,pending_plan_undo_recheck_at,pending_plan_undone_at)
         VALUES ($1,$2,$3,'paddle',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,CASE WHEN $16 THEN $15 ELSE NULL END,NULL,NULL,NULL,$18,$19,$20,$21)
         ON CONFLICT (tenant_id) DO UPDATE SET plan_id=EXCLUDED.plan_id,status=EXCLUDED.status,source='paddle',
           paddle_subscription_id=EXCLUDED.paddle_subscription_id,paddle_customer_id=EXCLUDED.paddle_customer_id,
           paddle_status=EXCLUDED.paddle_status,
           provider_occurred_at=EXCLUDED.provider_occurred_at,provider_event_id=EXCLUDED.provider_event_id,
           past_due_since=EXCLUDED.past_due_since,next_billed_at=EXCLUDED.next_billed_at,
           pending_plan_id=EXCLUDED.pending_plan_id,pending_plan_requested_at=EXCLUDED.pending_plan_requested_at,
           pending_plan_effective_at=EXCLUDED.pending_plan_effective_at,
           pending_plan_confirmed_at=EXCLUDED.pending_plan_confirmed_at,
           pending_plan_undo_requested_at=EXCLUDED.pending_plan_undo_requested_at,
           pending_plan_undo_uncertain_at=EXCLUDED.pending_plan_undo_uncertain_at,
           pending_plan_undo_recheck_at=EXCLUDED.pending_plan_undo_recheck_at,
           pending_plan_undone_at=EXCLUDED.pending_plan_undone_at,
           cancel_scheduled_at=CASE WHEN $17 AND EXCLUDED.paddle_status='canceled' THEN NULL WHEN $17 AND $16 THEN $15 ELSE tenant_subscriptions.cancel_scheduled_at END,
           cancel_requested_at=CASE WHEN $17 AND (EXCLUDED.paddle_status='canceled' OR $16) THEN NULL ELSE tenant_subscriptions.cancel_requested_at END,
           cancel_requested_effective_at=CASE WHEN $17 AND (EXCLUDED.paddle_status='canceled' OR $16) THEN NULL ELSE tenant_subscriptions.cancel_requested_effective_at END,
           cancel_undo_requested_at=CASE WHEN $17 AND (EXCLUDED.paddle_status='canceled' OR $16) THEN NULL ELSE tenant_subscriptions.cancel_undo_requested_at END",
    ).bind(tenant_id).bind(plan_id).bind(status).bind(subscription_id).bind(event.paddle_customer_id.as_deref())
        .bind(event.subscription_status.as_deref()).bind(event.occurred_at).bind(&event.paddle_event_id).bind(past_due_since).bind(event.period_ends_at)
        .bind(pending_plan_id).bind(pending_plan_requested_at).bind(pending_plan_effective_at).bind(pending_plan_confirmed_at)
        .bind(event.scheduled_cancel_at).bind(event.scheduled_change_known).bind(cancellation_update_allowed)
        .bind(undo_token).bind(undo_uncertain_at).bind(undo_recheck_at).bind(undone_at)
        .execute(work.conn()).await?;
    let subscription_pk: Uuid =
        sqlx::query_scalar("SELECT id FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant_id)
            .fetch_one(work.conn())
            .await?;
    audit_log::record_in_tx(
        work.conn(),
        "billing_subscription.provider_changed",
        None,
        Some(tenant_id),
        "billing_subscription",
        Some(&subscription_pk.to_string()),
        &serde_json::json!({
            "event_id": event.paddle_event_id, "plan_id": plan_id, "status": status
        }),
    )
    .await?;
    if status == "past_due" && old_status != Some("past_due") {
        if let Some(period_started_at) = past_due_since {
            let reminders = [
                ("past_due_started", period_started_at),
                (
                    "past_due_day_3",
                    period_started_at + chrono::Duration::days(3),
                ),
                (
                    "past_due_day_6",
                    period_started_at + chrono::Duration::days(6),
                ),
                ("paused", period_started_at + chrono::Duration::days(7)),
            ];
            for (kind, available_at) in reminders {
                sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id,kind,period_started_at) DO NOTHING")
                    .bind(tenant_id).bind(kind).bind(period_started_at).bind(available_at)
                    .execute(work.conn()).await?;
            }
        }
    } else if status == "canceled"
        && event.subscription_status.as_deref() == Some("canceled")
        && before.as_ref().and_then(|row| row.paddle_status.as_deref()) != Some("canceled")
    {
        sqlx::query("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) VALUES ($1,'canceled',$2,$2) ON CONFLICT (tenant_id,kind,period_started_at) DO NOTHING")
            .bind(tenant_id).bind(event.occurred_at).execute(work.conn()).await?;
    }
    if let Some(transaction_id) = event.paddle_transaction_id.as_deref() {
        sqlx::query("UPDATE billing_checkouts SET bound_subscription_id=$3,status='completed' WHERE tenant_id=$1 AND paddle_transaction_id=$2")
            .bind(tenant_id).bind(transaction_id).bind(subscription_id).execute(work.conn()).await?;
    }
    let event_state = if !event.price_ids.is_empty() && mapped_plan.is_none() {
        "unknown_price"
    } else {
        "applied"
    };
    update_event_state(
        work.conn(),
        event,
        event_state,
        (event_state == "unknown_price").then_some("unknown_price"),
    )
    .await?;
    work.commit().await?;
    Ok(event_state)
}

fn is_supported_event_type(event_type: &str) -> bool {
    matches!(
        event_type,
        "subscription.created"
            | "subscription.updated"
            | "subscription.activated"
            | "subscription.past_due"
            | "subscription.paused"
            | "subscription.resumed"
            | "subscription.trialing"
            | "subscription.canceled"
            | "transaction.completed"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::SubsecRound;

    type PendingUndoEventState = (
        Uuid,
        Option<Uuid>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    );

    async fn required_test_pool() -> Option<PgPool> {
        if std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1") {
            let url = std::env::var("DATABASE_URL")
                .expect("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            Some(db::lazy_pool(&url, 4, std::time::Duration::from_secs(5)))
        } else {
            eprintln!("skipping billing event database test: REQUIRE_DB_TESTS is not set");
            None
        }
    }

    #[test]
    fn deleted_tenant_cancellation_error_names_provider_failures() {
        let error = DeletedTenantCancellationError::Provider(
            crate::application::ProviderError::HttpStatus(503),
        );
        assert!(error
            .to_string()
            .contains("Paddle provider operation failed"));
        assert!(error.to_string().contains("HTTP status 503"));
        assert!(!error.to_string().contains("row not found"));
    }

    #[tokio::test]
    async fn queue_metrics_decode_oldest_due_age_as_double_precision() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let event_id = format!("evt_metrics_{}", Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,state,available_at) \
             VALUES ($1,'customer.updated',now(),'pending',now()-interval '1 second'),
                    ($2,'transaction.completed',now(),'failed',now()-interval '1 minute')",
        )
        .bind(&event_id)
        .bind(format!("{event_id}_incomplete"))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE billing_provider_events SET error_code='incomplete_transaction_data' WHERE paddle_event_id=$1")
            .bind(format!("{event_id}_incomplete"))
        .execute(&pool)
        .await
        .unwrap();

        let (due, age, issues) = event_queue_health_for(&pool, Some(&event_id))
            .await
            .unwrap();
        assert_eq!(due, 1, "incomplete transaction rows cannot be claimed");
        assert_eq!(
            issues, 1,
            "incomplete transactions remain visible as issues"
        );
        let oldest_due_age = age.expect("a claimable row has an oldest due age");
        assert!(oldest_due_age.is_finite() && (1.0..10.0).contains(&oldest_due_age));
        sqlx::query("DELETE FROM billing_provider_events WHERE paddle_event_id LIKE ($1 || '%')")
            .bind(event_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn detached_binding_after_resolution_is_ignored_without_rebinding() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Detached billing event race",
            &format!("detached-race-{}", Uuid::new_v4().simple()),
        )
        .await;
        let plan_id: Uuid =
            sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default ORDER BY id LIMIT 1")
                .fetch_one(&seed)
                .await
                .unwrap();
        let subscription_id = format!("sub_detach_race_{}", Uuid::new_v4().simple());
        let checkout_id = format!("txn_detach_race_{}", Uuid::new_v4().simple());
        let previous_event = format!("evt_seed_{}", Uuid::new_v4().simple());
        let mut setup = seed.begin().await.unwrap();
        sqlx::query("INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id) VALUES ($1,$2,'active','paddle',$3,'active',now()-interval '1 day',$4)")
            .bind(tenant_id).bind(plan_id).bind(&subscription_id).bind(previous_event)
            .execute(&mut *setup).await.unwrap();
        sqlx::query("INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,bound_subscription_id,status,expires_at) VALUES ($1,$2,$3,$4,'completed',now()+interval '1 day')")
            .bind(tenant_id).bind(plan_id).bind(&checkout_id).bind(&subscription_id)
            .execute(&mut *setup).await.unwrap();
        setup.commit().await.unwrap();

        let paddle_event_id = format!("evt_detach_race_{}", Uuid::new_v4().simple());
        let seeded_tenant: Option<Uuid> = sqlx::query_scalar(
            "SELECT tenant_id FROM billing_checkouts WHERE paddle_transaction_id=$1",
        )
        .bind(&checkout_id)
        .fetch_optional(&seed)
        .await
        .unwrap();
        assert_eq!(seeded_tenant, Some(tenant_id));
        let seeded_resolution: Option<Uuid> =
            sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
                .bind(&checkout_id)
                .bind(&subscription_id)
                .bind(&paddle_event_id)
                .fetch_one(&seed)
                .await
                .unwrap();
        let event_row: Uuid = sqlx::query_scalar("INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_subscription_id,paddle_transaction_id,subscription_status) VALUES ($1,'subscription.updated',now()+interval '1 second',$2,$3,'active') RETURNING id")
            .bind(&paddle_event_id).bind(&subscription_id).bind(&checkout_id)
            .fetch_one(&pool).await.unwrap();
        let resolved: Option<Uuid> =
            sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
                .bind(&checkout_id)
                .bind(&subscription_id)
                .bind(&paddle_event_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(seeded_resolution, Some(tenant_id));
        assert_eq!(
            resolved, seeded_resolution,
            "runtime resolver disagrees with the fixture resolver"
        );
        let event = claim(&pool, Some(event_row)).await.unwrap().unwrap();

        let mut detach = seed.begin().await.unwrap();
        sqlx::query("UPDATE tenant_subscriptions SET source='manual',paddle_subscription_id=NULL,paddle_status=NULL,provider_occurred_at=NULL,provider_event_id=NULL WHERE tenant_id=$1")
            .bind(tenant_id).execute(&mut *detach).await.unwrap();
        sqlx::query("UPDATE billing_checkouts SET status='detached' WHERE tenant_id=$1 AND paddle_transaction_id=$2")
            .bind(tenant_id).bind(&checkout_id).execute(&mut *detach).await.unwrap();
        detach.commit().await.unwrap();

        assert_eq!(
            apply_for_tenant(&pool, &event, tenant_id).await.unwrap(),
            "ignored"
        );
        let mut verify = seed.begin().await.unwrap();
        let manual: (String, Option<String>) = sqlx::query_as(
            "SELECT source,paddle_subscription_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&mut *verify)
        .await
        .unwrap();
        verify.commit().await.unwrap();
        let state: String =
            sqlx::query_scalar("SELECT state FROM billing_provider_events WHERE id=$1")
                .bind(event_row)
                .fetch_one(&seed)
                .await
                .unwrap();
        assert_eq!(manual, ("manual".into(), None));
        assert_eq!(state, "ignored");
    }

    #[tokio::test]
    async fn past_due_price_never_grants_a_plan_without_a_pending_intent() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Past due price does not grant plan",
            &format!("past-due-plan-{}", Uuid::new_v4().simple()),
        )
        .await;
        let suffix = Uuid::new_v4().simple().to_string();
        let original_price = format!("pri_past_due_original_{suffix}");
        let reported_price = format!("pri_past_due_reported_{suffix}");
        let original_plan: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_plans (name,monthly_price_cents,provider_price_id) \
             VALUES ($1,100,$2) RETURNING id",
        )
        .bind(format!("Past due original {suffix}"))
        .bind(&original_price)
        .fetch_one(&seed)
        .await
        .unwrap();
        let reported_plan: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_plans (name,monthly_price_cents,provider_price_id) \
             VALUES ($1,200,$2) RETURNING id",
        )
        .bind(format!("Past due reported {suffix}"))
        .bind(&reported_price)
        .fetch_one(&seed)
        .await
        .unwrap();
        let subscription_id = format!("sub_past_due_plan_{suffix}");
        sqlx::query(
            "INSERT INTO tenant_subscriptions \
             (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status, \
              provider_occurred_at,provider_event_id) \
             VALUES ($1,$2,'active','paddle',$3,'active',now()-interval '1 day',$4)",
        )
        .bind(tenant_id)
        .bind(original_plan)
        .bind(&subscription_id)
        .bind(format!("evt_past_due_seed_{suffix}"))
        .execute(&seed)
        .await
        .unwrap();

        let past_due_id = format!("evt_past_due_no_intent_{suffix}");
        let past_due_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) \
             VALUES ($1,'subscription.past_due',now(),$2,$3,'past_due') RETURNING id",
        )
        .bind(&past_due_id)
        .bind(&subscription_id)
        .bind(vec![reported_price.clone()])
        .fetch_one(&pool)
        .await
        .unwrap();
        let past_due_event = claim(&pool, Some(past_due_row)).await.unwrap().unwrap();
        assert_eq!(
            apply_for_tenant(&pool, &past_due_event, tenant_id)
                .await
                .unwrap(),
            "applied"
        );
        let past_due_state: (Uuid, String, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT plan_id,status,past_due_since FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(past_due_state.0, original_plan);
        assert_eq!(past_due_state.1, "past_due");
        assert!(past_due_state.2.is_some(), "past_due_since must be set");

        let active_id = format!("evt_active_after_past_due_{suffix}");
        let active_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) \
             VALUES ($1,'subscription.activated',now()+interval '1 second',$2,$3,'active') RETURNING id",
        )
        .bind(&active_id)
        .bind(&subscription_id)
        .bind(vec![reported_price])
        .fetch_one(&pool)
        .await
        .unwrap();
        let active_event = claim(&pool, Some(active_row)).await.unwrap().unwrap();
        assert_eq!(
            apply_for_tenant(&pool, &active_event, tenant_id)
                .await
                .unwrap(),
            "applied"
        );
        let active_plan: Uuid =
            sqlx::query_scalar("SELECT plan_id FROM tenant_subscriptions WHERE tenant_id=$1")
                .bind(tenant_id)
                .fetch_one(&seed)
                .await
                .unwrap();
        assert_eq!(active_plan, reported_plan);
    }

    #[tokio::test]
    async fn pending_immediate_upgrade_survives_grace_sweep_until_active_event() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Pending immediate upgrade grace",
            &format!("pending-immediate-{}", Uuid::new_v4().simple()),
        )
        .await;
        let suffix = Uuid::new_v4().simple().to_string();
        let original_price = format!("pri_pending_original_{suffix}");
        let requested_price = format!("pri_pending_requested_{suffix}");
        let original_plan: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_plans (name,monthly_price_cents,provider_price_id) \
             VALUES ($1,100,$2) RETURNING id",
        )
        .bind(format!("Pending original {suffix}"))
        .bind(&original_price)
        .fetch_one(&seed)
        .await
        .unwrap();
        let requested_plan: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_plans (name,monthly_price_cents,provider_price_id) \
             VALUES ($1,200,$2) RETURNING id",
        )
        .bind(format!("Pending requested {suffix}"))
        .bind(&requested_price)
        .fetch_one(&seed)
        .await
        .unwrap();
        let subscription_id = format!("sub_pending_immediate_{suffix}");
        sqlx::query(
            "INSERT INTO tenant_subscriptions \
             (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status, \
              provider_occurred_at,provider_event_id,pending_plan_id,pending_plan_requested_at, \
              pending_plan_effective_at) \
             VALUES ($1,$2,'active','paddle',$3,'active',now()-interval '1 day',$4,$5, \
                     now()-interval '10 minutes',now()-interval '5 minutes')",
        )
        .bind(tenant_id)
        .bind(original_plan)
        .bind(&subscription_id)
        .bind(format!("evt_pending_seed_{suffix}"))
        .bind(requested_plan)
        .execute(&seed)
        .await
        .unwrap();

        sweep_pending_plan_changes(&pool).await.unwrap();
        let after_sweep: (Uuid, Option<Uuid>) = sqlx::query_as(
            "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(after_sweep, (original_plan, Some(requested_plan)));

        let past_due_id = format!("evt_pending_past_due_{suffix}");
        let past_due_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) \
             VALUES ($1,'subscription.past_due',now(),$2,$3,'past_due') RETURNING id",
        )
        .bind(&past_due_id)
        .bind(&subscription_id)
        .bind(vec![requested_price.clone()])
        .fetch_one(&pool)
        .await
        .unwrap();
        let past_due_event = claim(&pool, Some(past_due_row)).await.unwrap().unwrap();
        apply_for_tenant(&pool, &past_due_event, tenant_id)
            .await
            .unwrap();
        let after_past_due: (Uuid, Option<Uuid>) = sqlx::query_as(
            "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(after_past_due, (original_plan, None));

        let active_id = format!("evt_pending_active_{suffix}");
        let active_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) \
             VALUES ($1,'subscription.activated',now()+interval '1 second',$2,$3,'active') RETURNING id",
        )
        .bind(&active_id)
        .bind(&subscription_id)
        .bind(vec![requested_price])
        .fetch_one(&pool)
        .await
        .unwrap();
        let active_event = claim(&pool, Some(active_row)).await.unwrap().unwrap();
        apply_for_tenant(&pool, &active_event, tenant_id)
            .await
            .unwrap();
        let active_state: (Uuid, Option<Uuid>) = sqlx::query_as(
            "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(active_state, (requested_plan, None));
    }

    #[tokio::test]
    async fn current_price_snapshot_keeps_pending_change_until_confirmation_and_sweep() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let suffix = Uuid::new_v4().simple().to_string();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Current price snapshot with pending change",
            &format!("current-pending-{suffix}"),
        )
        .await;
        let current_price = format!("pri_current_{suffix}");
        let pending_price = format!("pri_pending_{suffix}");
        let current_plan: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_plans (name,monthly_price_cents,provider_price_id) \
             VALUES ($1,100,$2) RETURNING id",
        )
        .bind(format!("Current plan {suffix}"))
        .bind(&current_price)
        .fetch_one(&seed)
        .await
        .unwrap();
        let pending_plan: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_plans (name,monthly_price_cents,provider_price_id) \
             VALUES ($1,50,$2) RETURNING id",
        )
        .bind(format!("Pending plan {suffix}"))
        .bind(&pending_price)
        .fetch_one(&seed)
        .await
        .unwrap();
        let subscription_id = format!("sub_current_pending_{suffix}");
        sqlx::query(
            "INSERT INTO tenant_subscriptions \
             (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at, \
              provider_event_id,pending_plan_id,pending_plan_requested_at,pending_plan_effective_at, \
              pending_plan_undo_requested_at,pending_plan_undo_recheck_at) \
             VALUES ($1,$2,'active','paddle',$3,'active',now()-interval '1 day',$4,$5, \
                     now()-interval '10 minutes',now()+interval '1 hour',now(),now()+interval '2 minutes')",
        )
        .bind(tenant_id)
        .bind(current_plan)
        .bind(&subscription_id)
        .bind(format!("evt_seed_{suffix}"))
        .bind(pending_plan)
        .execute(&seed)
        .await
        .unwrap();

        let current_event_id = format!("evt_current_repeat_{suffix}");
        let current_event_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) \
             VALUES ($1,'subscription.updated',now(),$2,$3,'active') RETURNING id",
        )
        .bind(&current_event_id)
        .bind(&subscription_id)
        .bind(vec![current_price])
        .fetch_one(&pool)
        .await
        .unwrap();
        let current_event = claim(&pool, Some(current_event_row))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            apply_for_tenant(&pool, &current_event, tenant_id)
                .await
                .unwrap(),
            "applied"
        );
        let after_current: PendingUndoEventState = sqlx::query_as(
            "SELECT plan_id,pending_plan_id,pending_plan_effective_at,pending_plan_undo_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(after_current.0, current_plan);
        assert_eq!(after_current.1, Some(pending_plan));
        assert!(after_current.2.is_some_and(|at| at > Utc::now()));
        assert!(
            after_current.3.is_some(),
            "event processing leaves the in-flight undo marker alone"
        );

        let pending_event_id = format!("evt_pending_confirm_{suffix}");
        let pending_event_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,price_ids,subscription_status) \
             VALUES ($1,'subscription.updated',now()+interval '1 second',$2,$3,'active') RETURNING id",
        )
        .bind(&pending_event_id)
        .bind(&subscription_id)
        .bind(vec![pending_price])
        .fetch_one(&pool)
        .await
        .unwrap();
        let pending_event = claim(&pool, Some(pending_event_row))
            .await
            .unwrap()
            .unwrap();
        apply_for_tenant(&pool, &pending_event, tenant_id)
            .await
            .unwrap();
        let confirmed: (Uuid, Option<Uuid>, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT plan_id,pending_plan_id,pending_plan_confirmed_at FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(confirmed.0, current_plan);
        assert_eq!(confirmed.1, Some(pending_plan));
        assert!(confirmed.2.is_some());

        sqlx::query(
            "UPDATE tenant_subscriptions SET pending_plan_effective_at=now()-interval '1 second' WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
        sweep_pending_plan_changes(&pool).await.unwrap();
        let reserved: (Uuid, Option<Uuid>) = sqlx::query_as(
            "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(reserved, (current_plan, Some(pending_plan)));
        sqlx::query(
            "UPDATE tenant_subscriptions SET pending_plan_undo_requested_at=NULL,pending_plan_undo_recheck_at=NULL WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .execute(&seed)
        .await
        .unwrap();
        sweep_pending_plan_changes(&pool).await.unwrap();
        let applied: (Uuid, Option<Uuid>) = sqlx::query_as(
            "SELECT plan_id,pending_plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(applied, (pending_plan, None));
        let undo_marker: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT pending_plan_undo_requested_at FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert!(
            undo_marker.is_none(),
            "the downgrade applies after the undo reservation is released"
        );
    }

    #[tokio::test]
    async fn manual_assignment_detaches_an_expired_unbound_checkout_and_ignores_late_event() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Manual plan wins late checkout",
            &format!("manual-late-{}", Uuid::new_v4().simple()),
        )
        .await;
        let plan_id: Uuid =
            sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default ORDER BY id LIMIT 1")
                .fetch_one(&seed)
                .await
                .unwrap();
        let old_subscription = format!("sub_manual_late_{}", Uuid::new_v4().simple());
        let late_subscription = format!("sub_late_checkout_{}", Uuid::new_v4().simple());
        let transaction_id = format!("txn_late_expired_{}", Uuid::new_v4().simple());
        let mut setup = seed.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO tenant_subscriptions \
             (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status) \
             VALUES ($1,$2,'canceled','paddle',$3,'canceled')",
        )
        .bind(tenant_id)
        .bind(plan_id)
        .bind(old_subscription)
        .execute(&mut *setup)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO billing_checkouts \
             (tenant_id,plan_id,paddle_transaction_id,status,expires_at) \
             VALUES ($1,$2,$3,'expired',now()-interval '1 day')",
        )
        .bind(tenant_id)
        .bind(plan_id)
        .bind(&transaction_id)
        .execute(&mut *setup)
        .await
        .unwrap();
        let event_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,paddle_transaction_id,subscription_status) \
             VALUES ($1,'subscription.updated',now(),$2,$3,'active') RETURNING id",
        )
        .bind(format!("evt_manual_late_{}", Uuid::new_v4().simple()))
        .bind(&late_subscription)
        .bind(&transaction_id)
        .fetch_one(&mut *setup)
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let event = claim(&pool, Some(event_row)).await.unwrap().unwrap();

        let mut assignment = db::testing::owner_tx().await;
        db::testing::become_runtime(&mut assignment).await;
        let outcome: String = sqlx::query_scalar(
            "SELECT outcome FROM xtenant.platform_subscription_set(NULL,$1,$2,'active')",
        )
        .bind(tenant_id)
        .bind(plan_id)
        .fetch_one(&mut *assignment)
        .await
        .unwrap();
        assert_eq!(outcome, "ok");
        assignment.commit().await.unwrap();

        assert_eq!(apply(&pool, &event).await.unwrap(), "ignored");
        let subscription: (String, String, Option<String>, Uuid) = sqlx::query_as(
            "SELECT source,status,paddle_subscription_id,plan_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(
            subscription,
            ("manual".into(), "active".into(), None, plan_id)
        );
        let state: String =
            sqlx::query_scalar("SELECT state FROM billing_provider_events WHERE id=$1")
                .bind(event_row)
                .fetch_one(&seed)
                .await
                .unwrap();
        assert_eq!(state, "ignored");
    }

    #[tokio::test]
    async fn past_due_grace_starts_after_waiting_for_the_tenant_lock() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Grace follows tenant lock",
            &format!("grace-lock-{}", Uuid::new_v4().simple()),
        )
        .await;
        let plan_id: Uuid =
            sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default ORDER BY id LIMIT 1")
                .fetch_one(&seed)
                .await
                .unwrap();
        let subscription_id = format!("sub_grace_lock_{}", Uuid::new_v4().simple());
        let event_id = format!("evt_grace_lock_{}", Uuid::new_v4().simple());
        let mut setup = seed.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO tenant_subscriptions \
             (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id) \
             VALUES ($1,$2,'active','paddle',$3,'active',now()-interval '1 day','evt_before_grace_lock')",
        )
        .bind(tenant_id)
        .bind(plan_id)
        .bind(&subscription_id)
        .execute(&mut *setup)
        .await
        .unwrap();
        let event_row: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events \
             (paddle_event_id,event_type,occurred_at,paddle_subscription_id,subscription_status) \
             VALUES ($1,'subscription.past_due',now()-interval '1 day',$2,'past_due') RETURNING id",
        )
        .bind(&event_id)
        .bind(&subscription_id)
        .fetch_one(&mut *setup)
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let event = claim(&pool, Some(event_row)).await.unwrap().unwrap();

        let mut lock_tx = seed.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(tenant_id.to_string())
            .execute(&mut *lock_tx)
            .await
            .unwrap();
        let apply_pool = pool.clone();
        let mut apply_task =
            tokio::spawn(async move { apply_for_tenant(&apply_pool, &event, tenant_id).await });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let released_at = Utc::now();
        lock_tx.commit().await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), &mut apply_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            "applied"
        );
        let grace_start: DateTime<Utc> = sqlx::query_scalar(
            "SELECT past_due_since FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert!(
            grace_start >= released_at,
            "grace start {grace_start} must not precede lock release {released_at}"
        );
    }

    #[tokio::test]
    async fn concurrent_first_subscription_events_choose_one_tenant_binding() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Concurrent Paddle subscription events",
            &format!("concurrent-paddle-{}", Uuid::new_v4().simple()),
        )
        .await;
        let run_id = Uuid::new_v4().simple().to_string();
        let price_id = format!("pri_concurrent_{run_id}");
        let plan_id: Uuid = sqlx::query_scalar("INSERT INTO billing_plans (name,monthly_price_cents,token_allowance,conversation_allowance,provider_price_id) VALUES ($1,1200,100,10,$2) RETURNING id")
            .bind(format!("Concurrent Paddle {run_id}")).bind(&price_id)
            .fetch_one(&seed).await.unwrap();
        let subscriptions = [
            format!("sub_concurrent_a_{run_id}"),
            format!("sub_concurrent_b_{run_id}"),
        ];
        let transactions = [
            format!("txn_concurrent_a_{run_id}"),
            format!("txn_concurrent_b_{run_id}"),
        ];
        let mut setup = seed.begin().await.unwrap();
        for index in 0..2 {
            sqlx::query("INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,bound_subscription_id,status,expires_at) VALUES ($1,$2,$3,$4,'open',now()+interval '1 day')")
                .bind(tenant_id).bind(plan_id).bind(&transactions[index]).bind(&subscriptions[index])
                .execute(&mut *setup).await.unwrap();
        }
        setup.commit().await.unwrap();

        let mut events = Vec::new();
        for index in 0..2 {
            let paddle_event_id = format!("evt_concurrent_{index}_{run_id}");
            let seeded_tenant: Option<Uuid> = sqlx::query_scalar(
                "SELECT tenant_id FROM billing_checkouts WHERE paddle_transaction_id=$1",
            )
            .bind(&transactions[index])
            .fetch_optional(&seed)
            .await
            .unwrap();
            assert_eq!(seeded_tenant, Some(tenant_id));
            let seeded_resolution: Option<Uuid> =
                sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
                    .bind(&transactions[index])
                    .bind(&subscriptions[index])
                    .bind(&paddle_event_id)
                    .fetch_one(&seed)
                    .await
                    .unwrap();
            let event_row: Uuid = sqlx::query_scalar("INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_subscription_id,paddle_transaction_id,price_ids,subscription_status) VALUES ($1,'subscription.activated',now()+($2::int * interval '1 second'),$3,$4,$5,'active') RETURNING id")
                .bind(&paddle_event_id).bind(index as i32).bind(&subscriptions[index])
                .bind(&transactions[index]).bind(vec![price_id.clone()])
                .fetch_one(&pool).await.unwrap();
            let event = claim(&pool, Some(event_row)).await.unwrap().unwrap();
            let resolved: Option<Uuid> =
                sqlx::query_scalar("SELECT xtenant.billing_provider_event_tenant($1,$2,$3)")
                    .bind(&transactions[index])
                    .bind(&subscriptions[index])
                    .bind(&paddle_event_id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(seeded_resolution, Some(tenant_id));
            assert_eq!(
                resolved, seeded_resolution,
                "runtime resolver disagrees with the fixture resolver"
            );
            events.push(event);
        }
        let (first, second) = tokio::join!(
            apply_for_tenant(&pool, &events[0], tenant_id),
            apply_for_tenant(&pool, &events[1], tenant_id),
        );
        let outcomes = [
            (events[0].paddle_subscription_id.as_deref(), first.unwrap()),
            (events[1].paddle_subscription_id.as_deref(), second.unwrap()),
        ];
        assert_eq!(
            outcomes
                .iter()
                .filter(|(_, outcome)| *outcome == "applied")
                .count(),
            1
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|(_, outcome)| *outcome == "conflict")
                .count(),
            1
        );
        let mut verify = seed.begin().await.unwrap();
        let subscription_id: String = sqlx::query_scalar(
            "SELECT paddle_subscription_id FROM tenant_subscriptions WHERE tenant_id=$1",
        )
        .bind(tenant_id)
        .fetch_one(&mut *verify)
        .await
        .unwrap();
        verify.commit().await.unwrap();
        let applied_subscription = outcomes
            .iter()
            .find_map(|(subscription_id, outcome)| {
                (*outcome == "applied").then_some(*subscription_id)
            })
            .flatten();
        assert_eq!(Some(subscription_id.as_str()), applied_subscription);
    }

    #[tokio::test]
    async fn stale_reminder_release_cannot_revert_newer_sent_attempt() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed,
            "Reminder attempt fencing",
            &format!("reminder-fence-{}", Uuid::new_v4().simple()),
        )
        .await;
        let period_started_at = Utc::now();
        let mut setup = seed.begin().await.unwrap();
        let reminder_id: Uuid = sqlx::query_scalar("INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at,status,attempts,claimed_at) VALUES ($1,'past_due_day_6',$2,now(),'sending',2,now()) RETURNING id")
            .bind(tenant_id).bind(period_started_at).fetch_one(&mut *setup).await.unwrap();
        setup.commit().await.unwrap();
        let seeded_status: Option<(String, i32)> =
            sqlx::query_as("SELECT status,attempts FROM billing_emails WHERE id=$1")
                .bind(reminder_id)
                .fetch_optional(&seed)
                .await
                .unwrap();
        assert_eq!(seeded_status, Some(("sending".into(), 2)));
        {
            let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
                .await
                .unwrap();
            let newer = ClaimedReminder {
                id: reminder_id,
                tenant_id,
                kind: "past_due_day_6".into(),
                period_started_at,
                attempts: 2,
                delivered_user_ids: Vec::new(),
            };
            complete_reminder_claim(work.conn(), &newer).await.unwrap();
            let runtime_status: Option<String> =
                sqlx::query_scalar("SELECT status FROM billing_emails WHERE id=$1")
                    .bind(reminder_id)
                    .fetch_optional(work.conn())
                    .await
                    .unwrap();
            assert_eq!(runtime_status.as_deref(), Some("sent"));
            work.commit().await.unwrap();
        }
        release_reminder_claim(&pool, reminder_id, tenant_id, 1, "delivery_failed")
            .await
            .unwrap();
        let mut verify = seed.begin().await.unwrap();
        let status: (String, i32) =
            sqlx::query_as("SELECT status,attempts FROM billing_emails WHERE id=$1")
                .bind(reminder_id)
                .fetch_one(&mut *verify)
                .await
                .unwrap();
        verify.commit().await.unwrap();
        assert_eq!(status, ("sent".into(), 2));
    }

    struct TakeoverOnFirstReminderSend {
        pool: PgPool,
        seed_pool: PgPool,
        tenant_id: Uuid,
        reminder_id: Uuid,
        sent_to: std::sync::Mutex<Vec<String>>,
        takeover_attempts: std::sync::Mutex<Option<i32>>,
    }

    #[async_trait::async_trait]
    impl email::EmailSender for TakeoverOnFirstReminderSend {
        fn is_configured(&self) -> bool {
            true
        }

        async fn send(&self, message: email::EmailMessage) -> email::EmailDeliveryStatus {
            let first_send = {
                let mut sent_to = self.sent_to.lock().unwrap();
                sent_to.push(message.to);
                sent_to.len() == 1
            };
            if first_send {
                sqlx::query(
                    "UPDATE billing_emails SET claimed_at=now()-interval '6 minutes' WHERE id=$1",
                )
                .bind(self.reminder_id)
                .execute(&self.seed_pool)
                .await
                .unwrap();
                let mut work = db::UnitOfWork::begin_for_tenant(&self.pool, self.tenant_id)
                    .await
                    .unwrap();
                let takeover: Option<(Uuid, i32)> =
                    sqlx::query_as("SELECT id,attempts FROM xtenant.billing_email_claim($1)")
                        .bind(Some(self.tenant_id))
                        .fetch_optional(work.conn())
                        .await
                        .unwrap();
                let (id, attempts) = takeover.expect("second attempt takes over the expired claim");
                assert_eq!(id, self.reminder_id);
                *self.takeover_attempts.lock().unwrap() = Some(attempts);
                work.commit().await.unwrap();
            }
            email::EmailDeliveryStatus::Sent
        }
    }

    #[tokio::test]
    async fn reminder_stops_sending_when_a_second_attempt_takes_over() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed_pool = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed_pool,
            "Reminder sender claim fencing",
            &format!("reminder-send-fence-{}", Uuid::new_v4().simple()),
        )
        .await;
        let plan_id: Uuid =
            sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default ORDER BY id LIMIT 1")
                .fetch_one(&seed_pool)
                .await
                .unwrap();
        for index in 0..2 {
            db::testing::insert_tenant_member(
                &seed_pool,
                tenant_id,
                &format!("reminder-fence-{index}-{}@example.test", Uuid::new_v4()),
                &format!("Reminder Fence {index}"),
                "owner",
            )
            .await;
        }
        let period_started_at = Utc::now().round_subsecs(6);
        let mut setup = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO tenant_subscriptions (tenant_id,plan_id,status,source,past_due_since) \
             VALUES ($1,$2,'past_due','manual',$3)",
        )
        .bind(tenant_id)
        .bind(plan_id)
        .bind(period_started_at)
        .execute(setup.conn())
        .await
        .unwrap();
        let reminder_id: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at) \
             VALUES ($1,'past_due_started',$2,now()) RETURNING id",
        )
        .bind(tenant_id)
        .bind(period_started_at)
        .fetch_one(setup.conn())
        .await
        .unwrap();
        setup.commit().await.unwrap();

        let sender = TakeoverOnFirstReminderSend {
            pool: pool.clone(),
            seed_pool,
            tenant_id,
            reminder_id,
            sent_to: std::sync::Mutex::new(Vec::new()),
            takeover_attempts: std::sync::Mutex::new(None),
        };
        assert!(deliver_one_reminder_for_tenant(
            &pool,
            &sender,
            "https://dashboard.example.test",
            Some(tenant_id),
        )
        .await
        .unwrap());
        assert_eq!(*sender.takeover_attempts.lock().unwrap(), Some(2));
        assert_eq!(sender.sent_to.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn retry_invalidates_a_live_event_attempt_and_makes_it_due() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let event_id = format!("evt_retry_fence_{}", Uuid::new_v4().simple());
        let row_id: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,state,error_code) \
             VALUES ($1,'subscription.updated',now(),'failed','database_error') RETURNING id",
        )
        .bind(event_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let old_attempt = claim(&pool, Some(row_id)).await.unwrap().unwrap();
        assert_eq!(old_attempt.attempts, 1);
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(retry_provider_event(&mut tx, row_id).await.unwrap(), 1);
        tx.commit().await.unwrap();
        assert!(!release_failed(&pool, &old_attempt, "database_error")
            .await
            .unwrap());
        let retry = claim(&pool, Some(row_id)).await.unwrap().unwrap();
        assert_eq!(retry.attempts, 3);
        sqlx::query("DELETE FROM billing_provider_events WHERE id=$1")
            .bind(row_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn stale_worker_cannot_release_an_event_finished_by_a_later_claim() {
        let Some(pool) = required_test_pool().await else {
            return;
        };
        let seed_pool = db::testing::seed_pool();
        let tenant_id = db::testing::insert_tenant(
            &seed_pool,
            "Stale billing event claim",
            &format!("stale-{}", Uuid::new_v4().simple()),
        )
        .await;
        let plan_id: Uuid =
            sqlx::query_scalar("SELECT id FROM billing_plans WHERE is_default ORDER BY id LIMIT 1")
                .fetch_one(&seed_pool)
                .await
                .unwrap();
        let transaction_id = format!("txn_stale_{}", Uuid::new_v4().simple());
        let mut setup = seed_pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO billing_checkouts (tenant_id,plan_id,paddle_transaction_id,status,expires_at) \
             VALUES ($1,$2,$3,'open',now()+interval '1 day')",
        )
        .bind(tenant_id)
        .bind(plan_id)
        .bind(&transaction_id)
        .execute(&mut *setup)
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let event_id = format!("evt_stale_{}", Uuid::new_v4().simple());
        let row_id: Uuid = sqlx::query_scalar(
            "INSERT INTO billing_provider_events (paddle_event_id,event_type,occurred_at,paddle_transaction_id,currency_code,total_amount_cents) \
             VALUES ($1,'transaction.completed',now(),$2,'USD',500) RETURNING id",
        )
        .bind(&event_id)
        .bind(&transaction_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        let first_attempt = claim(&pool, Some(row_id)).await.unwrap().unwrap();
        assert_eq!(first_attempt.attempts, 1);
        sqlx::query(
            "UPDATE billing_provider_events SET claimed_at=now()-interval '6 minutes' WHERE id=$1",
        )
        .bind(row_id)
        .execute(&pool)
        .await
        .unwrap();
        let second_attempt = claim(&pool, Some(row_id)).await.unwrap().unwrap();
        assert_eq!(second_attempt.attempts, 2);
        assert_eq!(apply(&pool, &second_attempt).await.unwrap(), "applied");

        assert!(!release_failed(&pool, &first_attempt, "database_error")
            .await
            .unwrap());
        let state: (String, i32) =
            sqlx::query_as("SELECT state,attempts FROM billing_provider_events WHERE id=$1")
                .bind(row_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(state, ("applied".into(), 2));
    }
}
