//! Preference use cases expressed against a storage port.

use async_trait::async_trait;

use crate::email_channel::domain::{
    kind::{EmailKind, Mode},
    preference::{self, Choice, Source},
};

/// One preference change received from the API boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreferenceChange {
    /// The persisted notification kind string.
    pub kind: String,
    /// Whether email is enabled for the kind.
    pub enabled: bool,
    /// The persisted delivery mode string.
    pub mode: String,
}

/// A persistence failure without exposing database details to the use case.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoreError;

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("preference storage failed")
    }
}

impl std::error::Error for StoreError {}

/// Reads and writes tenant-scoped preference data needed by these use cases.
#[async_trait]
pub trait PreferenceStore: Send {
    /// Reads all explicit choices for one member in one tenant.
    async fn member_choices(
        &mut self,
        tenant_id: uuid::Uuid,
        membership_id: uuid::Uuid,
    ) -> Result<Vec<(EmailKind, Choice)>, StoreError>;

    /// Upserts only the supplied kinds for one member in one tenant.
    async fn upsert_member_choices(
        &mut self,
        tenant_id: uuid::Uuid,
        membership_id: uuid::Uuid,
        choices: &[(EmailKind, Choice)],
    ) -> Result<(), StoreError>;

    /// Reads all explicit defaults for one tenant.
    async fn tenant_choices(
        &mut self,
        tenant_id: uuid::Uuid,
    ) -> Result<Vec<(EmailKind, Choice)>, StoreError>;

    /// Upserts only the supplied tenant defaults and returns kinds whose value changed.
    async fn upsert_tenant_choices(
        &mut self,
        tenant_id: uuid::Uuid,
        updated_by_membership_id: uuid::Uuid,
        choices: &[(EmailKind, Choice)],
    ) -> Result<Vec<EmailKind>, StoreError>;

    /// Checks whether the member's current account address has an open suppression.
    async fn current_address_is_suppressed(
        &mut self,
        tenant_id: uuid::Uuid,
        membership_id: uuid::Uuid,
        user_id: uuid::Uuid,
    ) -> Result<bool, StoreError>;
}

/// A resolved member choice and its configuration source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectiveChoice {
    /// The notification kind.
    pub kind: EmailKind,
    /// The resolved enabled and mode values.
    pub choice: Choice,
    /// The level which supplied the resolved choice.
    pub source: Source,
}

/// Effective email preferences and current-address suppression for the caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberPreferences {
    /// One resolved entry for every supported email kind.
    pub preferences: Vec<EffectiveChoice>,
    /// Whether the caller's current address is actively suppressed.
    pub suppressed: bool,
}

/// Effective tenant defaults, including platform fallback values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenantDefaults {
    /// One resolved entry for every supported email kind.
    pub defaults: Vec<EffectiveChoice>,
}

/// A validation or persistence failure from a preference use case.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreferenceError {
    /// A submitted notification kind is unsupported.
    InvalidKind(String),
    /// A submitted delivery mode is unsupported.
    InvalidMode(String),
    /// A kind was included more than once in one update.
    DuplicateKind(String),
    /// More than four choices were submitted.
    TooManyChoices,
    /// The storage port failed.
    Store(StoreError),
}

