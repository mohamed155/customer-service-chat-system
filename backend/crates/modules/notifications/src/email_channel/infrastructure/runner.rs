//! Bounded worker ticks and periodic maintenance for notification email.

use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use futures::{stream, StreamExt};
use sqlx::PgPool;
use tokio::time::{interval, interval_at, Instant, MissedTickBehavior};
use uuid::Uuid;

use super::{
    digest, metrics,
    worker::{self, Claimed, DeliveryConfig},
};

const CONCURRENCY: usize = 4;
const TICK_INTERVAL: Duration = Duration::from_secs(5);
const METRICS_INTERVAL: Duration = Duration::from_secs(30);
const RETENTION_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RunSummary {
    pub processed: u64,
    pub created_digests: u64,
    pub errors: u64,
    pub claimed: u64,
    pub oldest_due_age_seconds: f64,
}

/// Runs one queue tick, isolating per-row failures so one bad delivery cannot stop the batch.
pub async fn run_once(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &DeliveryConfig,
    digest_hour_utc: u8,
    now: DateTime<Utc>,
) -> RunSummary {
    run_once_with_digest_scan(pool, sender, cfg, digest_hour_utc, now, true).await
}

async fn run_once_with_digest_scan(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &DeliveryConfig,
    digest_hour_utc: u8,
    now: DateTime<Utc>,
    scan_digests: bool,
) -> RunSummary {
    let claims = match worker::claim_batch(pool).await {
        Ok(claims) => claims,
        Err(error) => {
            tracing::error!(%error, "notification email claim failed");
            metrics::record_claimed_queue(0);
            return RunSummary::default();
        }
    };
    let mut last_claim_count = claims.len() as u64;
    let mut oldest_age = claimed_oldest_age(pool, &claims, now).await;
    let mut summary = process_batch(pool, sender, cfg, now, claims).await;

    let digest_scan = if scan_digests {
        digest::create_due_digests(pool, now, digest_hour_utc).await
    } else {
        Ok(0)
    };
    match digest_scan {
        Ok(created) => {
            summary.created_digests = created;
            metrics::record_digests_created(created);
            if created > 0 {
                // Newly formed digests are claimed and sent in this same tick.
                match worker::claim_batch(pool).await {
                    Ok(new_claims) => {
                        last_claim_count = new_claims.len() as u64;
                        oldest_age =
                            oldest_age.max(claimed_oldest_age(pool, &new_claims, now).await);
                        let processed = process_batch(pool, sender, cfg, now, new_claims).await;
                        summary.processed += processed.processed;
                        summary.errors += processed.errors;
                    }
                    Err(error) => {
                        tracing::error!(%error, "notification email post-digest claim failed");
                        summary.errors += 1;
                    }
                }
            }
        }
        Err(error) => {
            tracing::error!(%error, "notification email digest creation failed");
            summary.errors += 1;
        }
    }
    // Includes both claim calls; this is deliberately an estimate, not a tenant-wide count.
    summary.claimed = last_claim_count;
    summary.oldest_due_age_seconds = oldest_age;
    metrics::record_claimed_queue(summary.claimed as usize);
    if let Err(error) = metrics::refresh_queue_stats(pool, now).await {
        tracing::warn!(%error, "notification email queue metrics refresh failed");
    }
    summary
}

async fn process_batch(
    pool: &PgPool,
    sender: &dyn email::EmailSender,
    cfg: &DeliveryConfig,
    now: DateTime<Utc>,
    claims: Vec<Claimed>,
) -> RunSummary {
    stream::iter(claims.into_iter().map(|claim| async move {
        let result = worker::process_claimed(pool, sender, cfg, now, &claim).await;
        (claim, result)
    }))
    .buffer_unordered(CONCURRENCY)
    .fold(
        RunSummary::default(),
        |mut summary, (claim, result)| async move {
            match result {
                Ok(outcome) => {
                    summary.processed += 1;
                    metrics::record_outcome(&claim, &outcome);
                }
                Err(error) => {
                    summary.errors += 1;
                    tracing::error!(delivery_id = %claim.id, row_type = %claim.row_type, %error,
                    "notification email row processing failed");
                }
            }
            summary
        },
    )
    .await
}

