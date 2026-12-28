use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::guard::OutputMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum AbuseAction {
    #[default]
    Off,
    SafeReply,
    Escalate,
}

impl AbuseAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::SafeReply => "safe_reply",
            Self::Escalate => "escalate",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "safe_reply" => Some(Self::SafeReply),
            "escalate" => Some(Self::Escalate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingMode {
    Off,
    Redact,
    Block,
}

impl SettingMode {
    pub fn output_mode(&self) -> OutputMode {
        match self {
            Self::Off => OutputMode::Off,
            Self::Redact => OutputMode::Redact,
            Self::Block => OutputMode::Block,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Redact => "redact",
            Self::Block => "block",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuardrailSettings {
    pub output_personal_data: SettingMode,
    pub output_links: SettingMode,
    pub link_allowlist: Vec<String>,
    pub mask_provider_input: bool,
    pub abuse_action: AbuseAction,
    pub abuse_terms: Vec<String>,
    pub version: i32,
}

impl Default for GuardrailSettings {
    fn default() -> Self {
        Self {
            output_personal_data: SettingMode::Redact,
            output_links: SettingMode::Off,
            link_allowlist: Vec::new(),
            mask_provider_input: false,
            abuse_action: AbuseAction::Off,
            abuse_terms: Vec::new(),
            version: 0,
        }
    }
}

impl GuardrailSettings {
    pub fn output_guard_enabled(&self) -> bool {
        self.output_personal_data != SettingMode::Off || self.output_links != SettingMode::Off
    }

    pub fn normalize_allowlist(&mut self) {
        self.link_allowlist = self
            .link_allowlist
            .iter()
            .map(|host| host.trim().trim_matches('.').to_ascii_lowercase())
            .collect();
    }

    pub fn normalize_abuse_terms(&mut self) {
        self.abuse_terms = self
            .abuse_terms
            .iter()
            // One line per term: matching ignores spacing, and the dashboard edits one per line.
            .map(|term| term.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
    }
}

pub fn validate_settings(settings: &GuardrailSettings) -> Result<(), &'static str> {
    if settings.version < 0 {
        return Err("version must be non-negative");
    }
    if settings.link_allowlist.len() > 100 {
        return Err("at most 100 link hosts are allowed");
    }
    for host in &settings.link_allowlist {
        if host.is_empty()
            || host.contains('/')
            || host.contains(':')
            || host.contains('@')
            || host.chars().any(char::is_whitespace)
            || !host.contains('.')
        {
            return Err("link allowlist entries must be host names");
        }
    }
    if settings.abuse_terms.len() > 100 {
        return Err("at most 100 abuse terms are allowed");
    }
    for term in &settings.abuse_terms {
        let length = term.chars().count();
        if !(2..=60).contains(&length) || !term.chars().any(char::is_alphanumeric) {
            return Err("abuse terms must be 2 to 60 characters and contain a letter or digit");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_personal_data_redaction_and_disable_link_filtering() {
        let defaults = GuardrailSettings::default();
        assert_eq!(defaults.output_personal_data, SettingMode::Redact);
        assert_eq!(defaults.output_links, SettingMode::Off);
        assert!(!defaults.mask_provider_input);
        assert_eq!(defaults.abuse_action, AbuseAction::Off);
        assert!(defaults.abuse_terms.is_empty());
        assert!(defaults.output_guard_enabled());
    }

    #[test]
    fn allowlist_rejects_url_paths_and_accepts_hosts() {
        let settings = GuardrailSettings {
            link_allowlist: vec!["docs.example.invalid".into()],
            ..GuardrailSettings::default()
        };
        assert!(validate_settings(&settings).is_ok());
        let invalid = GuardrailSettings {
            link_allowlist: vec!["https://docs.example.invalid/path".into()],
            ..GuardrailSettings::default()
        };
        assert!(validate_settings(&invalid).is_err());
    }

    #[test]
    fn allowlist_normalization_trims_folds_case_and_dots() {
        let mut settings = GuardrailSettings {
            link_allowlist: vec![" Docs.Example.invalid. ".into()],
            ..GuardrailSettings::default()
        };
        settings.normalize_allowlist();
        assert_eq!(settings.link_allowlist, ["docs.example.invalid"]);
        assert!(validate_settings(&settings).is_ok());
    }

    #[test]
    fn abuse_terms_are_trimmed_and_validated() {
        let mut settings = GuardrailSettings {
            abuse_terms: vec!["  bad \n\t phrase  ".into()],
            ..GuardrailSettings::default()
        };
        settings.normalize_abuse_terms();
        assert_eq!(settings.abuse_terms, ["bad phrase"]);
        assert!(validate_settings(&settings).is_ok());
        for term in ["x", " ", "!@"] {
            let invalid = GuardrailSettings {
                abuse_terms: vec![term.to_string()],
                ..GuardrailSettings::default()
            };
            assert!(validate_settings(&invalid).is_err(), "accepted {term:?}");
        }
        let too_long = GuardrailSettings {
            abuse_terms: vec!["a".repeat(61)],
            ..GuardrailSettings::default()
        };
        assert!(validate_settings(&too_long).is_err());
        let too_many = GuardrailSettings {
            abuse_terms: vec!["term".into(); 101],
            ..GuardrailSettings::default()
        };
        assert!(validate_settings(&too_many).is_err());
    }
}
