//! Per-turn masking for untrusted text sent to AI providers.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::guard::{detect, Finding, SensitiveKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum PlaceholderKind {
    Card,
    NationalId,
    Email,
    Phone,
}

impl PlaceholderKind {
    fn label(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::NationalId => "national_id",
            Self::Email => "email",
            Self::Phone => "phone",
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        match label {
            "card" => Some(Self::Card),
            "national_id" => Some(Self::NationalId),
            "email" => Some(Self::Email),
            "phone" => Some(Self::Phone),
            _ => None,
        }
    }

    fn restorable(self) -> bool {
        matches!(self, Self::Email | Self::Phone)
    }
}

/// Mask values consistently for one AI turn. It does not implement `Debug` to avoid printing values.
#[derive(Default)]
pub struct Masker {
    placeholders: HashMap<(PlaceholderKind, String), String>,
    restorable: HashMap<String, String>,
    next_index: BTreeMap<PlaceholderKind, usize>,
    /// Typed text that looks like a placeholder already handed out, mapped to its stand-in.
    literals: HashMap<String, String>,
    /// Placeholder-shaped text seen in the input, which is never handed out.
    reserved: HashSet<String>,
}

impl Masker {
    /// Replace detected personal data with stable, typed placeholders.
    pub fn mask(&mut self, text: &str) -> String {
        self.reserve_placeholders(text);
        let mut findings: Vec<Finding> = detect(text)
            .into_iter()
            .filter(|finding| finding.kind != SensitiveKind::Link)
            .collect();
        findings.sort_by_key(|finding| (finding.start, finding.end));

        let mut spans: Vec<(usize, usize, Vec<Finding>)> = Vec::new();
        for finding in findings {
            match spans.last_mut() {
                Some((_, end, matches)) if finding.start < *end => {
                    *end = (*end).max(finding.end);
                    matches.push(finding);
                }
                _ => spans.push((finding.start, finding.end, vec![finding])),
            }
        }

        let mut masked = String::with_capacity(text.len());
        let mut cursor = 0;
        for (start, end, matches) in spans {
            masked.push_str(&self.replace_colliding_placeholders(&text[cursor..start]));
            let kind = matches
                .iter()
                .filter_map(|finding| kind_for(finding.kind))
                .min_by_key(|kind| match kind {
                    PlaceholderKind::Card => 0,
                    PlaceholderKind::NationalId => 1,
                    PlaceholderKind::Email => 2,
                    PlaceholderKind::Phone => 3,
                });
            if let Some(kind) = kind {
                let mut normalized: Vec<&str> = matches
                    .iter()
                    .filter(|finding| kind_for(finding.kind) == Some(kind))
                    .map(|finding| finding.normalized.as_str())
                    .collect();
                normalized.sort_unstable();
                normalized.dedup();
                // A local part can be case-sensitive to whoever receives it, so two spellings of
                // an address must each restore to themselves.
                let key = if kind == PlaceholderKind::Email {
                    text[start..end].to_string()
                } else {
                    normalized.join("\u{0}")
                };
                let placeholder = self.placeholder(kind, key, &text[start..end]);
                masked.push_str(&placeholder);
            }
            cursor = end;
        }
        masked.push_str(&self.replace_colliding_placeholders(&text[cursor..]));
        masked
    }

    /// How many distinct values were masked in this turn, grouped by data category.
    pub fn decision_counts(&self) -> Vec<(&'static str, usize)> {
        let mut counts = BTreeMap::<PlaceholderKind, usize>::new();
        for (kind, _) in self.placeholders.keys() {
            *counts.entry(*kind).or_default() += 1;
        }
        counts
            .into_iter()
            .map(|(kind, count)| (kind.label(), count))
            .collect()
    }

    /// Mask keys, string values and numeric values whose decimal text contains a finding.
    pub fn mask_json(&mut self, value: &Value) -> Value {
        self.reserve_json_placeholders(value);
        self.mask_json_reserved(value)
    }

    /// Restore original email and phone values. Cards and national IDs remain masked.
    pub fn restore(&self, text: &str) -> String {
        let mut restored = String::with_capacity(text.len());
        let mut cursor = 0;
        while let Some((start, end)) = next_token(text, cursor) {
            let token = &text[start..end];
            restored.push_str(&text[cursor..start]);
            restored.push_str(self.restorable.get(token).map_or(token, String::as_str));
            cursor = end;
        }
        restored.push_str(&text[cursor..]);
        restored
    }

