use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub const ACTIVATION_DELAY: Duration = Duration::hours(24);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    ConversationsMessages,
    Attachments,
    AiLogs,
    InactiveCustomers,
}

impl Category {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ConversationsMessages => "conversations_messages",
            Self::Attachments => "attachments",
            Self::AiLogs => "ai_logs",
            Self::InactiveCustomers => "inactive_customers",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "conversations_messages" => Some(Self::ConversationsMessages),
            "attachments" => Some(Self::Attachments),
            "ai_logs" => Some(Self::AiLogs),
            "inactive_customers" => Some(Self::InactiveCustomers),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Policy {
    pub enabled: bool,
    pub period_days: Option<i32>,
}

impl Policy {
    pub const OFF: Self = Self {
        enabled: false,
        period_days: None,
    };

    pub fn validate(self) -> Result<Self, PolicyError> {
        if self.enabled
            && !self
                .period_days
                .is_some_and(|days| (30..=3650).contains(&days))
        {
            return Err(PolicyError::InvalidPeriod);
        }
        if !self.enabled && self.period_days.is_some() {
            return Err(PolicyError::InvalidPeriod);
        }
        Ok(self)
    }

    pub const fn tightens(self, next: Self) -> bool {
        next.enabled
            && (!self.enabled
                || match (self.period_days, next.period_days) {
                    (Some(current), Some(proposed)) => proposed < current,
                    _ => false,
                })
    }
}

#[derive(Clone, Debug)]
pub struct PolicyChange {
    pub id: Uuid,
    pub requested: Policy,
    pub effective_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicyError {
    InvalidPeriod,
}

pub const fn classify_change(current: Policy, next: Policy) -> ChangeClass {
    if current.tightens(next) {
        ChangeClass::Delayed
    } else {
        ChangeClass::Immediate
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeClass {
    Immediate,
    Delayed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_enabled_periods_in_range_and_off_without_period() {
        assert!(Policy::OFF.validate().is_ok());
        assert!(Policy {
            enabled: true,
            period_days: Some(30)
        }
        .validate()
        .is_ok());
        assert!(Policy {
            enabled: true,
            period_days: Some(3650)
        }
        .validate()
        .is_ok());
        assert!(Policy {
            enabled: true,
            period_days: Some(29)
        }
        .validate()
        .is_err());
        assert!(Policy {
            enabled: true,
            period_days: Some(3651)
        }
        .validate()
        .is_err());
        assert!(Policy {
            enabled: false,
            period_days: Some(30)
        }
        .validate()
        .is_err());
    }

    #[test]
    fn only_enable_and_shorten_are_delayed() {
        let off = Policy::OFF;
        let long = Policy {
            enabled: true,
            period_days: Some(90),
        };
        assert_eq!(classify_change(off, long), ChangeClass::Delayed);
        assert_eq!(
            classify_change(
                long,
                Policy {
                    enabled: true,
                    period_days: Some(30)
                }
            ),
            ChangeClass::Delayed
        );
        assert_eq!(
            classify_change(
                long,
                Policy {
                    enabled: true,
                    period_days: Some(365)
                }
            ),
            ChangeClass::Immediate
        );
        assert_eq!(classify_change(long, off), ChangeClass::Immediate);
    }
}
