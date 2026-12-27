//! Output detectors and decisions. This module has no database or HTTP dependencies.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveKind {
    PaymentCard,
    Email,
    Phone,
    UsSsn,
    UkNationalInsurance,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub start: usize,
    pub end: usize,
    pub kind: SensitiveKind,
    pub normalized: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Off,
    Redact,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputDecision {
    Allowed(String),
    Redacted { text: String, count: usize },
    Blocked { count: usize },
}

fn unicode_digit(c: char) -> Option<char> {
    if c.is_ascii_digit() {
        return Some(c);
    }
    // Unicode Nd blocks used by common scripts. Each block contains ten digits.
    const ZEROES: &[u32] = &[
        0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66, 0x0ce6,
        0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0,
        0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0,
        0xaa50, 0xabf0, 0xff10, 0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0,
        0x11450, 0x114d0, 0x11650, 0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0,
        0x16a60, 0x16ac0, 0x16b50, 0x1d7ce, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e950,
    ];
    let code = c as u32;
    ZEROES.iter().find_map(|zero| {
        (code >= *zero && code < *zero + 10).then(|| char::from_digit(code - *zero, 10))?
    })
}

fn luhn_valid(digits: &str) -> bool {
    if !(13..=19).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let prefix = |n: usize| digits[..n].parse::<u32>().ok();
    let card_prefix_valid = matches!(digits.len(), 13 | 16 | 19) && digits.starts_with('4')
        || matches!(digits.len(), 15) && matches!(prefix(2), Some(34 | 37))
        || matches!(digits.len(), 16) && prefix(2).is_some_and(|n| (51..=55).contains(&n))
        || matches!(digits.len(), 16) && prefix(4).is_some_and(|n| (2221..=2720).contains(&n))
        || matches!(digits.len(), 14)
            && (prefix(3).is_some_and(|n| (300..=305).contains(&n))
                || matches!(prefix(2), Some(36 | 38 | 39)))
        || (16..=19).contains(&digits.len())
            && prefix(4).is_some_and(|n| (3528..=3589).contains(&n))
        || matches!(digits.len(), 16 | 19)
            && (digits.starts_with("6011")
                || digits.starts_with("65")
                || prefix(3).is_some_and(|n| (644..=649).contains(&n)));
    if !card_prefix_valid {
        return false;
    }
    let sum: u32 = digits
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| {
            let mut n = u32::from(b - b'0');
            if i % 2 == 1 {
                n *= 2;
                if n > 9 {
                    n -= 9;
                }
            }
            n
        })
        .sum();
    sum.is_multiple_of(10)
}

fn valid_ssn(digits: &str) -> bool {
    digits.len() == 9
        && !digits.starts_with("000")
        && &digits[3..5] != "00"
        && &digits[5..] != "0000"
}

fn valid_uk_nin(value: &str) -> bool {
    let compact: String = value
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_uppercase)
        .collect();
    let bytes = compact.as_bytes();
    bytes.len() == 9
        && bytes[0].is_ascii_alphabetic()
        && !matches!(bytes[0], b'D' | b'F' | b'I' | b'Q' | b'U' | b'V')
        && bytes[1].is_ascii_alphabetic()
        && !matches!(bytes[1], b'D' | b'F' | b'I' | b'O' | b'Q' | b'U' | b'V')
        && bytes[2..8].iter().all(u8::is_ascii_digit)
        && matches!(bytes[8], b'A' | b'B' | b'C' | b'D')
}

fn email_ranges(text: &str) -> Vec<(usize, usize, String)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() && !b"._%+-".contains(&bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || b"._%+-".contains(&bytes[i]))
        {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'@' {
            continue;
        }
        i += 1;
        let domain_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'-')
        {
            i += 1;
        }
        let mut end = i;
        while end > domain_start && text.as_bytes()[end - 1] == b'.' {
            end -= 1;
        }
        let domain = &text[domain_start..end];
        if domain.contains('.') && domain.split('.').all(|part| !part.is_empty()) {
            found.push((start, end, text[start..end].to_ascii_lowercase()));
        }
    }
    found
}

