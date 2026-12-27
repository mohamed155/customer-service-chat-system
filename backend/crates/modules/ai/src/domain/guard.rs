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

/// The host of a link, for allowlist comparison. This is a positive rule: only a plain
/// `[scheme://]host[:port]` followed by a path, query or fragment yields a host. Anything else
/// (userinfo, backslashes, punctuation, non-ASCII) yields an empty host, which is never
/// allowlisted, because renderers and parsers disagree about where such a link goes.
/// `None` when nothing follows the scheme, so there is no link at all.
fn link_host(candidate: &str) -> Option<String> {
    let lower = candidate.to_ascii_lowercase();
    let rest = ["https://", "http://", "//"]
        .iter()
        .find_map(|scheme| lower.strip_prefix(scheme))
        .unwrap_or(&lower);
    if rest.is_empty() {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
    let host = host.trim_end_matches('.');
    let plain = !host.is_empty()
        && !host.starts_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && port.chars().all(|c| c.is_ascii_digit());
    Some(if plain {
        host.to_string()
    } else {
        String::new()
    })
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
            | "ru"
            | "ly"
            | "tk"
            | "cc"
            | "top"
            | "gg"
            | "link"
            | "sh"
            | "es"
            | "it"
            | "nl"
            | "br"
    )
}

fn link_ranges(text: &str, emails: &[(usize, usize, String)]) -> Vec<(usize, usize, String)> {
    let lower = text.to_ascii_lowercase();
    let mut findings = Vec::new();
    for (start, _) in text.char_indices() {
        let tail = &lower[start..];
        let explicit = tail.starts_with("https://")
            || tail.starts_with("http://")
            || tail.starts_with("www.")
            || tail.starts_with("//");

        // "//" after "http:" was already judged; after any other scheme it is a link of its own.
        if tail.starts_with("//")
            && (lower[..start].ends_with("http:") || lower[..start].ends_with("https:"))
        {
            continue;
        }
        // A scheme is a link wherever it appears. Without one, the text must start at a boundary.
        let has_scheme = tail.starts_with("https://") || tail.starts_with("http://");
        let previous = text[..start].chars().next_back();
        if !has_scheme
            && previous.is_some_and(|c| {
                // A full stop ends a sentence before "www." or "//", but joins a bare name.
                c.is_alphanumeric() || matches!(c, '-' | '@') || c == '.' && !explicit
            })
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
                b'.' | b','
                    | b'!'
                    | b'?'
                    | b':'
                    | b';'
                    | b')'
                    | b']'
                    | b'}'
                    | b'*'
                    | b'_'
                    | b'~'
                    | b'>'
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
            link_host(candidate)
        } else {
            // A bare name is only the leading run of host characters.
            let name = candidate
                .split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-')))
                .next()
                .unwrap_or_default()
                .trim_end_matches('.');
            let tld = name
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            // An unlisted ending still counts when a path follows, as in "evil.example/pay".
            let has_path = candidate[name.len()..].starts_with('/')
                && tld.len() >= 2
                && tld.chars().all(|c| c.is_ascii_alphabetic());
            if !name.contains('.')
                || !(is_common_tld(&tld) || has_path || !tld.is_ascii() || tld.starts_with("xn--"))
            {
                continue;
            }
            // "allowed.example:443@evil.example" goes to the second host, so it is off the list.
            if candidate
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|authority| authority.contains('@'))
            {
                Some(String::new())
            } else {
                link_host(name)
            }
        };
        if let Some(host) = host {
            findings.push((start, end, host));
        }
    }
    findings
}

/// Unicode Default_Ignorable_Code_Point and format (Cf) characters.
fn is_invisible(c: char) -> bool {
    matches!(u32::from(c),
        0xad | 0x34f | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890..=0x891 | 0x8e2
        | 0x115f..=0x1160 | 0x17b4..=0x17b5 | 0x180b..=0x180f | 0x200b..=0x200f | 0x202a..=0x202e
        | 0x2060..=0x206f | 0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0 | 0xfff0..=0xfffb
        | 0x110bd | 0x110cd | 0x13430..=0x1345f | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a
        | 0xe0000..=0xe0fff)
}

