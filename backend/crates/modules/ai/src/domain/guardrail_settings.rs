use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::guard::OutputMode;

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
    pub version: i32,
}

impl Default for GuardrailSettings {
    fn default() -> Self {
        Self {
            output_personal_data: SettingMode::Redact,
            output_links: SettingMode::Off,
            link_allowlist: Vec::new(),
            version: 0,
        }
    }
}

impl GuardrailSettings {
    pub fn output_guard_enabled(&self) -> bool {
        self.output_personal_data != SettingMode::Off || self.output_links != SettingMode::Off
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
        let host = host.trim().trim_start_matches('.');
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
}
