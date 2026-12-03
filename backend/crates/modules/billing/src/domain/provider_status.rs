use chrono::{DateTime, Utc};

/// The locally supported subscription state derived from a provider event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionStatus {
    Active,
    PastDue,
    Canceled,
}

impl SubscriptionStatus {
    /// Returns the local access status; Paddle `paused` is locally `canceled` while still live there.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::PastDue => "past_due",
            Self::Canceled => "canceled",
        }
    }
}

/// Map only the provider's documented lifecycle states. Unknown values stay visible to staff and
/// never silently grant or remove access.
pub fn map_provider_status(status: &str) -> Option<SubscriptionStatus> {
    match status {
        "active" | "trialing" => Some(SubscriptionStatus::Active),
        "past_due" => Some(SubscriptionStatus::PastDue),
        "paused" | "canceled" => Some(SubscriptionStatus::Canceled),
        _ => None,
    }
}

/// Paddle owns the subscription until it reports the terminal `canceled` status. In particular,
/// `paused` maps to local `canceled` for access enforcement but remains provider-managed and live.
pub fn paddle_subscription_is_live(raw_status: &str) -> bool {
    raw_status != "canceled"
}

/// Apply an event only when its provider timestamp and stable event ID order after the stored one.
pub fn event_is_newer(
    occurred_at: DateTime<Utc>,
    event_id: &str,
    last_occurred_at: Option<DateTime<Utc>>,
    last_event_id: Option<&str>,
) -> bool {
    match last_occurred_at {
        None => true,
        Some(last_at) if occurred_at > last_at => true,
        Some(last_at) if occurred_at < last_at => false,
        Some(_) => last_event_id.is_none_or(|last_id| event_id > last_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn maps_documented_subscription_statuses_and_rejects_unknown_values() {
        assert_eq!(
            map_provider_status("active"),
            Some(SubscriptionStatus::Active)
        );
        assert_eq!(
            map_provider_status("trialing"),
            Some(SubscriptionStatus::Active)
        );
        assert_eq!(
            map_provider_status("past_due"),
            Some(SubscriptionStatus::PastDue)
        );
        assert_eq!(
            map_provider_status("paused"),
            Some(SubscriptionStatus::Canceled)
        );
        assert_eq!(
            map_provider_status("canceled"),
            Some(SubscriptionStatus::Canceled)
        );
        assert_eq!(map_provider_status("future_state"), None);
    }

    #[test]
    fn paused_pauses_local_access_but_remains_live_until_paddle_reports_canceled() {
        assert_eq!(
            map_provider_status("paused"),
            Some(SubscriptionStatus::Canceled)
        );
        assert!(paddle_subscription_is_live("paused"));

        assert_eq!(
            map_provider_status("active"),
            Some(SubscriptionStatus::Active)
        );
        assert!(paddle_subscription_is_live("active"));

        assert_eq!(
            map_provider_status("canceled"),
            Some(SubscriptionStatus::Canceled)
        );
        assert!(!paddle_subscription_is_live("canceled"));
    }

    #[test]
    fn orders_events_by_occurred_at_then_event_id() {
        let first = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
        let second = first + chrono::Duration::seconds(1);
        assert!(event_is_newer(first, "evt_b", None, None));
        assert!(event_is_newer(second, "evt_a", Some(first), Some("evt_z")));
        assert!(!event_is_newer(first, "evt_a", Some(second), Some("evt_0")));
        assert!(event_is_newer(first, "evt_z", Some(first), Some("evt_a")));
        assert!(!event_is_newer(first, "evt_a", Some(first), Some("evt_z")));
    }
}
