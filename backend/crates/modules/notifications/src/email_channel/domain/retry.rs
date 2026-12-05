//! Bounded retry timing for individual email deliveries.

use chrono::Duration;

/// The maximum number of delivery attempts, including the initial attempt.
pub const MAX_ATTEMPTS: u32 = 5;

/// Delay before another attempt, with bounded exponential growth and proportional jitter.
///
/// `attempts` is the number of attempts already made. Zero is treated as the first attempt.
/// `jitter` is expected in `[0, 1]`; non-finite values use the neutral midpoint.
pub fn backoff(attempts: u32, jitter: f64) -> Duration {
    let exponent = attempts.saturating_sub(1);
    let mut seconds: i64 = 30;
    for _ in 0..exponent.min(7) {
        seconds = seconds.saturating_mul(2).min(3_600);
    }
    let bounded_jitter = if jitter.is_finite() {
        jitter.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let multiplier = 0.8 + 0.4 * bounded_jitter;
    Duration::milliseconds((seconds as f64 * multiplier * 1_000.0).round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_exponentially_until_the_hour_cap() {
        assert_eq!(backoff(1, 0.5), Duration::seconds(30));
        assert_eq!(backoff(2, 0.5), Duration::seconds(60));
        assert_eq!(backoff(3, 0.5), Duration::seconds(120));
        assert_eq!(backoff(8, 0.5), Duration::seconds(3_600));
        assert_eq!(backoff(50, 0.5), Duration::seconds(3_600));
    }

    #[test]
    fn backoff_applies_clamped_jitter_bounds() {
        assert_eq!(backoff(1, 0.0), Duration::seconds(24));
        assert_eq!(backoff(1, 1.0), Duration::seconds(36));
        assert_eq!(backoff(1, -10.0), Duration::seconds(24));
        assert_eq!(backoff(1, 10.0), Duration::seconds(36));
    }

    #[test]
    fn zero_attempts_means_the_first_attempt_and_max_attempts_do_not_overflow() {
        assert_eq!(backoff(0, 0.5), backoff(1, 0.5));
        assert_eq!(backoff(u32::MAX, 0.5), Duration::seconds(3_600));
    }
}
