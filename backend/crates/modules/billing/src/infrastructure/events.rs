//! Durable Paddle event processing. Claims are short lived, ordered, and always released on a
//! normal error path so one malformed event cannot hold the queue behind it.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::provider_status::{
    event_is_newer, map_provider_status, paddle_subscription_is_live,
};

pub async fn run_worker(pool: PgPool) {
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
        publish_metrics(&pool).await;
        loop {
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

async fn publish_metrics(pool: &PgPool) {
    let health: Result<(i64, Option<f64>, i64), sqlx::Error> = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE state IN ('pending','failed') AND available_at<=now())::bigint,
                extract(epoch FROM (now()-min(available_at) FILTER (WHERE state IN ('pending','failed') AND available_at<=now()))),
                count(*) FILTER (WHERE state IN ('unmatched','conflict','unknown_price'))::bigint
           FROM billing_provider_events",
    ).fetch_one(pool).await;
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
    #[derive(sqlx::FromRow)]
    struct ClaimedReminder {
        id: Uuid,
        tenant_id: Uuid,
        kind: String,
        period_started_at: DateTime<Utc>,
        attempts: i32,
        delivered_user_ids: Vec<Uuid>,
    }
    let row: Option<ClaimedReminder> = sqlx::query_as(
        "SELECT id,tenant_id,kind,period_started_at,attempts,delivered_user_ids FROM xtenant.billing_email_claim($1)",
    )
    .bind(tenant_filter)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let result = deliver_claimed_reminder(
        pool,
        sender,
        dashboard_url,
        row.id,
        row.tenant_id,
        &row.kind,
        row.period_started_at,
        row.attempts,
        &row.delivered_user_ids,
    )
    .await;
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

#[allow(clippy::too_many_arguments)]
async fn deliver_claimed_reminder(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    dashboard_url: &str,
    id: Uuid,
    tenant_id: Uuid,
    kind: &str,
    period: DateTime<Utc>,
    attempts: i32,
    delivered_user_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if !tenancy::directory::tenant_exists(pool, tenant_id).await? {
        let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        sqlx::query("UPDATE billing_emails SET status='sent',sent_at=now(),claimed_at=NULL,last_error=NULL WHERE id=$1")
            .bind(id).execute(work.conn()).await?;
        work.commit().await?;
        return Ok(());
    }
    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let current: Option<(String, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT status,past_due_since FROM tenant_subscriptions WHERE tenant_id=$1")
            .bind(tenant_id)
            .fetch_optional(work.conn())
            .await?;
    let now = Utc::now();
    let valid = match (kind, current) {
        ("canceled", Some((status, _))) => status == "canceled",
        ("paused", Some((status, Some(started)))) => {
            status == "past_due" && started == period && started + chrono::Duration::days(7) <= now
        }
        (
            "past_due_started" | "past_due_day_3" | "past_due_day_6",
            Some((status, Some(started))),
        ) => status == "past_due" && started == period,
        _ => false,
    };
    if !valid {
        sqlx::query("UPDATE billing_emails SET status='sent',sent_at=now(),claimed_at=NULL,last_error=NULL WHERE id=$1")
            .bind(id).execute(work.conn()).await?;
        work.commit().await?;
        return Ok(());
    }
    work.commit().await?;

    let member_ids = tenancy::members::billing_manager_user_ids(pool, tenant_id).await?;
    let profiles = identity::directory::profiles(pool, &member_ids).await?;
    let subject = match kind {
        "past_due_started" => "Payment needed for your workspace",
        "past_due_day_3" => "Payment reminder for your workspace",
        "past_due_day_6" => "Final payment reminder for your workspace",
        "paused" => "AI replies paused for your workspace",
        "canceled" => "Subscription canceled for your workspace",
        _ => "Billing update for your workspace",
    };
    let billing_url = format!("{}/tenant/billing", dashboard_url.trim_end_matches('/'));
    let pause_date = (period + chrono::Duration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    let body_text = match kind {
        "past_due_started" => format!("Your subscription is past due. AI replies will pause on {pause_date}. Review billing: {billing_url}"),
        "past_due_day_3" => format!("Your subscription payment is still past due. AI replies will pause on {pause_date}. Review billing: {billing_url}"),
        "past_due_day_6" => format!("Final reminder: your subscription is past due. AI replies will pause on {pause_date}. Review billing: {billing_url}"),
        "paused" => format!("Your subscription is past due and AI replies are paused. Review billing: {billing_url}"),
        "canceled" => format!("Your subscription was canceled. Review billing: {billing_url}"),
        _ => format!("Your workspace billing status changed. Review billing: {billing_url}"),
    };
    let mut failed = false;
    for member_id in member_ids {
        if delivered_user_ids.contains(&member_id) {
            continue;
        }
        let Some(profile) = profiles
            .get(&member_id)
            .filter(|profile| profile.deleted_at.is_none())
        else {
            continue;
        };
        let result = sender
            .send(email::EmailMessage {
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
            let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
            sqlx::query("UPDATE billing_emails SET delivered_user_ids=array_append(delivered_user_ids,$2) WHERE id=$1 AND NOT ($2=ANY(delivered_user_ids))")
                .bind(id).bind(profile.id).execute(work.conn()).await?;
            work.commit().await?;
        } else {
            failed = true;
        }
    }
    if failed {
        release_reminder_claim(pool, id, tenant_id, attempts, "delivery_failed").await?;
    } else {
        let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
        sqlx::query("UPDATE billing_emails SET status='sent',sent_at=now(),claimed_at=NULL,last_error=NULL WHERE id=$1")
            .bind(id).execute(work.conn()).await?;
        work.commit().await?;
    }
    Ok(())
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
    sqlx::query("UPDATE billing_emails SET status='pending',claimed_at=NULL,last_error=$2,available_at=now()+make_interval(secs => $3::double precision*(1.0+random())) WHERE id=$1")
        .bind(id).bind(error_code).bind(delay as f64).execute(work.conn()).await?;
    work.commit().await?;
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
}

/// Process at most one due event. Returns true if an event was claimed.
pub async fn process_one(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let event = match claim(pool).await? {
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
                sqlx::query("UPDATE billing_provider_events SET state='unmatched',error_code='mapping_not_found',claimed_at=NULL,updated_at=now() WHERE id=$1")
                    .bind(event.id).execute(pool).await?;
                metrics::counter!("billing_provider_events_processed_total", "outcome" => "unmatched").increment(1);
            } else {
                release_failed(pool, &event, "mapping_not_found").await?;
            }
        }
        Err(ApplyError::Database(error)) => {
            tracing::warn!(event_id = %event.paddle_event_id, error = %error, "billing provider event will retry");
            release_failed(pool, &event, "database_error").await?;
        }
    }
    Ok(true)
}

#[derive(Debug)]
enum ApplyError {
    MissingMapping,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for ApplyError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

async fn update_event_state(
    conn: &mut sqlx::PgConnection,
    event_id: Uuid,
    state: &str,
    error_code: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE billing_provider_events SET state=$2,error_code=$3,claimed_at=NULL,updated_at=now(),applied_at=CASE WHEN $2 IN ('applied','ignored') THEN now() ELSE applied_at END WHERE id=$1")
        .bind(event_id)
        .bind(state)
        .bind(error_code)
        .execute(conn)
        .await?;
    Ok(())
}

async fn update_global_event_state(
    pool: &PgPool,
    event_id: Uuid,
    state: &str,
    error_code: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE billing_provider_events SET state=$2,error_code=$3,claimed_at=NULL,updated_at=now(),applied_at=CASE WHEN $2 IN ('applied','ignored') THEN now() ELSE applied_at END WHERE id=$1")
        .bind(event_id)
        .bind(state)
        .bind(error_code)
        .execute(pool)
        .await?;
    Ok(())
}

async fn claim(pool: &PgPool) -> Result<Option<ProviderEvent>, sqlx::Error> {
    sqlx::query_as::<_, ProviderEvent>(
        "WITH due AS (
           SELECT id FROM billing_provider_events
            WHERE state IN ('pending','failed') AND available_at <= now()
              AND (claimed_at IS NULL OR claimed_at < now() - interval '5 minutes')
            ORDER BY available_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE billing_provider_events e SET claimed_at=now(), attempts=e.attempts+1, updated_at=now()
           FROM due WHERE e.id=due.id
         RETURNING e.id,e.paddle_event_id,e.event_type,e.occurred_at,e.paddle_subscription_id,
                   e.paddle_transaction_id,e.paddle_customer_id,e.price_ids,e.subscription_status,
                   e.currency_code,e.total_amount_cents,e.tax_amount_cents,e.period_ends_at,
                   e.attempts,e.created_at",
    ).fetch_optional(pool).await
}

async fn release_failed(
    pool: &PgPool,
    event: &ProviderEvent,
    error_code: &str,
) -> Result<(), sqlx::Error> {
    let base = 5i64
        .saturating_mul(2i64.saturating_pow(event.attempts.saturating_sub(1).clamp(0, 16) as u32))
        .min(3600);
    sqlx::query(
        "UPDATE billing_provider_events
            SET state='failed',error_code=$2,claimed_at=NULL,updated_at=now(),
                available_at=now() + make_interval(secs => $3::double precision * (1.0 + random()))
          WHERE id=$1",
    )
    .bind(event.id)
    .bind(error_code)
    .bind(base as f64)
    .execute(pool)
    .await?;
    Ok(())
}

async fn apply(pool: &PgPool, event: &ProviderEvent) -> Result<&'static str, ApplyError> {
    if !is_supported_event_type(&event.event_type) {
        update_global_event_state(pool, event.id, "ignored", None).await?;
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
            update_global_event_state(pool, event.id, "ignored", None).await?;
            return Ok("ignored");
        }
        return Err(ApplyError::MissingMapping);
    };

    let mut work = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    if let Some(subscription_id) = event.paddle_subscription_id.as_deref() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(subscription_id)
            .execute(work.conn())
            .await?;
    }

    if event.event_type == "transaction.completed" {
        if let (Some(transaction_id), Some(currency), Some(total)) = (
            event.paddle_transaction_id.as_deref(),
            event.currency_code.as_deref(),
            event.total_amount_cents,
        ) {
            sqlx::query(
                "INSERT INTO billing_transactions (tenant_id,paddle_transaction_id,paddle_subscription_id,currency_code,total_amount_cents,tax_amount_cents,status,paid_at)
                 VALUES ($1,$2,$3,$4,$5,$6,'completed',$7)
                 ON CONFLICT (paddle_transaction_id) DO NOTHING",
            ).bind(tenant_id).bind(transaction_id).bind(event.paddle_subscription_id.as_deref())
                .bind(currency).bind(total).bind(event.tax_amount_cents.unwrap_or(0))
                .bind(event.occurred_at).execute(work.conn()).await?;
            audit_log::record_in_tx(work.conn(), "billing_transaction.completed", None, Some(tenant_id),
                "billing_transaction", Some(transaction_id),
                &serde_json::json!({"event_id":event.paddle_event_id,"total_amount_cents":total,"currency_code":currency})).await?;
        }
        update_event_state(work.conn(), event.id, "applied", None).await?;
        work.commit().await?;
        return Ok("applied");
    }

    let Some(subscription_id) = event.paddle_subscription_id.as_deref() else {
        update_event_state(work.conn(), event.id, "ignored", None).await?;
        work.commit().await?;
        return Ok("ignored");
    };
    let Some(provider_status) = event
        .subscription_status
        .as_deref()
        .and_then(map_provider_status)
    else {
        update_event_state(work.conn(), event.id, "ignored", None).await?;
        work.commit().await?;
        return Ok("ignored");
    };

    let before: Option<SubscriptionBefore> = sqlx::query_as(
        "SELECT plan_id,status,source,paddle_subscription_id,paddle_status,provider_occurred_at,provider_event_id,past_due_since
           FROM tenant_subscriptions WHERE tenant_id=$1 FOR UPDATE",
    )
    .bind(tenant_id)
    .fetch_optional(work.conn())
    .await?;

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
                event.id,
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
            update_event_state(work.conn(), event.id, "ignored", None).await?;
            work.commit().await?;
            return Ok("ignored");
        }
    }

    let mapped_plan: Option<Uuid> = if event.price_ids.is_empty() {
        None
    } else {
        sqlx::query_scalar(
            "SELECT id FROM billing_plans WHERE provider_price_id = ANY($1) ORDER BY id LIMIT 1",
        )
        .bind(&event.price_ids)
        .fetch_optional(work.conn())
        .await?
    };
    let plan_id = mapped_plan.or_else(|| before.as_ref().map(|row| row.plan_id));
    let Some(plan_id) = plan_id else {
        update_event_state(
            work.conn(),
            event.id,
            "unknown_price",
            Some("unknown_price"),
        )
        .await?;
        work.commit().await?;
        return Ok("unknown_price");
    };
    let status = provider_status.as_str();
    let old_status = before.as_ref().map(|row| row.status.as_str());
    let past_due_since = if status == "past_due" {
        if old_status == Some("past_due") {
            before.as_ref().and_then(|row| row.past_due_since)
        } else {
            Some(event.occurred_at)
        }
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO tenant_subscriptions
           (tenant_id,plan_id,status,source,paddle_subscription_id,paddle_customer_id,paddle_status,provider_occurred_at,provider_event_id,past_due_since,next_billed_at)
         VALUES ($1,$2,$3,'paddle',$4,$5,$6,$7,$8,$9,$10)
         ON CONFLICT (tenant_id) DO UPDATE SET plan_id=EXCLUDED.plan_id,status=EXCLUDED.status,source='paddle',
           paddle_subscription_id=EXCLUDED.paddle_subscription_id,paddle_customer_id=EXCLUDED.paddle_customer_id,
           paddle_status=EXCLUDED.paddle_status,
           provider_occurred_at=EXCLUDED.provider_occurred_at,provider_event_id=EXCLUDED.provider_event_id,
           past_due_since=EXCLUDED.past_due_since,next_billed_at=EXCLUDED.next_billed_at",
    ).bind(tenant_id).bind(plan_id).bind(status).bind(subscription_id).bind(event.paddle_customer_id.as_deref())
        .bind(event.subscription_status.as_deref()).bind(event.occurred_at).bind(&event.paddle_event_id).bind(past_due_since).bind(event.period_ends_at)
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
    } else if status == "canceled" && old_status != Some("canceled") {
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
        event.id,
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
}