impl std::fmt::Display for PreferenceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidKind(value) => write!(formatter, "unknown notification kind: {value}"),
            Self::InvalidMode(value) => write!(formatter, "unknown notification mode: {value}"),
            Self::DuplicateKind(value) => write!(formatter, "duplicate notification kind: {value}"),
            Self::TooManyChoices => {
                formatter.write_str("at most four preferences may be submitted")
            }
            Self::Store(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for PreferenceError {}

fn parse_changes(
    changes: &[PreferenceChange],
) -> Result<Vec<(EmailKind, Choice)>, PreferenceError> {
    if changes.len() > EmailKind::ALL.len() {
        return Err(PreferenceError::TooManyChoices);
    }
    let mut parsed = Vec::with_capacity(changes.len());
    for change in changes {
        let kind = EmailKind::parse(&change.kind)
            .ok_or_else(|| PreferenceError::InvalidKind(change.kind.clone()))?;
        let mode = Mode::parse(&change.mode)
            .ok_or_else(|| PreferenceError::InvalidMode(change.mode.clone()))?;
        if parsed.iter().any(|(seen, _)| *seen == kind) {
            return Err(PreferenceError::DuplicateKind(change.kind.clone()));
        }
        parsed.push((
            kind,
            Choice {
                enabled: change.enabled,
                mode,
            },
        ));
    }
    Ok(parsed)
}

/// Validates a request update before any database access or mutation.
pub fn validate_changes(changes: &[PreferenceChange]) -> Result<(), PreferenceError> {
    parse_changes(changes).map(|_| ())
}

/// Resolves all supported kinds for a member using member, tenant, then platform precedence.
pub async fn effective_preferences<S: PreferenceStore>(
    store: &mut S,
    tenant_id: uuid::Uuid,
    membership_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> Result<MemberPreferences, PreferenceError> {
    let member = store
        .member_choices(tenant_id, membership_id)
        .await
        .map_err(PreferenceError::Store)?;
    let tenant = store
        .tenant_choices(tenant_id)
        .await
        .map_err(PreferenceError::Store)?;
    let mut preferences = Vec::with_capacity(EmailKind::ALL.len());
    for kind in EmailKind::ALL {
        let (choice, source) = preference::resolve(
            kind,
            member
                .iter()
                .find(|(candidate, _)| *candidate == kind)
                .map(|(_, choice)| *choice),
            tenant
                .iter()
                .find(|(candidate, _)| *candidate == kind)
                .map(|(_, choice)| *choice),
        );
        preferences.push(EffectiveChoice {
            kind,
            choice,
            source,
        });
    }
    let suppressed = store
        .current_address_is_suppressed(tenant_id, membership_id, user_id)
        .await
        .map_err(PreferenceError::Store)?;
    Ok(MemberPreferences {
        preferences,
        suppressed,
    })
}

/// Updates only the listed member kinds and returns the resulting effective preferences.
pub async fn update_member_preferences<S: PreferenceStore>(
    store: &mut S,
    tenant_id: uuid::Uuid,
    membership_id: uuid::Uuid,
    user_id: uuid::Uuid,
    changes: &[PreferenceChange],
) -> Result<MemberPreferences, PreferenceError> {
    let choices = parse_changes(changes)?;
    store
        .upsert_member_choices(tenant_id, membership_id, &choices)
        .await
        .map_err(PreferenceError::Store)?;
    effective_preferences(store, tenant_id, membership_id, user_id).await
}

/// Resolves tenant defaults and platform fallback values for all supported kinds.
pub async fn effective_tenant_defaults<S: PreferenceStore>(
    store: &mut S,
    tenant_id: uuid::Uuid,
) -> Result<TenantDefaults, PreferenceError> {
    let tenant = store
        .tenant_choices(tenant_id)
        .await
        .map_err(PreferenceError::Store)?;
    let defaults = EmailKind::ALL
        .into_iter()
        .map(|kind| {
            let (choice, source) = preference::resolve(
                kind,
                None,
                tenant
                    .iter()
                    .find(|(candidate, _)| *candidate == kind)
                    .map(|(_, choice)| *choice),
            );
            EffectiveChoice {
                kind,
                choice,
                source,
            }
        })
        .collect();
    Ok(TenantDefaults { defaults })
}

/// Updates only the listed tenant defaults, returning the new values and changed kinds.
pub async fn update_tenant_defaults<S: PreferenceStore>(
    store: &mut S,
    tenant_id: uuid::Uuid,
    updated_by_membership_id: uuid::Uuid,
    changes: &[PreferenceChange],
) -> Result<(TenantDefaults, Vec<EmailKind>), PreferenceError> {
    let choices = parse_changes(changes)?;
    let changed = store
        .upsert_tenant_choices(tenant_id, updated_by_membership_id, &choices)
        .await
        .map_err(PreferenceError::Store)?;
    let defaults = effective_tenant_defaults(store, tenant_id).await?;
    Ok((defaults, changed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemoryStore {
        members: HashMap<(uuid::Uuid, uuid::Uuid, String), Choice>,
        tenants: HashMap<(uuid::Uuid, String), Choice>,
        suppressed: bool,
    }

    #[async_trait]
    impl PreferenceStore for MemoryStore {
        async fn member_choices(
            &mut self,
            tenant_id: uuid::Uuid,
            membership_id: uuid::Uuid,
        ) -> Result<Vec<(EmailKind, Choice)>, StoreError> {
            Ok(self
                .members
                .iter()
                .filter_map(|((tenant, member, kind), choice)| {
                    (*tenant == tenant_id && *member == membership_id)
                        .then(|| (EmailKind::parse(kind).expect("test kind is valid"), *choice))
                })
                .collect())
        }

        async fn upsert_member_choices(
            &mut self,
            tenant_id: uuid::Uuid,
            membership_id: uuid::Uuid,
            choices: &[(EmailKind, Choice)],
        ) -> Result<(), StoreError> {
            for (kind, choice) in choices {
                self.members.insert(
                    (tenant_id, membership_id, kind.as_str().to_owned()),
                    *choice,
                );
            }
            Ok(())
        }

        async fn tenant_choices(
            &mut self,
            tenant_id: uuid::Uuid,
        ) -> Result<Vec<(EmailKind, Choice)>, StoreError> {
            Ok(self
                .tenants
                .iter()
                .filter_map(|((tenant, kind), choice)| {
                    (*tenant == tenant_id)
                        .then(|| (EmailKind::parse(kind).expect("test kind is valid"), *choice))
                })
                .collect())
        }

        async fn upsert_tenant_choices(
            &mut self,
            tenant_id: uuid::Uuid,
            _updated_by_membership_id: uuid::Uuid,
            choices: &[(EmailKind, Choice)],
        ) -> Result<Vec<EmailKind>, StoreError> {
            let mut changed = Vec::new();
            for (kind, choice) in choices {
                if self
                    .tenants
                    .insert((tenant_id, kind.as_str().to_owned()), *choice)
                    != Some(*choice)
                {
                    changed.push(*kind);
                }
            }
            Ok(changed)
        }

        async fn current_address_is_suppressed(
            &mut self,
            _tenant_id: uuid::Uuid,
            _membership_id: uuid::Uuid,
            _user_id: uuid::Uuid,
        ) -> Result<bool, StoreError> {
            Ok(self.suppressed)
        }
    }

    fn change(kind: &str, enabled: bool, mode: &str) -> PreferenceChange {
        PreferenceChange {
            kind: kind.into(),
            enabled,
            mode: mode.into(),
        }
    }

    #[tokio::test]
    async fn resolves_platform_then_tenant_then_member_sources() {
        let tenant_id = uuid::Uuid::new_v4();
        let member_id = uuid::Uuid::new_v4();
        let user_id = uuid::Uuid::new_v4();
        let mut store = MemoryStore::default();
        store.tenants.insert(
            (tenant_id, "escalation.new".to_owned()),
            Choice {
                enabled: false,
                mode: Mode::Digest,
            },
        );
        store.members.insert(
            (tenant_id, member_id, "escalation.new".to_owned()),
            Choice {
                enabled: true,
                mode: Mode::Immediate,
            },
        );
        let result = effective_preferences(&mut store, tenant_id, member_id, user_id)
            .await
            .unwrap();
        assert_eq!(result.preferences.len(), 4);
        assert_eq!(result.preferences[0].source, Source::Member);
        assert_eq!(result.preferences[1].source, Source::Platform);
        store
            .members
            .remove(&(tenant_id, member_id, "escalation.new".to_owned()));
        let result = effective_preferences(&mut store, tenant_id, member_id, user_id)
            .await
            .unwrap();
        assert_eq!(result.preferences[0].source, Source::Tenant);
    }

    #[tokio::test]
    async fn updates_only_listed_kinds_and_tenant_defaults_do_not_change_members() {
        let tenant_id = uuid::Uuid::new_v4();
        let member_id = uuid::Uuid::new_v4();
        let user_id = uuid::Uuid::new_v4();
        let mut store = MemoryStore::default();
        let original = Choice {
            enabled: false,
            mode: Mode::Digest,
        };
        store.members.insert(
            (tenant_id, member_id, "ai.response_failed".to_owned()),
            original,
        );
        update_tenant_defaults(
            &mut store,
            tenant_id,
            member_id,
            &[change("escalation.new", false, "digest")],
        )
        .await
        .unwrap();
        assert_eq!(
            store
                .members
                .get(&(tenant_id, member_id, "ai.response_failed".to_owned())),
            Some(&original)
        );
        let updated = update_member_preferences(
            &mut store,
            tenant_id,
            member_id,
            user_id,
            &[change("conversation.assigned", false, "digest")],
        )
        .await
        .unwrap();
        assert_eq!(updated.preferences[1].source, Source::Member);
        assert_eq!(updated.preferences[2].source, Source::Member);
        assert_eq!(updated.preferences[0].source, Source::Tenant);
    }

    #[tokio::test]
    async fn rejects_invalid_or_duplicate_changes_and_allows_empty_changes() {
        let mut store = MemoryStore::default();
        let tenant_id = uuid::Uuid::new_v4();
        let member_id = uuid::Uuid::new_v4();
        let user_id = uuid::Uuid::new_v4();
        assert!(matches!(
            update_member_preferences(
                &mut store,
                tenant_id,
                member_id,
                user_id,
                &[change("bad", true, "immediate")]
            )
            .await,
            Err(PreferenceError::InvalidKind(_))
        ));
        assert!(matches!(
            update_member_preferences(
                &mut store,
                tenant_id,
                member_id,
                user_id,
                &[change("escalation.new", true, "weekly")]
            )
            .await,
            Err(PreferenceError::InvalidMode(_))
        ));
        assert!(matches!(
            update_tenant_defaults(
                &mut store,
                tenant_id,
                member_id,
                &[
                    change("escalation.new", true, "immediate"),
                    change("escalation.new", false, "digest")
                ]
            )
            .await,
            Err(PreferenceError::DuplicateKind(_))
        ));
        assert!(matches!(
            update_tenant_defaults(
                &mut store,
                tenant_id,
                member_id,
                &[
                    change("escalation.new", true, "immediate"),
                    change("conversation.assigned", true, "immediate"),
                    change("ai.response_failed", false, "immediate"),
                    change("tool.approval_required", true, "immediate"),
                    change("escalation.new", false, "digest")
                ]
            )
            .await,
            Err(PreferenceError::TooManyChoices)
        ));
        let result = update_member_preferences(&mut store, tenant_id, member_id, user_id, &[])
            .await
            .unwrap();
        assert_eq!(result.preferences.len(), 4);
    }
}