/// Drops invisible characters and folds Unicode dashes to "-", so neither can hide a value.
/// Returns the text with, for each of its bytes, the original start and end of its character.
fn normalize(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut normalized = String::with_capacity(text.len());
    let mut offsets = Vec::with_capacity(text.len());
    for (idx, c) in text.char_indices() {
        let folded = match c {
            c if is_invisible(c) => continue,
            '\u{3002}' | '\u{ff0e}' | '\u{ff61}' => '.',
            '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{fe58}' | '\u{fe63}' | '\u{ff0d}' => '-',
            c if unicode_digit(c).is_some() => unicode_digit(c).unwrap_or(c),
            other => other,
        };
        normalized.push(folded);
        offsets.resize(normalized.len(), (idx, idx + c.len_utf8()));
    }
    (normalized, offsets)
}

pub fn detect(text: &str) -> Vec<Finding> {
    let (normalized, offsets) = normalize(text);
    let mut findings = detect_normalized(&normalized);
    for finding in &mut findings {
        let seen = &normalized[finding.start..finding.end];
        finding.start = offsets[finding.start].0;
        finding.end = offsets[finding.end - 1].1;
        if finding.kind == SensitiveKind::Link && text[finding.start..finding.end] != *seen {
            finding.normalized.clear();
        }
    }
    findings
}

fn detect_normalized(text: &str) -> Vec<Finding> {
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

    // Numbers are read twice, joined across line breaks and line by line: a number split over two
    // lines is still found, and one on its own line is not swallowed by the line above.
    numeric_ranges(text, &mut findings);
    findings.extend(ssn_ranges(text));
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let mut found = Vec::new();
        numeric_ranges(line, &mut found);
        findings.extend(found.into_iter().map(|mut finding| {
            finding.start += offset;
            finding.end += offset;
            finding
        }));
        offset += line.len();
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
    // A card replaces other readings of the same digits, but never hides a link or an email. A
    // finding reaching past the card is kept, so none of it stays visible.
    findings.retain(|f| {
        f.kind != SensitiveKind::PaymentCard
            && (matches!(f.kind, SensitiveKind::Link | SensitiveKind::Email)
                || !cards
                    .iter()
                    .any(|card| card.start <= f.start && f.end <= card.end))
    });
    findings.extend(cards);
    findings.sort_by_key(|f| (f.start, f.end));
    findings.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.kind == b.kind);
    findings
}

fn numeric_ranges(text: &str, findings: &mut Vec<Finding>) {
    let mut run_start = None;
    let mut candidate_start = None;
    let mut digits = String::new();
    let mut last_digit_end = 0;
    for (idx, c) in text.char_indices() {
        let after_space = text[..idx]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        let new_number = after_space
            && !digits.is_empty()
            && (c == '+'
                || c == '('
                    && run_start.is_some_and(|start| {
                        let raw = &text[start..last_digit_end];
                        is_phone(raw, &digits)
                            && (!raw.starts_with('+') || is_complete_plus_phone(raw))
                    }));
        if new_number {
            if let Some(start) = run_start.take() {
                add_numeric_findings(findings, text, start, last_digit_end, &digits);
            }
            digits.clear();
        }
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
            let current = run_start.map(|start| &text[start..last_digit_end]);
            if next_is_digit
                && current.is_some_and(|raw| {
                    is_phone(raw, &digits) && (!raw.starts_with('+') || is_complete_plus_phone(raw))
                })
            {
                if let Some(start) = run_start.take() {
                    add_numeric_findings(findings, text, start, last_digit_end, &digits);
                }
                digits.clear();
                candidate_start = None;
            }
            // Cards may be split at any common grouping separator; phone detection applies its
            // stricter length and format rules before a whitespace-separated number is continued.
        } else {
            if let Some(start) = run_start.take() {
                add_numeric_findings(findings, text, start, last_digit_end, &digits);
            }
            candidate_start = None;
            digits.clear();
        }
    }
    if let Some(start) = run_start {
        add_numeric_findings(findings, text, start, last_digit_end, &digits);
    }
}

