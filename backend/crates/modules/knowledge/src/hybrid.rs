//! Pure helpers for hybrid knowledge retrieval.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

/// Jaccard similarity at or above this value counts as a near-duplicate.
pub const NEAR_DUPLICATE_JACCARD_THRESHOLD: f64 = 0.9;

/// Cached text features used while selecting a diverse result set.
#[derive(Debug)]
pub struct PassageFeatures {
    words: Vec<String>,
    digit_tokens: Vec<String>,
    shingles: HashSet<String>,
}

impl PassageFeatures {
    pub fn new(text: &str) -> Self {
        let words: Vec<String> = text
            .split(|character: char| !character.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(|word| word.chars().flat_map(char::to_lowercase).collect())
            .collect();
        let digit_tokens = text
            .split(|character: char| {
                !character.is_alphanumeric() && !matches!(character, '-' | '_')
            })
            .filter(|token| token.chars().any(char::is_numeric))
            .map(|token| token.chars().flat_map(char::to_lowercase).collect())
            .collect();
        let shingles = words
            .windows(3)
            .map(|window| format!("{}\0{}\0{}", window[0], window[1], window[2]))
            .collect();
        Self {
            words,
            digit_tokens,
            shingles,
        }
    }

    /// Compares word 3-shingle Jaccard similarity after guarding number-bearing tokens.
    /// Passages shorter than three words require identical normalized words; empty passages
    /// never count as duplicates. Number-bearing tokens are ordered and retain `-` and `_`.
    pub fn is_near_duplicate(&self, other: &Self) -> bool {
        if self.words.is_empty()
            || other.words.is_empty()
            || self.digit_tokens != other.digit_tokens
        {
            return false;
        }
        if self.words.len() < 3 || other.words.len() < 3 {
            return self.words == other.words;
        }
        let intersection = self.shingles.intersection(&other.shingles).count();
        let union = self.shingles.len() + other.shingles.len() - intersection;
        union > 0 && intersection as f64 / union as f64 >= NEAR_DUPLICATE_JACCARD_THRESHOLD
    }
}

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
    fn near_duplicates_ignore_case_punctuation_whitespace_and_trivial_edits() {
        let base = PassageFeatures::new(
            "Copper Finch handles customer support through a friendly, reliable service team. This long passage explains how customers can contact support, receive clear updates, and resolve common account questions with practical guidance.",
        );
        let edited = PassageFeatures::new(
            "COPPER finch handles customer support through a friendly reliable service team! This long passage explains how customers can contact support, receive clear updates, and resolve common account questions with practical guidance today.",
        );
        assert!(base.is_near_duplicate(&edited));
    }

    /// `count` distinct words without digits, so a passage is long enough that changing one or two
    /// of them leaves it above the Jaccard threshold.
    fn filler(prefix: &str, count: u8) -> String {
        (0..count)
            .map(|i| {
                let (high, low) = (char::from(b'a' + i / 26), char::from(b'a' + i % 26));
                format!("{prefix}{high}{low}")
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn near_duplicates(left: &str, right: &str) -> bool {
        PassageFeatures::new(left).is_near_duplicate(&PassageFeatures::new(right))
    }

    #[test]
    fn distinct_numbers_prices_and_identifiers_are_not_duplicates() {
        let (head, tail) = (filler("head", 40), filler("tail", 40));
        let passage = |slot: &str| format!("{head} {slot} {tail}");
        // Control: an ordinary word in the same slot leaves the passages near-duplicates, so only
        // the number guard can keep the pairs below apart.
        assert!(near_duplicates(&passage("monday"), &passage("friday")));
        for (left, right) in [
            ("2024", "2025"),
            ("$19.99", "$29.99"),
            ("ERR-4042", "SKU-4042"),
            ("٢٠٢٤", "٢٠٢٥"),
        ] {
            assert!(
                !near_duplicates(&passage(left), &passage(right)),
                "{left} and {right} must remain distinct"
            );
        }
    }

    #[test]
    fn the_same_numbers_in_another_order_are_not_duplicates() {
        let (head, middle, tail) = (filler("head", 45), filler("mid", 45), filler("tail", 45));
        let passage =
            |first: &str, second: &str| format!("{head} {first} {middle} {second} {tail}");
        assert!(near_duplicates(
            &passage("monday", "friday"),
            &passage("friday", "monday")
        ));
        assert!(!near_duplicates(&passage("12", "34"), &passage("34", "12")));
    }

    #[test]
    fn overlapping_chunks_with_new_facts_are_not_duplicates() {
        let letters = |index: usize| {
            format!(
                "{}{}",
                (b'a' + (index / 26) as u8) as char,
                (b'a' + (index % 26) as u8) as char
            )
        };
        let shared = (0..34)
            .map(|index| format!("sharedterm{}", letters(index)))
            .collect::<Vec<_>>()
            .join(" ");
        let left = PassageFeatures::new(&format!(
            "{} {}",
            (0..34)
                .map(|i| format!("priorword{}", letters(i)))
                .collect::<Vec<_>>()
                .join(" "),
            shared
        ));
        let right = PassageFeatures::new(&format!(
            "{} newly introduced facts explain the updated policy and customer options",
            shared
        ));
        assert!(!left.is_near_duplicate(&right));
    }

    #[test]
    fn arabic_text_is_supported() {
        let arabic = PassageFeatures::new("تقدم الشركة خدمة دعم موثوقة للعملاء يوميا");
        let same = PassageFeatures::new("تقدم الشركة خدمة دعم موثوقة للعملاء يوميا!");
        assert!(arabic.is_near_duplicate(&same));
    }

    #[test]
    fn short_and_empty_passages_follow_exact_word_rules() {
        assert!(
            PassageFeatures::new("Hi, THERE!").is_near_duplicate(&PassageFeatures::new("hi there"))
        );
        assert!(
            !PassageFeatures::new("hi there").is_near_duplicate(&PassageFeatures::new("hi friend"))
        );
        assert!(!PassageFeatures::new("").is_near_duplicate(&PassageFeatures::new("")));
        assert!(!PassageFeatures::new("").is_near_duplicate(&PassageFeatures::new(" ")));
    }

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
