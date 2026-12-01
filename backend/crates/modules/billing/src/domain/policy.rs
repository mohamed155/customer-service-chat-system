use chrono::{DateTime, Duration, Utc};

pub const PAST_DUE_GRACE: Duration = Duration::days(7);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseDecision {
    pub paused: bool,
    pub reason: Option<&'static str>,
    pub pause_at: Option<DateTime<Utc>>,
}

/// The single status-based AI pause rule used by both the real-time gate and billing overview.
/// Missing grace-start data fails closed; the database constraint and migration backfill keep this
/// case out of valid subscription rows.
pub fn subscription_pause(
    status: &str,
    past_due_since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> PauseDecision {
    match status {
        "canceled" => PauseDecision {
            paused: true,
            reason: Some("subscription_status"),
            pause_at: None,
        },
        "past_due" => {
            let pause_at = past_due_since.map(|start| start + PAST_DUE_GRACE);
            let paused = pause_at.is_none_or(|deadline| now >= deadline);
            PauseDecision {
                paused,
                reason: paused.then_some("subscription_status"),
                pause_at,
            }
        }
        _ => PauseDecision {
            paused: false,
            reason: None,
            pause_at: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn past_due_allows_replies_until_the_seven_day_boundary() {
        let started = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
        let deadline = started + PAST_DUE_GRACE;
        let before = subscription_pause(
            "past_due",
            Some(started),
            deadline - Duration::nanoseconds(1),
        );
        assert!(!before.paused);
        assert_eq!(before.reason, None);
        assert_eq!(before.pause_at, Some(deadline));

        let at_boundary = subscription_pause("past_due", Some(started), deadline);
        assert!(at_boundary.paused);
        assert_eq!(at_boundary.reason, Some("subscription_status"));
    }

    #[test]
    fn canceled_pauses_immediately_and_missing_grace_start_fails_closed() {
        let now = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
        assert!(subscription_pause("canceled", None, now).paused);
        assert!(subscription_pause("past_due", None, now).paused);
        assert!(!subscription_pause("active", None, now).paused);
    }
}