async fn claimed_oldest_age(pool: &PgPool, claims: &[Claimed], now: DateTime<Utc>) -> f64 {
    let mut by_tenant: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for claim in claims {
        by_tenant.entry(claim.tenant_id).or_default().push(claim.id);
    }
    let mut oldest = 0.0_f64;
    for (tenant_id, ids) in by_tenant {
        let mut uow = match db::UnitOfWork::begin_for_tenant(pool, tenant_id).await {
            Ok(uow) => uow,
            Err(error) => {
                tracing::warn!(%error, "notification email queue age Unit of Work failed");
                continue;
            }
        };
        let result: Result<Option<DateTime<Utc>>, sqlx::Error> = sqlx::query_scalar(
            "SELECT min(available_at) FROM (\
                 SELECT available_at FROM notification_email_deliveries \
                  WHERE tenant_id = $1 AND id = ANY($2) \
                 UNION ALL \
                 SELECT available_at FROM notification_email_digests \
                  WHERE tenant_id = $1 AND id = ANY($2)\
             ) claimed",
        )
        .bind(tenant_id)
        .bind(&ids)
        .fetch_one(uow.conn())
        .await;
        match result {
            Ok(Some(available_at)) => {
                oldest = oldest.max((now - available_at).num_milliseconds().max(0) as f64 / 1000.0);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "notification email queue age query failed");
            }
        }
        if let Err(error) = uow.commit().await {
            tracing::warn!(%error, "notification email queue age Unit of Work commit failed");
        }
    }
    oldest
}

/// Runs the email queue, retention sweep, and bounded queue metrics refresh indefinitely.
pub async fn run_email_worker(
    pool: PgPool,
    sender: Arc<dyn email::EmailSender>,
    cfg: Arc<DeliveryConfig>,
    digest_hour_utc: u8,
    retention_days: u32,
) {
    let mut ticks = interval(TICK_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut queue_metrics = interval(METRICS_INTERVAL);
    queue_metrics.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let first_sweep = Duration::from_secs(rand::random::<u64>() % 601);
    let mut retention = interval_at(Instant::now() + first_sweep, RETENTION_INTERVAL);
    retention.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_depth = 0;
    let mut last_digest_scan = Instant::now() - Duration::from_secs(60);

    loop {
        tokio::select! {
            _ = ticks.tick() => {
                let scan_digests = last_digest_scan.elapsed() >= Duration::from_secs(60);
                if scan_digests {
                    last_digest_scan = Instant::now();
                }
                let summary = run_once_with_digest_scan(
                    &pool, sender.as_ref(), &cfg, digest_hour_utc, Utc::now(), scan_digests,
                ).await;
                last_depth = summary.claimed as usize;
            }
            _ = queue_metrics.tick() => {
                metrics::record_claimed_queue(last_depth);
                if let Err(error) = metrics::refresh_queue_stats(&pool, Utc::now()).await {
                    tracing::warn!(%error, "notification email queue metrics refresh failed");
                }
            },
            _ = retention.tick() => {
                let cutoff = Utc::now() - chrono::Duration::days(i64::from(retention_days));
                match sqlx::query_scalar::<_, i64>("SELECT xtenant.notification_email_retention($1)")
                    .bind(cutoff)
                    .fetch_one(&pool)
                    .await
                {
                    Ok(count) => tracing::info!(count, "notification email retention sweep completed"),
                    Err(error) => tracing::warn!(%error, "notification email retention sweep failed"),
                }
            }
        }
        // Age is already measured per claimed tenant in run_once. Queue depth is the number of
        // rows returned by the last claim call, the only safe cross-tenant signal available.
    }
}
