//! Bounded, tenant-free metrics for notification email delivery.

use chrono::{DateTime, Utc};
use sqlx::PgPool;

use super::worker::{Claimed, Outcome};
use crate::email_channel::domain::decision::SkipReason;

pub fn record_outcome(claimed: &Claimed, outcome: &Outcome) {
    match outcome {
        Outcome::Sent if claimed.row_type == "digest" => {
            metrics::counter!("notification_email_digests_sent_total").increment(1);
        }
        Outcome::Sent => metrics::counter!("notification_emails_sent_total").increment(1),
        Outcome::Skipped(reason) => {
            metrics::counter!("notification_emails_skipped_total", "reason" => reason_label(*reason)).increment(1);
        }
        Outcome::Retried => metrics::counter!("notification_emails_retried_total").increment(1),
        Outcome::Failed => metrics::counter!("notification_emails_failed_total").increment(1),
        Outcome::Digested | Outcome::NotClaimed => {}
    }
}

pub fn record_digests_created(count: u64) {
    metrics::counter!("notification_email_digests_created_total").increment(count);
}

/// Separates bounded claim volume from the full queue census.
pub fn record_claimed_queue(depth: usize) {
    metrics::gauge!("notification_email_claimed_last_batch").set(depth as f64);
}

pub async fn refresh_queue_stats(pool: &PgPool, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let (depth, oldest): (i64, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT queue_depth, oldest_due_at FROM xtenant.notification_email_queue_stats()",
    )
    .fetch_one(pool)
    .await?;
    metrics::gauge!("notification_email_queue_depth").set(depth as f64);
    let age = oldest
        .map(|available_at| (now - available_at).num_milliseconds().max(0) as f64 / 1000.0)
        .unwrap_or(0.0);
    metrics::gauge!("notification_email_oldest_due_age_seconds").set(age);
    Ok(())
}

pub const fn reason_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::PreferenceOff => "preference_off",
        SkipReason::MemberInactive => "member_inactive",
        SkipReason::AddressInvalid => "address_invalid",
        SkipReason::AddressSuppressed => "address_suppressed",
        SkipReason::ItemResolved => "item_resolved",
    }
}
