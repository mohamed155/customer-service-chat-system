//! Supported notification email kinds and delivery modes.

/// The notification categories that can produce an email.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmailKind {
    /// A new escalation was created.
    EscalationNew,
    /// A conversation was assigned.
    ConversationAssigned,
    /// An AI response failed.
    AiResponseFailed,
    /// A tool action requires approval.
    ToolApprovalRequired,
}

impl EmailKind {
    /// All supported kinds, in a stable order.
    pub const ALL: [Self; 4] = [
        Self::EscalationNew,
        Self::ConversationAssigned,
        Self::AiResponseFailed,
        Self::ToolApprovalRequired,
    ];

    /// Returns the persisted string for this kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EscalationNew => "escalation.new",
            Self::ConversationAssigned => "conversation.assigned",
            Self::AiResponseFailed => "ai.response_failed",
            Self::ToolApprovalRequired => "tool.approval_required",
        }
    }

    /// Parses a persisted kind string, returning `None` for unsupported values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "escalation.new" => Some(Self::EscalationNew),
            "conversation.assigned" => Some(Self::ConversationAssigned),
            "ai.response_failed" => Some(Self::AiResponseFailed),
            "tool.approval_required" => Some(Self::ToolApprovalRequired),
            _ => None,
        }
    }
}

/// The delivery timing selected for a notification email.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Deliver as soon as possible, subject to the hourly cap.
    Immediate,
    /// Fold the notification into a daily digest.
    Digest,
}

impl Mode {
    /// Returns the persisted string for this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Digest => "digest",
        }
    }

    /// Parses a persisted mode string, returning `None` for unsupported values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "immediate" => Some(Self::Immediate),
            "digest" => Some(Self::Digest),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_kinds_round_trip_exact_database_values() {
        let expected = [
            (EmailKind::EscalationNew, "escalation.new"),
            (EmailKind::ConversationAssigned, "conversation.assigned"),
            (EmailKind::AiResponseFailed, "ai.response_failed"),
            (EmailKind::ToolApprovalRequired, "tool.approval_required"),
        ];
        assert_eq!(EmailKind::ALL, expected.map(|(kind, _)| kind));
        for (kind, value) in expected {
            assert_eq!(kind.as_str(), value);
            assert_eq!(EmailKind::parse(value), Some(kind));
        }
        assert_eq!(EmailKind::parse("unknown"), None);
        assert_eq!(EmailKind::parse("Escalation.new"), None);
    }

    #[test]
    fn modes_round_trip_exact_database_values() {
        for (mode, value) in [(Mode::Immediate, "immediate"), (Mode::Digest, "digest")] {
            assert_eq!(mode.as_str(), value);
            assert_eq!(Mode::parse(value), Some(mode));
        }
        assert_eq!(Mode::parse("weekly"), None);
        assert_eq!(Mode::parse("Digest"), None);
    }
}
