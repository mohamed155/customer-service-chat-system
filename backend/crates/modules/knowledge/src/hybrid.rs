//! Pure helpers for hybrid knowledge retrieval.

use std::collections::HashMap;

use uuid::Uuid;

/// Extract code-like identifiers and long numeric references from customer text.
pub fn identifiers(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    // Newest first: the question ends with the latest message, which must survive the cap.
    for raw in text.split_whitespace().rev() {
        let token = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
        if token.is_empty()
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            continue;
        }
        let digits = token.bytes().filter(u8::is_ascii_digit).count();
        let numeric_reference = token.bytes().all(|b| b.is_ascii_digit()) && digits >= 5;
        let code = token.as_bytes()[0].is_ascii_alphabetic() && digits >= 2;
        if (numeric_reference || code) && !found.iter().any(|existing| existing == token) {
            found.push(token.to_owned());
            if found.len() == 10 {
                break;
            }
        }
    }
    found.reverse();
    found
}

/// Fuse ranked result lists with RRF (k = 60); ties are ordered by UUID.
pub fn reciprocal_rank_fusion(lists: &[&[Uuid]]) -> Vec<(Uuid, f64)> {
    let mut scores = HashMap::<Uuid, f64>::new();
    for list in lists {
        for (index, id) in list.iter().enumerate() {
            *scores.entry(*id).or_default() += 1.0 / (60.0 + (index + 1) as f64);
        }
    }
    let mut ranked: Vec<_> = scores.into_iter().collect();
    ranked.sort_by(|(left_id, left_score), (right_id, right_score)| {
        right_score
            .total_cmp(left_score)
            .then_with(|| left_id.cmp(right_id))
    });
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_supported_identifiers_and_deduplicates() {
        assert_eq!(
            identifiers(
                "#5583920 E4042, ERR-4042 SKU_12 CFO-TENT-22 2024 100 24/7 10am 2nd v2 $19.99"
            ),
            ["5583920", "E4042", "ERR-4042", "SKU_12", "CFO-TENT-22"]
        );
        assert_eq!(identifiers("E4042! E4042? 12345."), ["E4042", "12345"]);
        assert!(identifiers("2024 100 24/7 10am 2nd v2 $19.99").is_empty());
    }

    #[test]
    fn identifier_extraction_is_capped_at_ten() {
        let text = (10000..10020)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let found = identifiers(&text);
        assert_eq!(found.len(), 10);
        assert_eq!(found.first().map(String::as_str), Some("10010"));
        assert_eq!(found.last().map(String::as_str), Some("10019"));
    }

    #[test]
    fn reciprocal_rank_fusion_uses_rank_and_stable_ties() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let fused = reciprocal_rank_fusion(&[&[a, b], &[b, c]]);
        assert_eq!(fused[0].0, b);
        assert_eq!(fused[1].0, a);
        assert_eq!(fused[2].0, c);
        assert_eq!(fused[0].1, 1.0 / 62.0 + 1.0 / 61.0);
        assert_eq!(reciprocal_rank_fusion(&[&[c, a], &[a, c]])[0].0, a);
    }
}