    /// Restore only email and phone placeholders throughout a JSON value.
    pub fn restore_json(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.restore(text)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.restore_json(item)).collect())
            }
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, item)| (key.clone(), self.restore_json(item)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn placeholder(&mut self, kind: PlaceholderKind, normalized: String, original: &str) -> String {
        let key = (kind, normalized);
        if let Some(existing) = self.placeholders.get(&key) {
            return existing.clone();
        }

        let placeholder = self.next_placeholder(kind);
        self.placeholders.insert(key, placeholder.clone());
        if kind.restorable() {
            self.restorable
                .insert(placeholder.clone(), original.to_string());
        }
        placeholder
    }

    fn next_placeholder(&mut self, kind: PlaceholderKind) -> String {
        let next = self.next_index.entry(kind).or_default();
        loop {
            *next += 1;
            let candidate = format!("[{}_{}]", kind.label(), *next);
            if !self.reserved.contains(&candidate) {
                break candidate;
            }
        }
    }

    /// Text that was typed after its token was handed out gets a stand-in of its own, so that
    /// restoring gives back the typed text. Brackets around a real value stay untouched.
    fn replace_colliding_placeholders(&mut self, text: &str) -> String {
        let mut replaced = String::with_capacity(text.len());
        let mut cursor = 0;
        while let Some((start, end)) = next_token(text, cursor) {
            let token = &text[start..end];
            replaced.push_str(&text[cursor..start]);
            let kind = token[1..token.len() - 1]
                .rsplit_once('_')
                .and_then(|(label, _)| PlaceholderKind::from_label(label));
            match kind.filter(|_| self.restorable.contains_key(token)) {
                Some(kind) => {
                    let stand_in = match self.literals.get(token) {
                        Some(existing) => existing.clone(),
                        None => {
                            let stand_in = self.next_placeholder(kind);
                            self.literals.insert(token.to_string(), stand_in.clone());
                            self.restorable.insert(stand_in.clone(), token.to_string());
                            stand_in
                        }
                    };
                    replaced.push_str(&stand_in);
                }
                None => replaced.push_str(token),
            }
            cursor = end;
        }
        replaced.push_str(&text[cursor..]);
        replaced
    }

    fn reserve_placeholders(&mut self, text: &str) {
        let mut cursor = 0;
        while let Some((start, end)) = next_token(text, cursor) {
            let token = &text[start..end];
            let is_placeholder = token[1..token.len() - 1]
                .rsplit_once('_')
                .is_some_and(|(label, _)| PlaceholderKind::from_label(label).is_some());
            // A token this turn already handed out gets a stand-in instead.
            if is_placeholder && !self.restorable.contains_key(token) {
                self.reserved.insert(token.to_string());
            }
            cursor = end;
        }
    }

    fn reserve_json_placeholders(&mut self, value: &Value) {
        match value {
            Value::String(text) => self.reserve_placeholders(text),
            Value::Array(items) => {
                for item in items {
                    self.reserve_json_placeholders(item);
                }
            }
            Value::Object(fields) => {
                for (key, item) in fields {
                    self.reserve_placeholders(key);
                    self.reserve_json_placeholders(item);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    fn mask_json_reserved(&mut self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.mask(text)),
            Value::Number(number) => {
                let decimal = number.to_string();
                let masked = self.mask(&decimal);
                if masked == decimal {
                    value.clone()
                } else {
                    Value::String(masked)
                }
            }
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| self.mask_json_reserved(item))
                    .collect(),
            ),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, item)| (self.mask(key), self.mask_json_reserved(item)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

/// The next innermost "[...]" at or after `from`, so an outer bracket cannot hide a placeholder.
fn next_token(text: &str, mut from: usize) -> Option<(usize, usize)> {
    loop {
        let close = from + text[from..].find(']')?;
        if let Some(open) = text[from..close].rfind('[') {
            return Some((from + open, close + 1));
        }
        from = close + 1;
    }
}

fn kind_for(kind: SensitiveKind) -> Option<PlaceholderKind> {
    Some(match kind {
        SensitiveKind::PaymentCard => PlaceholderKind::Card,
        SensitiveKind::UsSsn | SensitiveKind::UkNationalInsurance => PlaceholderKind::NationalId,
        SensitiveKind::Email => PlaceholderKind::Email,
        SensitiveKind::Phone => PlaceholderKind::Phone,
        SensitiveKind::Link => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_supported_personal_data_but_not_links() {
        let mut masker = Masker::default();
        let masked = masker.mask(
            "4111111111111111 AB123456C 123-45-6789 person@example.invalid +1 (202) 555-0147 https://docs.example.invalid",
        );
        assert_eq!(
            masked,
            "[card_1] [national_id_1] [national_id_2] [email_1] [phone_1] https://docs.example.invalid"
        );
    }

    #[test]
    fn repeated_values_keep_the_same_placeholder_across_calls() {
        let mut masker = Masker::default();
        assert_eq!(masker.mask("person@example.invalid"), "[email_1]");
        assert_eq!(
            masker.mask("Reply to person@example.invalid"),
            "Reply to [email_1]"
        );
    }

    #[test]
    fn restore_only_restores_email_and_phone_values() {
        let mut masker = Masker::default();
        let masked =
            masker.mask("4111111111111111 AB123456C person@example.invalid +1 (202) 555-0147");
        assert_eq!(
            masker.restore(&masked),
            "[card_1] [national_id_1] person@example.invalid +1 (202) 555-0147"
        );
    }

    #[test]
    fn preexisting_placeholder_text_is_not_restored_to_another_value() {
        let mut masker = Masker::default();
        let masked = masker.mask("[email_1] person@example.invalid");
        assert_eq!(masked, "[email_1] [email_2]");
        assert_eq!(masker.restore(&masked), "[email_1] person@example.invalid");
    }

    #[test]
    fn a_placeholder_typed_after_an_assignment_is_preserved_on_restore() {
        let mut masker = Masker::default();
        assert_eq!(masker.mask("person@example.invalid"), "[email_1]");
        let masked = masker.mask("A customer typed [email_1] and [[note]].");
        assert_eq!(masked, "A customer typed [email_2] and [[note]].");
        assert_eq!(
            masker.restore(&masked),
            "A customer typed [email_1] and [[note]]."
        );
    }

    #[test]
    fn brackets_around_a_real_value_survive_the_round_trip() {
        let mut masker = Masker::default();
        let typed = "Jane [person@example.invalid] [+1 (202) 555-0147]";
        let masked = masker.mask(typed);
        assert_eq!(masked, "Jane [[email_1]] [[phone_1]]");
        assert_eq!(masker.restore(&masked), typed);
    }

    #[test]
    fn addresses_differing_only_in_case_restore_to_their_own_spelling() {
        let mut masker = Masker::default();
        let typed = "Jane@example.invalid jane@example.invalid";
        let masked = masker.mask(typed);
        assert_eq!(masked, "[email_1] [email_2]");
        assert_eq!(masker.restore(&masked), typed);
    }

    #[test]
    fn masks_values_used_as_json_keys() {
        let mut masker = Masker::default();
        assert_eq!(
            masker.mask_json(&json!({ "person@example.invalid": 1 })),
            json!({ "[email_1]": 1 })
        );
    }

    #[test]
    fn an_outer_bracket_does_not_hide_a_placeholder() {
        let mut masker = Masker::default();
        assert_eq!(masker.mask("[note [email_7]]"), "[note [email_7]]");
        assert_eq!(masker.mask("person@example.invalid"), "[email_1]");
        assert_eq!(
            masker.restore("[to: [email_1] [x]"),
            "[to: person@example.invalid [x]"
        );
    }

    #[test]
    fn masks_nested_json_strings_and_sensitive_numbers_without_changing_keys() {
        let mut masker = Masker::default();
        let input = json!({
            "email": "person@example.invalid",
            "nested": [{"phone": "+1 (202) 555-0147", "card": 4111111111111111_u64}]
        });
        let masked = masker.mask_json(&input);
        assert_eq!(masked["email"], "[email_1]");
        assert_eq!(masked["nested"][0]["phone"], "[phone_1]");
        assert_eq!(masked["nested"][0]["card"], "[card_1]");
        assert_eq!(
            masker.restore_json(&masked),
            json!({
                "email": "person@example.invalid",
                "nested": [{"phone": "+1 (202) 555-0147", "card": "[card_1]"}]
            })
        );
    }

    #[test]
    fn overlapping_card_and_phone_findings_mask_their_union_as_non_restorable_card() {
        let mut masker = Masker::default();
        let masked = masker.mask("415-555-0099, 415-555-0132");
        assert!(!masked.contains("415"), "{masked}");
        assert!(masked.contains("[card_1]"), "{masked}");
    }

    #[test]
    fn overlapping_findings_never_leave_sensitive_fragments_visible() {
        let mut masker = Masker::default();
        let masked = masker.mask("123-45-6789");
        assert_eq!(masked, "[national_id_1]");
    }

    #[test]
    fn a_huge_typed_index_cannot_make_two_values_share_a_placeholder() {
        let mut masker = Masker::default();
        let input = "[email_18446744073709551615] a@example.invalid b@example.invalid";
        let masked = masker.mask(input);
        assert_eq!(masked, "[email_18446744073709551615] [email_1] [email_2]");
        assert_eq!(masker.restore(&masked), input);
    }

    #[test]
    fn decision_counts_count_each_value_once() {
        let mut masker = Masker::default();
        let _ = masker.mask("person@example.invalid");
        let mut masker = Masker::default();
        let _ = masker.mask("person@example.invalid +1 (202) 555-0147");
        assert_eq!(masker.decision_counts(), vec![("email", 1), ("phone", 1)]);
    }
}
