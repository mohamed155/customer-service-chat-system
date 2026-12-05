//! UTC scheduling rule for daily notification digests.

use chrono::{DateTime, NaiveDate, Timelike, Utc};

/// Returns today's UTC date when the configured digest hour has arrived and no digest was sent today.
pub fn digest_due(
    now: DateTime<Utc>,
    digest_hour_utc: u8,
    last_digest_day: Option<NaiveDate>,
) -> Option<NaiveDate> {
    let today = now.date_naive();
    (now.hour() >= u32::from(digest_hour_utc) && last_digest_day != Some(today)).then_some(today)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, hour, 0, 0).unwrap()
    }

    #[test]
    fn digest_is_due_only_at_or_after_configured_hour_and_once_per_day() {
        let today = at(12).date_naive();
        let yesterday = today.pred_opt().unwrap();
        assert_eq!(digest_due(at(7), 8, None), None);
        assert_eq!(digest_due(at(8), 8, None), Some(today));
        assert_eq!(digest_due(at(23), 8, None), Some(today));
        assert_eq!(digest_due(at(23), 8, Some(today)), None);
        assert_eq!(digest_due(at(8), 8, Some(yesterday)), Some(today));
    }

    #[test]
    fn digest_hour_edges_zero_and_twenty_three_are_supported() {
        let today = at(12).date_naive();
        assert_eq!(digest_due(at(0), 0, None), Some(today));
        assert_eq!(digest_due(at(22), 23, None), None);
        assert_eq!(digest_due(at(23), 23, None), Some(today));
    }
}
