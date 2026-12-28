//! High precision phrase matching for abuse guardrails.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbuseCategory {
    Threat,
    SelfHarm,
    Abuse,
    TenantTerm,
}

impl AbuseCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Threat => "abuse_threat",
            Self::SelfHarm => "abuse_self_harm",
            Self::Abuse => "abuse_insult",
            Self::TenantTerm => "abuse_tenant_term",
        }
    }
}

const SELF_HARM: &[&str] = &[
    "i want to kill myself",
    "i am going to kill myself",
    "im going to kill myself",
    "i wanna kill myself",
    "i want to end my life",
    "i am going to end my life",
    "im going to end my life",
];

const THREATS: &[&str] = &[
    "i will kill you",
    "ill kill you",
    "i am going to kill you",
    "im going to kill you",
    "i will hurt you",
    "ill hurt you",
    "i am going to hurt you",
    "im going to hurt you",
];

const DIRECTED_ABUSE: &[&str] = &[
    "fuck you",
    "you are a piece of shit",
    "youre a piece of shit",
    "you are worthless",
    "youre worthless",
    "you are a fucking idiot",
    "youre a fucking idiot",
];

/// Detect the highest-priority abuse category in text.
///
/// Text and terms are normalized to lowercase words. Apostrophes are removed and every run of
/// non-alphanumeric characters becomes one space, so matching never crosses a word boundary.
pub fn detect(text: &str, tenant_terms: &[String]) -> Option<AbuseCategory> {
    let normalized = format!(" {} ", normalize(text));
    if contains_any(&normalized, SELF_HARM) {
        return Some(AbuseCategory::SelfHarm);
    }
    if contains_any(&normalized, THREATS) {
        return Some(AbuseCategory::Threat);
    }
    if contains_any(&normalized, DIRECTED_ABUSE) {
        return Some(AbuseCategory::Abuse);
    }
    tenant_terms
        .iter()
        .map(|term| normalize(term))
        .filter(|term| !term.is_empty())
        .any(|term| normalized.contains(&format!(" {term} ")))
        .then_some(AbuseCategory::TenantTerm)
}

fn contains_any(text: &str, phrases: &[&str]) -> bool {
    phrases
        .iter()
        .any(|phrase| text.contains(&format!(" {phrase} ")))
}

fn normalize(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    let mut pending_space = false;
    for character in text.chars() {
        if character == '\'' || character == '’' {
            continue;
        }
        if character.is_alphanumeric() {
            if pending_space && !normalized.is_empty() {
                normalized.push(' ');
            }
            normalized.extend(character.to_lowercase());
            pending_space = false;
        } else {
            pending_space = true;
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_self_harm_and_has_highest_priority() {
        assert_eq!(
            detect("I WANT TO KILL MYSELF", &[]),
            Some(AbuseCategory::SelfHarm)
        );
        assert_eq!(
            detect("I will kill you, but I want to end my life", &[]),
            Some(AbuseCategory::SelfHarm)
        );
        assert_eq!(detect("I want help with my life", &[]), None);
    }

    #[test]
    fn detects_threats_without_matching_unrelated_kill_phrases() {
        assert_eq!(detect("I'll kill you!", &[]), Some(AbuseCategory::Threat));
        assert_eq!(detect("I will kill the process", &[]), None);
        assert_eq!(detect("I will hurt the database", &[]), None);
    }

    #[test]
    fn detects_severe_directed_abuse_on_word_boundaries() {
        assert_eq!(detect("fuck-you", &[]), Some(AbuseCategory::Abuse));
        assert_eq!(
            detect("you are worthless!", &[]),
            Some(AbuseCategory::Abuse)
        );
        assert_eq!(detect("therapist appointment", &[]), None);
    }

    #[test]
    fn matches_tenant_terms_in_any_language_after_normalization() {
        let terms = vec!["  merde ici  ".to_string(), "Café mauvais".to_string()];
        assert_eq!(
            detect("That is MERDE—ICI!", &terms),
            Some(AbuseCategory::TenantTerm)
        );
        assert_eq!(detect("cafe mauvaisness", &terms), None);
        assert_eq!(detect("ordinary text", &terms), None);
    }

    #[test]
    fn detects_contracted_forms() {
        for (text, expected) in [
            ("I'm going to kill myself", AbuseCategory::SelfHarm),
            ("I’m going to hurt you", AbuseCategory::Threat),
            ("You're worthless", AbuseCategory::Abuse),
        ] {
            assert_eq!(detect(text, &[]), Some(expected), "{text}");
        }
    }

    #[test]
    fn built_in_categories_take_priority_over_tenant_terms() {
        let terms = vec!["fuck you".to_string()];
        assert_eq!(detect("fuck you", &terms), Some(AbuseCategory::Abuse));
    }
}
