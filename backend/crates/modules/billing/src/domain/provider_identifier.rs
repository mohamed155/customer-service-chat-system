/// Paddle identifiers are used as single path segments in API requests.
pub fn is_valid_provider_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_ascii_identifier_characters() {
        for value in ["pri_01Ab9", "A", "0"] {
            assert!(is_valid_provider_identifier(value), "{value}");
        }
        for value in [
            "",
            "../prices/pri_1",
            "pri/1",
            "pri?1",
            "pri#1",
            "pri-1",
            "prï_1",
        ] {
            assert!(!is_valid_provider_identifier(value), "{value}");
        }
        assert!(!is_valid_provider_identifier(&"a".repeat(256)));
    }
}
