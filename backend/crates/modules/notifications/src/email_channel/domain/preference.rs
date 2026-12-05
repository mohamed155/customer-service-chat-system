//! Email preference types and fallback resolution.

use super::kind::{EmailKind, Mode};

/// A member or tenant's email choice for one notification kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Choice {
    /// Whether this kind is enabled for email.
    pub enabled: bool,
    /// Whether enabled email is immediate or digest-based.
    pub mode: Mode,
}

/// The level at which a resolved email choice was configured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// The member's explicit preference.
    Member,
    /// The tenant-wide default.
    Tenant,
    /// The platform default for the kind.
    Platform,
}

/// Returns the platform fallback for a notification kind.
pub fn platform_default(kind: EmailKind) -> Choice {
    Choice {
        enabled: !matches!(kind, EmailKind::AiResponseFailed),
        mode: Mode::Immediate,
    }
}

/// Resolves a member preference, then tenant default, then the platform fallback.
pub fn resolve(
    kind: EmailKind,
    member: Option<Choice>,
    tenant: Option<Choice>,
) -> (Choice, Source) {
    if let Some(choice) = member {
        (choice, Source::Member)
    } else if let Some(choice) = tenant {
        (choice, Source::Tenant)
    } else {
        (platform_default(kind), Source::Platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_tenant_and_platform_resolution_obeys_precedence_for_each_kind() {
        let member_choice = Choice {
            enabled: false,
            mode: Mode::Digest,
        };
        let tenant_choice = Choice {
            enabled: true,
            mode: Mode::Immediate,
        };
        for kind in [EmailKind::EscalationNew, EmailKind::AiResponseFailed] {
            for member_present in [false, true] {
                for tenant_present in [false, true] {
                    let (choice, source) = resolve(
                        kind,
                        member_present.then_some(member_choice),
                        tenant_present.then_some(tenant_choice),
                    );
                    match (member_present, tenant_present) {
                        (true, _) => {
                            assert_eq!((choice, source), (member_choice, Source::Member));
                        }
                        (false, true) => {
                            assert_eq!((choice, source), (tenant_choice, Source::Tenant));
                        }
                        (false, false) => {
                            assert_eq!(
                                (choice, source),
                                (platform_default(kind), Source::Platform)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn platform_defaults_match_adr_024() {
        for kind in [
            EmailKind::EscalationNew,
            EmailKind::ConversationAssigned,
            EmailKind::ToolApprovalRequired,
        ] {
            assert_eq!(
                platform_default(kind),
                Choice {
                    enabled: true,
                    mode: Mode::Immediate,
                }
            );
        }
        assert_eq!(
            platform_default(EmailKind::AiResponseFailed),
            Choice {
                enabled: false,
                mode: Mode::Immediate,
            }
        );
    }
}
