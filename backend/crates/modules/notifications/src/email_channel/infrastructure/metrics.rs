//! Bounded, tenant-free metrics for notification email delivery.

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

/// No safe cross-tenant count function exists. This is therefore the number of rows returned
/// by the latest audited claim call, not a total queue census. Age is measured only in each
/// claimed row's tenant Unit of Work and excludes rows the claim function did not return.
pub fn record_claimed_queue(depth: usize, oldest_due_age_seconds: f64) {
    metrics::gauge!("notification_email_queue_depth").set(depth as f64);
    metrics::gauge!("notification_email_oldest_due_age_seconds")
        .set(oldest_due_age_seconds.max(0.0));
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