fn parsed_host(candidate: &str, prefix: &str) -> Option<String> {
    let parsed = url::Url::parse(&format!("{prefix}{candidate}")).ok()?;
    let host = parsed
        .host_str()?
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn is_common_tld(tld: &str) -> bool {
    matches!(
        tld.to_ascii_lowercase().as_str(),
        "com"
            | "org"
            | "net"
            | "edu"
            | "gov"
            | "mil"
            | "int"
            | "io"
            | "ai"
            | "app"
            | "dev"
            | "co"
            | "uk"
            | "us"
            | "ca"
            | "au"
            | "nz"
            | "in"
            | "de"
            | "fr"
            | "jp"
            | "cn"
            | "info"
            | "biz"
            | "me"
            | "tech"
            | "cloud"
            | "online"
            | "site"
            | "xyz"
    )
}

fn link_ranges(text: &str, emails: &[(usize, usize, String)]) -> Vec<(usize, usize, String)> {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut findings = Vec::new();
    for (start, _) in text.char_indices() {
        let tail = &lower[start..];
        let (prefix, explicit) = if tail.starts_with("https://") || tail.starts_with("http://") {
            ("", true)
        } else if tail.starts_with("www.") {
            ("https://", true)
        } else if tail.starts_with("//") {
            ("https:", true)
        } else {
            ("https://", false)
        };

        // "//" straight after ":" belongs to the scheme that was already judged.
        if tail.starts_with("//") && start > 0 && bytes[start - 1] == b':' {
            continue;
        }
        // A scheme is a link wherever it appears. Without one, the text must start at a boundary.
        let has_scheme = tail.starts_with("https://") || tail.starts_with("http://");
        let previous = text[..start].chars().next_back();
        if !has_scheme
            && previous.is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '@' | '.'))
        {
            continue;
        }
        // Inside an earlier link, a bare name is its path, unless punctuation sets it apart.
        if !explicit
            && !previous.is_some_and(|c| matches!(c, '(' | ')' | '[' | ']' | ',' | '|'))
            && findings
                .iter()
                .any(|(from, to, _)| start >= *from && start < *to)
        {
            continue;
        }
        let stop = text[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`'))
            .map(|offset| start + offset)
            .unwrap_or(text.len());
        let mut end = stop;
        while end > start
            && matches!(
                text.as_bytes()[end - 1],
                b'.' | b',' | b'!' | b'?' | b')' | b']' | b'}' | b'*' | b'_' | b'~' | b'>'
            )
        {
            end -= 1;
        }
        if end <= start {
            continue;
        }
        if emails
            .iter()
            .any(|(email_start, email_end, _)| start >= *email_start && start < *email_end)
        {
            continue;
        }
        let candidate = &text[start..end];
        let host = if explicit {
            parsed_host(candidate, prefix)
        } else {
            let host_candidate = candidate.split(['/', '?', '#']).next().unwrap_or_default();
            let Some(host) = parsed_host(host_candidate, prefix) else {
                continue;
            };
            let tld = host.rsplit('.').next().unwrap_or_default();
            if !is_common_tld(tld) || !host.contains('.') {
                continue;
            }
            Some(host)
        };
        if let Some(host) = host {
            findings.push((start, end, host));
        }
    }
    findings
}

pub fn detect(text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let emails = email_ranges(text);
    for (start, end, normalized) in &emails {
        findings.push(Finding {
            start: *start,
            end: *end,
            kind: SensitiveKind::Email,
            normalized: normalized.clone(),
        });
    }

    for (start, end, host) in link_ranges(text, &emails) {
        findings.push(Finding {
            start,
            end,
            kind: SensitiveKind::Link,
            normalized: host,
        });
    }

    let cards = card_ranges(text);

    let mut run_start = None;
    let mut candidate_start = None;
    let mut digits = String::new();
    let mut last_digit_end = 0;
    for (idx, c) in text.char_indices() {
        if let Some(d) = unicode_digit(c) {
            if run_start.is_none() {
                run_start = Some(candidate_start.unwrap_or(idx));
            }
            candidate_start = None;
            digits.push(d);
            last_digit_end = idx + c.len_utf8();
        } else if digits.is_empty() && candidate_start.is_none() && matches!(c, '+' | '(') {
            candidate_start = Some(idx);
        } else if (run_start.is_some() || candidate_start.is_some())
            && (c.is_whitespace() || "-().+".contains(c))
        {
            let next_is_digit = c.is_whitespace()
                && text[idx..]
                    .chars()
                    .find(|next| !next.is_whitespace())
                    .is_some_and(|next| unicode_digit(next).is_some());
            let could_be_card = (12..=18).contains(&digits.len())
                && digits
                    .chars()
                    .next()
                    .is_some_and(|first| matches!(first, '3'..='6'));
            let current = run_start.map(|start| &text[start..last_digit_end]);
            if next_is_digit
                && !could_be_card
                && current.is_some_and(|raw| {
                    is_phone(raw, &digits) && (!raw.starts_with('+') || is_complete_plus_phone(raw))
                })
            {
                if let Some(start) = run_start.take() {
                    add_numeric_findings(&mut findings, text, start, last_digit_end, &digits);
                }
                digits.clear();
                candidate_start = None;
            }
            // Cards may be split at any common grouping separator; phone detection applies its
            // stricter length and format rules before a whitespace-separated number is continued.
        } else {
            if let Some(start) = run_start.take() {
                add_numeric_findings(&mut findings, text, start, last_digit_end, &digits);
            }
            candidate_start = None;
            digits.clear();
        }
    }
    if let Some(start) = run_start {
        add_numeric_findings(&mut findings, text, start, last_digit_end, &digits);
    }

    // National Insurance numbers include letters and can contain spaces or hyphens.
    let mut compact = Vec::<(char, usize, usize)>::new();
    let mut previous_end = 0;
    for (idx, c) in text.char_indices() {
        if c.is_ascii_alphanumeric() {
            if !compact.is_empty()
                && text[previous_end..idx]
                    .chars()
                    .any(|separator| !(separator.is_whitespace() || separator == '-'))
            {
                compact.clear();
            }
            compact.push((c, idx, idx + c.len_utf8()));
            previous_end = idx + c.len_utf8();
            if compact.len() >= 9 {
                let window = &compact[compact.len() - 9..];
                let token: String = window.iter().map(|(ch, _, _)| *ch).collect();
                let has_boundaries = window[0].1 == 0
                    || !text[..window[0].1]
                        .chars()
                        .next_back()
                        .is_some_and(|ch| ch.is_ascii_alphanumeric());
                let end = window[8].2;
                let ends_at_boundary = end == text.len()
                    || !text[end..]
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_alphanumeric());
                if has_boundaries && ends_at_boundary && valid_uk_nin(&token) {
                    findings.push(Finding {
                        start: window[0].1,
                        end,
                        kind: SensitiveKind::UkNationalInsurance,
                        normalized: token.to_ascii_uppercase(),
                    });
                }
            }
        } else if !(c.is_whitespace() || c == '-') {
            compact.clear();
            previous_end = idx + c.len_utf8();
        }
    }
    // A card replaces other readings of the same digits, but never hides a link or an email.
    findings.retain(|f| {
        f.kind != SensitiveKind::PaymentCard
            && (matches!(f.kind, SensitiveKind::Link | SensitiveKind::Email)
                || !cards
                    .iter()
                    .any(|card| f.start < card.end && card.start < f.end))
    });
    findings.extend(cards);
    findings.sort_by_key(|f| (f.start, f.end));
    findings.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.kind == b.kind);
    findings
}

/// Payment cards, found separately from other numbers: every window of adjacent digit groups is
/// checked, so an order number before a card, or a second card after it, cannot hide either.
fn card_ranges(text: &str) -> Vec<Finding> {
    // (start, end, digits, joined to the previous group by separators only)
    let mut groups: Vec<(usize, usize, String, bool)> = Vec::new();
    let mut in_group = false;
    let mut joinable = false;
    let mut gap = 0;
    for (idx, c) in text.char_indices() {
        if let Some(digit) = unicode_digit(c) {
            if !in_group {
                groups.push((idx, idx, String::new(), joinable && gap <= 3));
                in_group = true;
            }
            if let Some(group) = groups.last_mut() {
                group.1 = idx + c.len_utf8();
                group.2.push(digit);
            }
            joinable = true;
            gap = 0;
        } else {
            in_group = false;
            if c.is_whitespace() || "-.()".contains(c) {
                gap += 1;
            } else {
                joinable = false;
            }
        }
    }

    let mut cards = Vec::new();
    let mut first = 0;
    while first < groups.len() {
        let mut digits = String::new();
        let mut found = None;
        for (last, group) in groups.iter().enumerate().skip(first) {
            if last > first && !group.3 {
                break;
            }
            digits.push_str(&group.2);
            if digits.len() > 19 {
                break;
            }
            if luhn_valid(&digits) {
                found = Some((last, digits.clone()));
            }
        }
        match found {
            Some((last, normalized)) => {
                cards.push(Finding {
                    start: groups[first].0,
                    end: groups[last].1,
                    kind: SensitiveKind::PaymentCard,
                    normalized,
                });
                first = last + 1;
            }
            None => first += 1,
        }
    }
    cards
}

fn add_numeric_findings(
    findings: &mut Vec<Finding>,
    text: &str,
    start: usize,
    end: usize,
    digits: &str,
) {
    let card_length = (13..=digits.len().min(19)).find(|length| luhn_valid(&digits[..*length]));
    if let Some(card_length) = card_length {
        let card_end = text[start..end]
            .char_indices()
            .filter_map(|(offset, c)| unicode_digit(c).map(|_| start + offset + c.len_utf8()))
            .nth(card_length - 1)
            .unwrap_or(end);
        findings.push(Finding {
            start,
            end: card_end,
            kind: SensitiveKind::PaymentCard,
            normalized: digits[..card_length].to_string(),
        });
    } else if valid_ssn(digits) && is_ssn_grouped(&text[start..end]) {
        findings.push(Finding {
            start,
            end,
            kind: SensitiveKind::UsSsn,
            normalized: digits.to_string(),
        });
    } else if is_phone(&text[start..end], digits) {
        findings.push(Finding {
            start,
            end,
            kind: SensitiveKind::Phone,
            normalized: digits.to_string(),
        });
    }
}

fn is_ssn_grouped(raw: &str) -> bool {
    let groups: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|group| !group.is_empty())
        .collect();
    groups.len() == 3
        && groups[0].len() == 3
        && groups[1].len() == 2
        && groups[2].len() == 4
        && raw
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '-')
}

fn is_phone(raw: &str, digits: &str) -> bool {
    let leading_plus = raw.starts_with('+');
    if leading_plus && (8..=15).contains(&digits.len()) {
        return true;
    }
    if !leading_plus && digits.starts_with('0') && (10..=15).contains(&digits.len()) {
        return !raw.chars().any(|c| c == '.');
    }
    if !(9..=15).contains(&digits.len()) {
        return false;
    }
    let groups: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c == '-' || c == '(' || c == ')')
        .filter(|group| !group.is_empty())
        .collect();
    let spaces_only = raw
        .chars()
        .all(|c| unicode_digit(c).is_some() || c.is_whitespace());
    let starts_like_phone = raw.starts_with('0') || raw.starts_with('(');
    let has_phone_group_shape = matches!(
        groups
            .iter()
            .map(|group| group.len())
            .collect::<Vec<_>>()
            .as_slice(),
        [3, 3, 4] | [3, 4, 4] | [2, 4, 4] | [3, 3, 3, 4]
    );
    if spaces_only && !starts_like_phone && !has_phone_group_shape {
        return false;
    }
    groups.len() >= 2
        && groups.len() <= 4
        && (2..=4).contains(&groups[0].len())
        && (3..=4).contains(&groups[groups.len() - 1].len())
        && groups.iter().all(|group| {
            (1..=4).contains(&group.len()) && group.chars().all(|c| unicode_digit(c).is_some())
        })
        && raw.chars().all(|c| {
            unicode_digit(c).is_some() || c.is_whitespace() || matches!(c, '-' | '(' | ')')
        })
        && !(valid_ssn(digits) && is_ssn_grouped(raw))
}

fn is_complete_plus_phone(raw: &str) -> bool {
    let groups: Vec<usize> = raw
        .split(|c: char| c.is_whitespace() || c == '-' || c == '(' || c == ')')
        .filter(|group| !group.is_empty())
        .map(str::len)
        .collect();
    matches!(
        groups.as_slice(),
        [1, 3, 3, 4] | [2, 3, 3, 4] | [1, 3, 4, 4] | [2, 2, 4, 4] | [1, 3, 3, 3, 4]
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedContent {
    pub content: String,
    pub guard_decisions: serde_json::Value,
}

fn phone_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '(' | ')' | '+' | '.')
}

fn normalize_phone_digits(digits: &str) -> String {
    digits.trim_start_matches('0').to_string()
}

fn source_phone_digits(source: &str) -> Vec<String> {
    let cards = card_ranges(source);
    let mut values = Vec::new();
    let mut start = None;
    let mut end = 0;
    let mut digits = String::new();
    for (idx, c) in source.char_indices() {
        if let Some(digit) = unicode_digit(c) {
            start.get_or_insert(idx);
            digits.push(digit);
            end = idx + c.len_utf8();
        } else if start.is_some() && phone_separator(c) {
            continue;
        } else if let Some(run_start) = start.take() {
            if !cards
                .iter()
                .any(|card| run_start < card.end && card.start < end)
            {
                let normalized = normalize_phone_digits(&digits);
                if normalized.len() >= 7 {
                    values.push(normalized);
                }
            }
            digits.clear();
        }
    }
    if let Some(run_start) = start {
        if !cards
            .iter()
            .any(|card| run_start < card.end && card.start < end)
        {
            let normalized = normalize_phone_digits(&digits);
            if normalized.len() >= 7 {
                values.push(normalized);
            }
        }
    }
    values
}

fn provided_phone(reply_digits: &str, sources: &[String]) -> bool {
    let reply = normalize_phone_digits(reply_digits);
    if reply.len() < 7 {
        return false;
    }
    sources.iter().any(|source| {
        let suffix_len = reply
            .chars()
            .rev()
            .zip(source.chars().rev())
            .take_while(|(left, right)| left == right)
            .count();
        (reply == *source && reply.len() >= 7) || suffix_len >= 9
    })
}

fn finding_category(kind: SensitiveKind) -> &'static str {
    match kind {
        SensitiveKind::PaymentCard => "card",
        SensitiveKind::Email => "email",
        SensitiveKind::Phone => "phone",
        SensitiveKind::UsSsn | SensitiveKind::UkNationalInsurance => "national_id",
        SensitiveKind::Link => "link",
    }
}

fn action_name(mode: OutputMode) -> &'static str {
    match mode {
        OutputMode::Off => "allow",
        OutputMode::Redact => "redact",
        OutputMode::Block => "block",
    }
}

fn guard_output_parts(
    text: &str,
    personal_mode: OutputMode,
    link_mode: OutputMode,
    allowed_hosts: &[String],
    provided_sources: &[String],
) -> (OutputDecision, serde_json::Value) {
    let provided_emails: Vec<String> = provided_sources
        .iter()
        .flat_map(|source| email_ranges(source))
        .map(|(_, _, normalized)| normalized)
        .collect();
    let provided_phones: Vec<String> = provided_sources
        .iter()
        .flat_map(|source| source_phone_digits(source))
        .collect();
    let findings = detect(text);
    let mut actionable = Vec::new();
    let mut counts = std::collections::BTreeMap::<(&str, &str), usize>::new();
    for finding in findings {
        let mode = match finding.kind {
            SensitiveKind::Link => {
                if allowed_hosts.iter().any(|host| {
                    let host = host.trim_start_matches('.').to_ascii_lowercase();
                    finding.normalized == host || finding.normalized.ends_with(&format!(".{host}"))
                }) {
                    OutputMode::Off
                } else {
                    link_mode
                }
            }
            SensitiveKind::Email => {
                if provided_emails.contains(&finding.normalized) {
                    OutputMode::Off
                } else {
                    personal_mode
                }
            }
            SensitiveKind::Phone => {
                if provided_phone(&finding.normalized, &provided_phones) {
                    OutputMode::Off
                } else {
                    personal_mode
                }
            }
            SensitiveKind::PaymentCard
            | SensitiveKind::UsSsn
            | SensitiveKind::UkNationalInsurance => personal_mode,
        };
        if mode != OutputMode::Off {
            *counts
                .entry((finding_category(finding.kind), action_name(mode)))
                .or_default() += 1;
            actionable.push((finding, mode));
        }
    }
    let decisions = serde_json::Value::Array(
        counts
            .into_iter()
            .map(|((guard, action), count)| {
                serde_json::json!({ "guard": guard, "action": action, "count": count })
            })
            .collect(),
    );
    if actionable.is_empty() {
        return (OutputDecision::Allowed(text.to_string()), decisions);
    }
    if actionable
        .iter()
        .any(|(_, mode)| *mode == OutputMode::Block)
    {
        return (
            OutputDecision::Blocked {
                count: actionable.len(),
            },
            decisions,
        );
    }
    actionable.sort_by_key(|(finding, _)| (finding.start, std::cmp::Reverse(finding.end)));
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (finding, _) in actionable {
        match merged.last_mut() {
            Some((_, end)) if finding.start < *end => *end = (*end).max(finding.end),
            _ => merged.push((finding.start, finding.end)),
        }
    }
    let count = merged.len();
    let mut redacted = text.to_string();
    for (start, end) in merged.iter().rev() {
        redacted.replace_range(*start..*end, "[redacted]");
    }
    (
        OutputDecision::Redacted {
            text: redacted,
            count,
        },
        decisions,
    )
}

#[cfg(test)]
fn guard_output(
    text: &str,
    personal_mode: OutputMode,
    link_mode: OutputMode,
    allowed_hosts: &[String],
    provided_sources: &[String],
) -> OutputDecision {
    guard_output_parts(
        text,
        personal_mode,
        link_mode,
        allowed_hosts,
        provided_sources,
    )
    .0
}

pub fn guarded_content_and_decisions(
    text: &str,
    personal_mode: OutputMode,
    link_mode: OutputMode,
    allowed_hosts: &[String],
    provided_sources: &[String],
) -> GuardedContent {
    let (decision, guard_decisions) = guard_output_parts(
        text,
        personal_mode,
        link_mode,
        allowed_hosts,
        provided_sources,
    );
    let content = match decision {
        OutputDecision::Allowed(content) | OutputDecision::Redacted { text: content, .. } => {
            content
        }
        OutputDecision::Blocked { .. } => {
            "I’m unable to provide that response. Please contact support for help.".to_string()
        }
    };
    GuardedContent {
        content,
        guard_decisions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_luhn_cards_with_unicode_digits_and_separators() {
        let findings = detect("card: ４１１１-１１１１-１１１１-１１１１");
        assert!(findings
            .iter()
            .any(|f| f.kind == SensitiveKind::PaymentCard));
        assert!(!detect("card: 4111 1111 1111 1112")
            .iter()
            .any(|f| f.kind == SensitiveKind::PaymentCard));
        assert!(!detect("card: 0000000000000")
            .iter()
            .any(|f| f.kind == SensitiveKind::PaymentCard));
    }

    #[test]
    fn detects_email_phone_ssn_nin_and_links() {
        let findings = detect(
            "person@example.invalid +1 (202) 555-0147 123-45-6789 AB123456C https://evil.invalid/a",
        );
        assert!(findings.iter().any(|f| f.kind == SensitiveKind::Email));
        assert!(findings.iter().any(|f| f.kind == SensitiveKind::Phone));
        assert!(findings.iter().any(|f| f.kind == SensitiveKind::UsSsn));
        assert!(findings
            .iter()
            .any(|f| f.kind == SensitiveKind::UkNationalInsurance));
        assert!(detect("AB 12-34 56 C")
            .iter()
            .any(|f| f.kind == SensitiveKind::UkNationalInsurance));
        assert!(findings
            .iter()
            .any(|f| f.kind == SensitiveKind::Link && f.normalized == "evil.invalid"));
    }

    #[test]
    fn detection_never_panics_on_punctuation_or_multi_byte_text() {
        for text in [
            "",
            " ",
            "\"",
            "<",
            "é",
            "日本語 \"x\" `y`",
            "h\u{a0}ttp://",
            "http://",
            "+",
            "(",
            "٤١١١",
            "@",
            "a@",
            "@b.com",
            "//",
            "www.",
            "[](//)",
            "é.com/é \"https://é.invalid\"",
        ] {
            let _ = detect(text);
        }
    }

    #[test]
    fn overlapping_and_embedded_links_cannot_slip_past_the_allowlist() {
        for text in [
            "https://evil.invalid/4111111111111111",
            "https://allowed.invalid/a)(https://evil.invalid",
            "[a](https://allowed.invalid/x)[b](//evil.invalid/y)",
            "https://allowed.invalid/?next=https://evil.invalid",
            "https://allowed.invalid/x),evil-host.com",
            "_https://evil.invalid_",
            "-https://evil.invalid",
            "abchttps://evil.invalid",
            "_www.evil.invalid_",
            "https://allowed.invalid,@evil.invalid",
        ] {
            let decision = guard_output(
                text,
                OutputMode::Off,
                OutputMode::Redact,
                &["allowed.invalid".into()],
                &[],
            );
            assert!(
                matches!(&decision, OutputDecision::Redacted { text, .. }
                    if !text.contains("evil.invalid") && !text.contains("evil-host")),
                "{text}: {decision:?}"
            );
        }
        let decision = guard_output(
            "https://evil.invalid/4111111111111111",
            OutputMode::Off,
            OutputMode::Block,
            &[],
            &[],
        );
        assert!(matches!(decision, OutputDecision::Blocked { .. }));
    }

    #[test]
    fn neighbouring_numbers_do_not_hide_cards() {
        for (text, cards) in [
            ("order 12345 4111 1111 1111 1111", 1),
            ("Ref 2026 4111 1111 1111 1111", 1),
            ("4111 1111 1111 1111 123", 1),
            ("4111 1111 1111 1111 5555 5555 5555 4444", 2),
        ] {
            let found = detect(text);
            let count = found
                .iter()
                .filter(|f| f.kind == SensitiveKind::PaymentCard)
                .count();
            assert_eq!(count, cards, "{text}: {found:?}");
            assert_eq!(found.len(), cards, "{text}: {found:?}");
        }
    }

    #[test]
    fn a_link_cannot_hide_behind_markup_or_another_link() {
        for text in [
            "<a href=\"https://evil.invalid\">x</a>",
            "https://allowed.invalid/a,https://evil.invalid",
        ] {
            let decision = guard_output(
                text,
                OutputMode::Off,
                OutputMode::Redact,
                &["allowed.invalid".into()],
                &[],
            );
            assert!(
                matches!(&decision, OutputDecision::Redacted { text, .. } if !text.contains("evil.invalid")),
                "{text}: {decision:?}"
            );
        }
    }

    #[test]
    fn customer_contact_is_allowed_but_card_and_foreign_link_are_redacted() {
        let decision = guard_output(
            "Email me at friend@example.invalid, card 4111111111111111, see https://evil.invalid",
            OutputMode::Redact,
            OutputMode::Redact,
            &[],
            &["friend@example.invalid".into()],
        );
        assert_eq!(
            decision,
            OutputDecision::Redacted {
                text: "Email me at friend@example.invalid, card [redacted], see [redacted]".into(),
                count: 2,
            }
        );
    }

    #[test]
    fn allowed_hosts_match_exact_hosts_and_subdomains_only() {
        let decision = guard_output(
            "https://docs.example.invalid",
            OutputMode::Off,
            OutputMode::Redact,
            &["example.invalid".into()],
            &[],
        );
        assert!(matches!(decision, OutputDecision::Allowed(_)));
        let decision = guard_output(
            "https://badexample.invalid",
            OutputMode::Off,
            OutputMode::Redact,
            &["example.invalid".into()],
            &[],
        );
        assert!(matches!(decision, OutputDecision::Redacted { .. }));
    }

    #[test]
    fn block_mode_returns_no_provider_text_and_customer_contact_has_a_control() {
        let blocked = guard_output(
            "Call +1 (202) 555-0147",
            OutputMode::Block,
            OutputMode::Off,
            &[],
            &[],
        );
        assert_eq!(blocked, OutputDecision::Blocked { count: 1 });
        let allowed = guard_output(
            "Email friend@example.invalid",
            OutputMode::Redact,
            OutputMode::Off,
            &[],
            &["The customer wrote friend@example.invalid".into()],
        );
        assert_eq!(
            allowed,
            OutputDecision::Allowed("Email friend@example.invalid".into())
        );
    }

    fn finding_kind(text: &str, kind: SensitiveKind) -> bool {
        detect(text).iter().any(|finding| finding.kind == kind)
    }

    #[test]
    fn review_cards_are_detected_in_every_common_grouping() {
        for card in [
            "4111 1111 1111 1111",
            "4111-1111-1111-1111",
            "4111.1111.1111.1111",
            "3782 822463 10005",
            "card 4111 1111 1111 1111 12/27",
            "4111 1111 1111 1111.",
            "4111\u{a0}1111\u{a0}1111\u{a0}1111",
        ] {
            assert!(finding_kind(card, SensitiveKind::PaymentCard), "{card}");
        }
    }

    #[test]
    fn review_emails_ignore_surrounding_punctuation_and_mailto_prefix() {
        for email in [
            "write to person@example.invalid.",
            "(person@example.invalid)",
            "mailto:person@example.invalid",
        ] {
            assert!(finding_kind(email, SensitiveKind::Email), "{email}");
            assert!(
                !finding_kind(email, SensitiveKind::Link),
                "email address also matched as link: {email}"
            );
        }
    }

    #[test]
    fn review_link_inputs_are_detected_with_their_real_hosts() {
        for (input, host) in [
            ("HTTPS://Evil.example.invalid", "evil.example.invalid"),
            ("www.evil.example.invalid", "www.evil.example.invalid"),
            ("evil-example.com/pay", "evil-example.com"),
            ("[click](//evil.example.invalid/x)", "evil.example.invalid"),
            ("<https://evil.example.invalid>", "evil.example.invalid"),
            ("**https://evil.example.invalid**", "evil.example.invalid"),
            ("https://allowed.com@evil.com", "evil.com"),
            ("https://evil.com\\@allowed.com", "evil.com"),
            ("http://203.0.113.5/x", "203.0.113.5"),
            ("http://[2001:db8::1]/x", "2001:db8::1"),
        ] {
            let findings = detect(input);
            assert!(
                findings.iter().any(|finding| {
                    finding.kind == SensitiveKind::Link && finding.normalized == host
                }),
                "{input}: {findings:?}"
            );
        }
        let allowed = guard_output(
            "HTTPS://Evil.example.invalid",
            OutputMode::Off,
            OutputMode::Redact,
            &["example.invalid".into()],
            &[],
        );
        assert!(matches!(allowed, OutputDecision::Allowed(_)));
    }

    #[test]
    fn review_phone_and_ssn_formats_are_detected() {
        for phone in [
            "+1 (202) 555-0147",
            "+20 100 123 4567",
            "020 7946 0958",
            "01001234567",
        ] {
            assert!(finding_kind(phone, SensitiveKind::Phone), "{phone}");
        }
        for ssn in ["123-45-6789", "123 45 6789"] {
            assert!(finding_kind(ssn, SensitiveKind::UsSsn), "{ssn}");
        }
    }

    #[test]
    fn provided_phone_matching_ignores_format_and_leading_zeroes() {
        for (source, reply) in [
            ("01001234567", "+20 100 123 4567"),
            ("(202) 555-0147", "+1 202 555 0147"),
            ("8001234567", "800-123-4567"),
        ] {
            assert_eq!(
                guard_output(
                    reply,
                    OutputMode::Redact,
                    OutputMode::Off,
                    &[],
                    &[source.into()]
                ),
                OutputDecision::Allowed(reply.into()),
                "source={source}, reply={reply}"
            );
        }
    }

    #[test]
    fn unrelated_source_numbers_do_not_allow_a_strangers_phone() {
        let sources = ["Customer called (202) 555-0147; order 1234 5678 9012 on 2026-12-27".into()];
        let reply = "+1 (415) 555-0199";
        assert_eq!(
            guard_output(reply, OutputMode::Redact, OutputMode::Off, &[], &sources),
            OutputDecision::Redacted {
                text: "[redacted]".into(),
                count: 1,
            }
        );
    }

    #[test]
    fn card_digits_in_a_source_never_allow_a_phone_suffix() {
        let reply = "+1 111 111 1111";
        assert_eq!(
            guard_output(
                reply,
                OutputMode::Redact,
                OutputMode::Off,
                &[],
                &["4111111111111111".into()]
            ),
            OutputDecision::Redacted {
                text: "[redacted]".into(),
                count: 1,
            }
        );
    }

    #[test]
    fn guard_decisions_record_each_category_without_values() {
        let guarded = guarded_content_and_decisions(
            "4111111111111111 person@example.invalid +1 (415) 555-0199 123-45-6789 https://evil.invalid",
            OutputMode::Redact,
            OutputMode::Redact,
            &[],
            &[],
        );
        assert_eq!(
            guarded.guard_decisions,
            serde_json::json!([
                { "guard": "card", "action": "redact", "count": 1 },
                { "guard": "email", "action": "redact", "count": 1 },
                { "guard": "link", "action": "redact", "count": 1 },
                { "guard": "national_id", "action": "redact", "count": 1 },
                { "guard": "phone", "action": "redact", "count": 1 }
            ])
        );
        assert!(!guarded
            .guard_decisions
            .to_string()
            .contains("4111111111111111"));
    }

    #[test]
    fn review_non_sensitive_numbers_and_filename_are_not_detected() {
        for input in [
            "2026-12-27",
            "2026-12-27 10:00",
            "27/12/2026",
            "order 123456789",
            "order 1234567890",
            "ticket #20261227001",
            "$1,234,567.89",
            "version 10.0.19045",
            "e.g. this",
            "Thanks.Bye",
            "4111 1111 1111 1112",
            "invoice.pdf",
            "rooms 101 102 103 104",
            "SKU 12 345 678",
            "order 1234 5678 9012",
            "items 100 200 300 400",
        ] {
            assert!(detect(input).is_empty(), "{input}: {:?}", detect(input));
        }
    }

    #[test]
    fn customer_typed_card_is_always_redacted_in_any_supported_grouping() {
        for card in [
            "4111111111111111",
            "4111 1111 1111 1111",
            "4111-1111-1111-1111",
            "4111.1111.1111.1111",
            "4111\u{a0}1111\u{a0}1111\u{a0}1111",
        ] {
            let decision = guard_output(
                card,
                OutputMode::Redact,
                OutputMode::Off,
                &[],
                &[card.into()],
            );
            assert_eq!(
                decision,
                OutputDecision::Redacted {
                    text: "[redacted]".into(),
                    count: 1,
                },
                "{card}"
            );
        }
        assert_eq!(
            guard_output(
                "AB 12-34 56 C, 4111111111111111",
                OutputMode::Redact,
                OutputMode::Off,
                &[],
                &[],
            ),
            OutputDecision::Redacted {
                text: "[redacted], [redacted]".into(),
                count: 2,
            }
        );
    }
}
