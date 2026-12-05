//! Deterministic email delivery and recipient-address decisions.

use super::{kind::Mode, preference::Choice};

/// Why an email intent was skipped rather than sent or digested.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkipReason {
    /// The member is no longer active in the tenant.
    MemberInactive,
    /// The recipient address did not pass validation.
    AddressInvalid,
    /// The recipient address is suppressed after a permanent rejection.
    AddressSuppressed,
    /// The notification's underlying item has already been resolved.
    ItemResolved,
    /// The member or tenant preference disables this kind.
    PreferenceOff,
}

impl SkipReason {
    /// Returns the persisted string for this reason.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreferenceOff => "preference_off",
            Self::MemberInactive => "member_inactive",
            Self::AddressInvalid => "address_invalid",
            Self::AddressSuppressed => "address_suppressed",
            Self::ItemResolved => "item_resolved",
        }
    }
}

/// Inputs used to choose whether a notification email is sent, digested or skipped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecisionInput {
    /// Whether the recipient's membership is active.
    pub member_active: bool,
    /// Whether the recipient address is syntactically valid.
    pub address_valid: bool,
    /// Whether this address is currently suppressed.
    pub address_suppressed: bool,
    /// Whether the notification item was resolved before delivery.
    pub item_resolved: bool,
    /// The effective preference choice.
    pub choice: Choice,
    /// Number of immediate emails already sent in the current hour.
    pub sent_in_last_hour: u32,
    /// Maximum immediate emails allowed per hour.
    pub hourly_cap: u32,
}

/// The delivery outcome for one email intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Skip delivery and persist the given reason.
    Skip(SkipReason),
    /// Fold the intent into a daily digest.
    Digest,
    /// Send the email immediately.
    SendNow,
}

/// Chooses the first applicable skip or delivery outcome in policy order.
pub fn decide(input: &DecisionInput) -> Decision {
    if !input.member_active {
        Decision::Skip(SkipReason::MemberInactive)
    } else if !input.address_valid {
        Decision::Skip(SkipReason::AddressInvalid)
    } else if input.address_suppressed {
        Decision::Skip(SkipReason::AddressSuppressed)
    } else if input.item_resolved {
        Decision::Skip(SkipReason::ItemResolved)
    } else if !input.choice.enabled {
        Decision::Skip(SkipReason::PreferenceOff)
    } else if input.choice.mode == Mode::Digest || input.sent_in_last_hour >= input.hourly_cap {
        Decision::Digest
    } else {
        Decision::SendNow
    }
}

/// Checks the deliberately narrow address syntax accepted by the email worker.
pub fn address_is_valid(address: &str) -> bool {
    let length = address.chars().count();
    if length == 0 || length > 254 {
        return false;
    }

    if address.chars().any(|character| {
        character.is_whitespace()
            || character.is_control()
            || matches!(character, '<' | '>' | ',' | ';' | '"')
    }) {
        return false;
    }

    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.chars().count() > 64 || domain.is_empty() || domain.contains('@') {
        return false;
    }

    domain.contains('.') && domain.split('.').all(|label| !label.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email_channel::domain::{kind::Mode, preference::Choice};

    fn input() -> DecisionInput {
        DecisionInput {
            member_active: true,
            address_valid: true,
            address_suppressed: false,
            item_resolved: false,
            choice: Choice {
                enabled: true,
                mode: Mode::Immediate,
            },
            sent_in_last_hour: 0,
            hourly_cap: 20,
        }
    }

    #[test]
    fn decide_returns_each_skip_and_delivery_branch() {
        let mut value = input();
        assert_eq!(decide(&value), Decision::SendNow);

        value.member_active = false;
        assert_eq!(decide(&value), Decision::Skip(SkipReason::MemberInactive));
        value = input();
        value.address_valid = false;
        assert_eq!(decide(&value), Decision::Skip(SkipReason::AddressInvalid));
        value = input();
        value.address_suppressed = true;
        assert_eq!(
            decide(&value),
            Decision::Skip(SkipReason::AddressSuppressed)
        );
        value = input();
        value.item_resolved = true;
        assert_eq!(decide(&value), Decision::Skip(SkipReason::ItemResolved));
        value = input();
        value.choice.enabled = false;
        assert_eq!(decide(&value), Decision::Skip(SkipReason::PreferenceOff));
        value = input();
        value.choice.mode = Mode::Digest;
        assert_eq!(decide(&value), Decision::Digest);
        value = input();
        value.sent_in_last_hour = value.hourly_cap;
        assert_eq!(decide(&value), Decision::Digest);
    }

    #[test]
    fn decide_checks_failures_in_the_specified_order() {
        let mut value = input();
        value.member_active = false;
        value.address_valid = false;
        value.address_suppressed = true;
        value.item_resolved = true;
        value.choice.enabled = false;
        assert_eq!(decide(&value), Decision::Skip(SkipReason::MemberInactive));

        value = input();
        value.address_suppressed = true;
        value.item_resolved = true;
        assert_eq!(
            decide(&value),
            Decision::Skip(SkipReason::AddressSuppressed)
        );

        value = input();
        value.item_resolved = true;
        value.choice.enabled = false;
        assert_eq!(decide(&value), Decision::Skip(SkipReason::ItemResolved));
    }

    #[test]
    fn skip_reasons_use_the_persisted_values() {
        for (reason, value) in [
            (SkipReason::PreferenceOff, "preference_off"),
            (SkipReason::MemberInactive, "member_inactive"),
            (SkipReason::AddressInvalid, "address_invalid"),
            (SkipReason::AddressSuppressed, "address_suppressed"),
            (SkipReason::ItemResolved, "item_resolved"),
        ] {
            assert_eq!(reason.as_str(), value);
        }
    }

    #[test]
    fn immediate_decision_obeys_every_cap_and_never_sends_a_burst_over_cap() {
        for sent in 0..=30 {
            for hourly_cap in 1..=30 {
                let mut value = input();
                value.sent_in_last_hour = sent;
                value.hourly_cap = hourly_cap;
                let expected = if sent < hourly_cap {
                    Decision::SendNow
                } else {
                    Decision::Digest
                };
                assert_eq!(decide(&value), expected, "sent={sent}, cap={hourly_cap}");
            }
        }

        for hourly_cap in 1..=30 {
            let mut sent = 0;
            for _ in 0..(5 * hourly_cap) {
                let mut value = input();
                value.sent_in_last_hour = sent;
                value.hourly_cap = hourly_cap;
                if decide(&value) == Decision::SendNow {
                    sent += 1;
                }
            }
            assert_eq!(sent, hourly_cap);
            assert!(sent <= hourly_cap);
        }
    }

    #[test]
    fn address_validation_accepts_plain_and_plus_tag_addresses() {
        assert!(address_is_valid("agent@example.com"));
        assert!(address_is_valid("agent+alerts@example.co.uk"));
    }

    #[test]
    fn address_validation_rejects_malformed_and_header_injection_inputs() {
        for address in [
            "",
            "agent.example.com",
            "a@@example.com",
            "a gent@example.com",
            "a\n@example.com",
            "a@example",
            "a@b..c",
            "a@b.com\r\nBcc: x@y.com",
            "<a@b.com>",
        ] {
            assert!(!address_is_valid(address), "{address:?}");
        }
        assert!(!address_is_valid(&format!(
            "{}@{}.com",
            "a".repeat(64),
            "b".repeat(187)
        )));
    }
}