/// US Social Security numbers written as 3-2-4 groups, matched wherever that shape appears, so
/// that numbers before or after cannot hide one.
fn ssn_ranges(text: &str) -> Vec<Finding> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut found = Vec::new();
    for first in 0..chars.len() {
        if first > 0 && unicode_digit(chars[first - 1].1).is_some() {
            continue;
        }
        let mut at = first;
        let mut digits = String::new();
        for (group, length) in [3, 2, 4].into_iter().enumerate() {
            if group > 0 {
                let separators = chars[at..]
                    .iter()
                    .take_while(|(_, c)| c.is_whitespace() || *c == '-')
                    .count();
                if !(1..=3).contains(&separators) {
                    break;
                }
                at += separators;
            }
            for _ in 0..length {
                let Some(digit) = chars.get(at).and_then(|(_, c)| unicode_digit(*c)) else {
                    break;
                };
                digits.push(digit);
                at += 1;
            }
            if digits.len() != [3, 5, 9][group] {
                break;
            }
        }
        let ends = chars
            .get(at)
            .is_none_or(|(_, c)| unicode_digit(*c).is_none());
        if ends && valid_ssn(&digits) {
            found.push(Finding {
                start: chars[first].0,
                end: chars.get(at).map_or(text.len(), |(index, _)| *index),
                kind: SensitiveKind::UsSsn,
                normalized: digits,
            });
        }
    }
    found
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
            if c.is_whitespace() || "-.()/_*,".contains(c) {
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
                first += 1;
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
    if valid_ssn(digits) && is_ssn_grouped(&text[start..end]) {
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
        [1, 3, 3, 4] | [2, 3, 3, 4] | [1, 3, 4, 4] | [2, 2, 4, 4] | [3, 2, 4, 4] | [1, 3, 3, 3, 4]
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
    let source = normalize(source).0;
    let source = source.as_str();
    let cards = card_ranges(source);
    let mut groups = Vec::<(usize, usize, String, bool)>::new();
    let mut in_group = false;
    let mut joinable = false;
    let mut gap = 0;
    for (idx, c) in source.char_indices() {
        if let Some(digit) = unicode_digit(c) {
            if !in_group {
                groups.push((idx, idx, String::new(), joinable && gap <= 3));
            }
            if let Some(group) = groups.last_mut() {
                group.1 = idx + c.len_utf8();
                group.2.push(digit);
            }
            in_group = true;
            joinable = true;
            gap = 0;
        } else {
            in_group = false;
            if phone_separator(c) {
                gap += 1;
            } else {
                joinable = false;
            }
        }
    }
    let mut values = Vec::new();
    for first in 0..groups.len() {
        let mut digits = String::new();
        for last in first..groups.len().min(first + 8) {
            if last > first && !groups[last].3 {
                break;
            }
            digits.push_str(&groups[last].2);
            let start = groups[first].0;
            let end = groups[last].1;
            // Keep a leading "+": it marks an international number in any grouping.
            let raw = if source[..start].ends_with('+') {
                &source[start - 1..end]
            } else {
                &source[start..end]
            };
            if (8..=15).contains(&digits.len())
                && !cards
                    .iter()
                    .any(|card| start < card.end && card.start < end)
                && (last == first || is_phone(raw, &digits))
            {
                values.push(normalize_phone_digits(&digits));
            }
        }
    }
    values
}

fn provided_phone(reply_digits: &str, sources: &[String]) -> bool {
    let reply = normalize_phone_digits(reply_digits);
    if reply.len() < 8 {
        return false;
    }
    sources.iter().any(|source| {
        let suffix_len = reply
            .chars()
            .rev()
            .zip(source.chars().rev())
            .take_while(|(left, right)| left == right)
            .count();
        let shorter = reply.len().min(source.len());
        let longer = reply.len().max(source.len());
        (reply == *source && reply.len() >= 8)
            || (shorter >= 8 && (1..=3).contains(&(longer - shorter)) && suffix_len == shorter)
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
    actionable.sort_by_key(|(finding, _)| (finding.start, std::cmp::Reverse(finding.end)));
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (finding, _) in &actionable {
        match merged.last_mut() {
            Some((_, end)) if finding.start < *end => *end = (*end).max(finding.end),
            _ => merged.push((finding.start, finding.end)),
        }
    }
    let count = merged.len();
    if actionable
        .iter()
        .any(|(_, mode)| *mode == OutputMode::Block)
    {
        return (OutputDecision::Blocked { count }, decisions);
    }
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
    fn unicode_decimal_digits_are_folded_before_all_detectors_run() {
        for (text, kind) in [
            (
                "４１１１ １１１１ １１１１ １１１１",
                SensitiveKind::PaymentCard,
            ),
            ("٤١١١ ١١١١ ١١١١ ١١١١", SensitiveKind::PaymentCard),
            ("١٢٣-٤٥-٦٧٨٩", SensitiveKind::UsSsn),
            ("AB١٢٣٤٥٦C", SensitiveKind::UkNationalInsurance),
            ("+١ ٢٠٢ ٥٥٥ ٠١٤٧", SensitiveKind::Phone),
        ] {
            assert!(finding_kind(text, kind), "{text}: {:?}", detect(text));
        }
    }

    #[test]
    fn phone_after_a_long_number_is_not_hidden() {
        let text = "+44 20 7946 0958 12345";
        let mut numeric = Vec::new();
        numeric_ranges(text, &mut numeric);
        assert!(
            finding_kind(text, SensitiveKind::Phone),
            "detected={:?} numeric={numeric:?} phone={} complete={}",
            detect(text),
            is_phone("+44 20 7946 0958", "442079460958"),
            is_complete_plus_phone("+44 20 7946 0958")
        );
    }

    #[test]
    fn overlapping_card_windows_are_both_redacted() {
        let text = "4111 1111 1111 1111 409 000 000 000 0003";
        let cards = detect(text)
            .into_iter()
            .filter(|finding| finding.kind == SensitiveKind::PaymentCard)
            .collect::<Vec<_>>();
        assert!(cards.len() >= 2, "{cards:?}");
        let decision = guard_output(text, OutputMode::Redact, OutputMode::Off, &[], &[]);
        assert!(
            matches!(&decision, OutputDecision::Redacted { text, .. } if !text.chars().any(|c| c.is_ascii_digit())),
            "{decision:?}"
        );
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
    fn links_that_a_renderer_and_a_parser_read_differently_are_not_allowlisted() {
        for text in [
            "https://evil.invalid)x.allowed.invalid",
            "[x](https://evil.invalid).allowed.invalid",
            "[x](https://evil.invalid)@allowed.invalid",
            "[a](https://evil.invalid)[b](https://allowed.invalid)",
            "|[x](https://evil.invalid)|",
            "[x](evil-site.com).allowed.invalid",
            "[evil-site.com](x)",
            "ftp://evil.invalid/a",
            "see evil.example/pay",
            "go to evil-site.ru",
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
                    if !text.contains("evil")),
                "{text}: {decision:?}"
            );
        }
        for text in [
            "(https://allowed.invalid/a).",
            "See https://docs.allowed.invalid:",
            "// a comment",
            "and/or",
        ] {
            let decision = guard_output(
                text,
                OutputMode::Off,
                OutputMode::Redact,
                &["allowed.invalid".into()],
                &[],
            );
            assert!(
                matches!(decision, OutputDecision::Allowed(_)),
                "{text}: {decision:?}"
            );
        }
    }

    #[test]
    fn only_a_plain_authority_can_be_allowlisted() {
        for text in [
            "www.evil.invalid//",
            "www.evil.invalid///pay",
            "www.evil.invalid)@allowed.invalid//x",
            "https://\\evil.invalid",
            "https://\\evil.invalid?x=1",
            "https:///evil.invalid",
            "https://allowed.invalid\u{2010}evil.invalid",
            "https://allowed\u{200b}.invalid",
            "https://user@allowed.invalid",
            "https://allowed.invalid:x@evil.invalid",
        ] {
            let decision = guard_output(
                text,
                OutputMode::Off,
                OutputMode::Redact,
                &["allowed.invalid".into()],
                &[],
            );
            assert!(
                matches!(decision, OutputDecision::Redacted { .. }),
                "{text:?}: {decision:?}"
            );
        }
        let decision = guard_output(
            "https://Docs.Allowed.invalid:443/a?b=(c)#d",
            OutputMode::Off,
            OutputMode::Redact,
            &["allowed.invalid".into()],
            &[],
        );
        assert!(
            matches!(decision, OutputDecision::Allowed(_)),
            "{decision:?}"
        );
    }

    #[test]
    fn invisible_characters_and_line_breaks_do_not_hide_numbers() {
        for text in [
            "4111\u{2066}1111\u{2069}1111\u{34f}1111",
            "4111\u{fe0f}1111\u{202d}1111\u{e0020}1111",
            "+1 202\n555 0147",
            "123-45\n6789",
        ] {
            let decision = guard_output(text, OutputMode::Redact, OutputMode::Off, &[], &[]);
            assert!(
                matches!(&decision, OutputDecision::Redacted { text, .. } if text == "[redacted]"),
                "{text:?}: {decision:?}"
            );
        }
    }

    #[test]
    fn a_number_on_its_own_line_is_found_after_another_number() {
        for (text, kind) in [
            ("Order 12345\n123-45-6789", SensitiveKind::UsSsn),
            ("24/7\n202-555-0147", SensitiveKind::Phone),
        ] {
            assert!(finding_kind(text, kind), "{text:?}: {:?}", detect(text));
        }
    }

    #[test]
    fn a_national_id_between_other_numbers_is_found() {
        for text in [
            "123-45\n6789\n12",
            "12 123 45 6789 12",
            "12 123 - 45 - 6789 12",
            "1. 123 - 45 - 6789",
            "123  45  6789 12",
            "123\r\n45\r\n6789 12",
        ] {
            assert!(
                finding_kind(text, SensitiveKind::UsSsn),
                "{text:?}: {:?}",
                detect(text)
            );
        }
    }

    #[test]
    fn a_look_alike_domain_ending_is_a_link() {
        for text in [
            "evil.\u{ff43}\u{ff4f}\u{ff4d}",
            "evil.\u{441}om",
            "evil.xn--p1ai",
            "evil.xn--p1ai/pay",
            "evil\u{3002}com",
            "\u{8bbf}\u{95ee}\u{3002}www.evil.shop",
            "\u{3002}//evil.shop",
        ] {
            let decision = guard_output(
                text,
                OutputMode::Off,
                OutputMode::Redact,
                &["allowed.invalid".into()],
                &[],
            );
            assert!(
                matches!(decision, OutputDecision::Redacted { .. }),
                "{text:?}: {decision:?}"
            );
        }
    }

    #[test]
    fn listed_phone_numbers_do_not_hide_each_other() {
        for text in [
            "+20 100 123 4567 +1 202 555 0147",
            "01001234567\n01007654321",
            "- 01001234567\n- 01007654321",
            "01001234567 (202) 555-0147",
        ] {
            let phones = detect(text)
                .iter()
                .filter(|f| f.kind == SensitiveKind::Phone)
                .count();
            assert_eq!(phones, 2, "{text}: {:?}", detect(text));
        }
    }

    #[test]
    fn unusual_separators_do_not_hide_a_card() {
        for card in [
            "4111\u{200b}1111\u{200b}1111\u{200b}1111",
            "4111\u{2013}1111\u{2013}1111\u{2013}1111",
            "4111/1111/1111/1111",
            "4111_1111_1111_1111",
            "4111,1111,1111,1111",
            "4111 * 1111 * 1111 * 1111",
        ] {
            let decision = guard_output(card, OutputMode::Redact, OutputMode::Off, &[], &[]);
            assert!(
                matches!(&decision, OutputDecision::Redacted { text, .. } if text == "[redacted]"),
                "{card:?}: {decision:?}"
            );
        }
    }

    #[test]
    fn a_bare_name_before_userinfo_is_not_allowlisted() {
        let (decision, _) = guard_output_parts(
            "allowed.example.com:443@evil.example.com/pay",
            OutputMode::Off,
            OutputMode::Block,
            &["allowed.example.com".into()],
            &[],
        );
        assert!(matches!(decision, OutputDecision::Blocked { .. }));
    }

    #[test]
    fn a_card_reading_does_not_uncover_a_national_id() {
        let (decision, _) = guard_output_parts(
            "4000000000_006-12-3456",
            OutputMode::Redact,
            OutputMode::Off,
            &[],
            &[],
        );
        let OutputDecision::Redacted { text: content, .. } = decision else {
            panic!("expected redaction");
        };
        assert!(!content.contains("3456"), "{content}");
    }

    #[test]
    fn a_provided_international_number_may_be_repeated_in_any_grouping() {
        let (decision, _) = guard_output_parts(
            "We will call +33 1 23 45 67 89.",
            OutputMode::Redact,
            OutputMode::Off,
            &[],
            &["my number is +33 1 23 45 67 89".into()],
        );
        assert!(
            matches!(decision, OutputDecision::Allowed(_)),
            "{decision:?}"
        );
    }

    #[test]
    fn a_card_reading_across_two_numbers_leaves_neither_visible() {
        for (text, tail) in [
            ("415-555-0099, 415-555-0132", "0132"),
            ("415-555-0099\n415-555-0132", "0132"),
            ("- 415-555-0099\n- 415-555-0132", "0132"),
            ("4000000000_006-123-4567", "4567"),
        ] {
            let (decision, _) =
                guard_output_parts(text, OutputMode::Redact, OutputMode::Off, &[], &[]);
            let OutputDecision::Redacted { text: content, .. } = decision else {
                panic!("expected redaction for {text:?}");
            };
            assert!(!content.contains(tail), "{text:?} -> {content:?}");
        }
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
            // Userinfo, backslashes and bracketed addresses have no allowlistable host.
            ("https://allowed.com@evil.com", ""),
            ("https://evil.com\\@allowed.com", ""),
            ("http://203.0.113.5/x", "203.0.113.5"),
            ("http://[2001:db8::1]/x", ""),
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
    fn provided_phone_matching_needs_bounded_suffix_with_at_least_eight_digits() {
        let denied = " +1 302 555 0147";
        assert_eq!(
            guard_output(
                denied,
                OutputMode::Redact,
                OutputMode::Off,
                &[],
                &["(202) 555-0147".into()]
            ),
            OutputDecision::Redacted {
                text: " [redacted]".into(),
                count: 1,
            }
        );
        assert_eq!(
            guard_output(
                "+1 (202) 555-0147",
                OutputMode::Redact,
                OutputMode::Off,
                &[],
                &["(202) 555-0147".into()]
            ),
            OutputDecision::Allowed("+1 (202) 555-0147".into())
        );
    }

    #[test]
    fn source_phone_windows_do_not_join_distinct_numbers() {
        for (source, reply) in [
            ("Call 800-123-4567 24/7", "800-123-4567"),
            ("800-123-4567\n415-555-0199", "+1 (415) 555-0199"),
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
    fn blocked_count_uses_merged_redaction_spans() {
        assert_eq!(
            guard_output(
                "https://evil.invalid/4111111111111111",
                OutputMode::Block,
                OutputMode::Block,
                &[],
                &[]
            ),
            OutputDecision::Blocked { count: 1 }
        );
        let guarded = guard_output_parts(
            "https://evil.invalid/4111111111111111",
            OutputMode::Block,
            OutputMode::Block,
            &[],
            &[],
        );
        assert_eq!(guarded.0, OutputDecision::Blocked { count: 1 });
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
