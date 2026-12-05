//! Pure unsubscribe token claims and expiry checks.

use super::kind::EmailKind;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// The identity, notification kind and expiry covered by an unsubscribe token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsubscribeClaims {
    /// Tenant that owns the preference.
    pub tenant_id: Uuid,
    /// Tenant membership whose preference the token changes.
    pub membership_id: Uuid,
    /// Notification kind the token applies to.
    pub kind: EmailKind,
    /// Instant after which the token is no longer valid.
    pub expires_at: DateTime<Utc>,
}

impl UnsubscribeClaims {
    /// Returns whether the token has expired at the supplied instant.
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email_channel::domain::kind::EmailKind;
    use chrono::{TimeZone, Utc};

    #[test]
    fn expiry_is_inclusive_at_the_expiration_instant() {
        let expires_at = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let claims = UnsubscribeClaims {
            tenant_id: Uuid::nil(),
            membership_id: Uuid::from_u128(1),
            kind: EmailKind::EscalationNew,
            expires_at,
        };
        assert!(!claims.is_expired(expires_at - chrono::Duration::seconds(1)));
        assert!(claims.is_expired(expires_at));
        assert!(claims.is_expired(expires_at + chrono::Duration::seconds(1)));
    }
}
