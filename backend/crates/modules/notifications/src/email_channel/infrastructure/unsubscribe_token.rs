//! Stateless, rotating HMAC tokens for email unsubscription.

use std::fmt;
use std::sync::OnceLock;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, KeyInit, Mac};
use rand::Rng;
use sha2::Sha256;
use uuid::Uuid;

use crate::email_channel::domain::{kind::EmailKind, unsubscribe::UnsubscribeClaims};

type HmacSha256 = Hmac<Sha256>;
const VERSION: &str = "v1";
const MAX_TOKEN_BYTES: usize = 512;
// `v1.` + base64url(max payload) + `.` + key id + `.` + base64url(HMAC-SHA256).
// The longest fixed email-kind payload is 63 bytes => 84 bytes base64url; HMAC is 43.
const MAX_KEY_ID_BYTES: usize = MAX_TOKEN_BYTES - (3 + 84 + 1 + 1 + 43);
const UUID_BYTES: usize = 16;
const EXPIRY_BYTES: usize = 8;

struct Key {
    id: String,
    mac: HmacSha256,
}

/// Signing and verification keys, ordered with the signing key first.
pub struct TokenKeys {
    keys: Vec<Key>,
}

impl TokenKeys {
    /// Builds a key set from `(key_id, secret)` pairs; the first pair signs tokens.
    pub fn new(keys: &[(String, String)]) -> Result<Self, TokenError> {
        if keys.is_empty() {
            return Err(TokenError::EmptyKeyList);
        }

        let mut parsed = Vec::with_capacity(keys.len());
        for (id, secret) in keys {
            if !is_valid_key_id(id) {
                return Err(TokenError::InvalidKeyId);
            }
            let mac =
                HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| TokenError::Invalid)?;
            parsed.push(Key {
                id: id.clone(),
                mac,
            });
        }

        Ok(Self { keys: parsed })
    }
}

/// Uses configured signing keys, or creates a process-local signing key when SMTP is absent.
/// The boolean reports whether unsubscribe links are ephemeral so the caller can warn once.
pub fn configured_or_ephemeral(
    configured: &[(String, String)],
) -> Result<(TokenKeys, bool), TokenError> {
    if !configured.is_empty() {
        return TokenKeys::new(configured).map(|keys| (keys, false));
    }
    static EPHEMERAL_SECRET: OnceLock<String> = OnceLock::new();
    let secret = EPHEMERAL_SECRET.get_or_init(|| {
        let mut bytes = [0_u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        hex::encode(bytes)
    });
    let key = ("ephemeral".to_owned(), secret.clone());
    TokenKeys::new(&[key]).map(|keys| (keys, true))
}

impl fmt::Debug for TokenKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenKeys")
            .field(
                "key_ids",
                &self.keys.iter().map(|key| &key.id).collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// A construction or verification failure. Verification deliberately exposes only `Invalid`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TokenError {
    /// No signing or verification key was configured.
    EmptyKeyList,
    /// A configured key id contains characters outside the token-safe alphabet.
    InvalidKeyId,
    /// The token could not be authenticated or its claims were invalid.
    Invalid,
}

impl fmt::Display for TokenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyKeyList => formatter.write_str("unsubscribe token key list is empty"),
            Self::InvalidKeyId => formatter.write_str("unsubscribe token key id is invalid"),
            Self::Invalid => formatter.write_str("unsubscribe token is invalid"),
        }
    }
}

impl std::error::Error for TokenError {}

fn is_valid_key_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_KEY_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn encode_claims(claims: &UnsubscribeClaims) -> Vec<u8> {
    let kind = claims.kind.as_str().as_bytes();
    let mut payload = Vec::with_capacity(UUID_BYTES * 2 + 1 + kind.len() + EXPIRY_BYTES);
    payload.extend_from_slice(claims.tenant_id.as_bytes());
    payload.extend_from_slice(claims.membership_id.as_bytes());
    // Supported email kind names are short and fixed by the domain enum.
    payload.push(kind.len() as u8);
    payload.extend_from_slice(kind);
    payload.extend_from_slice(&claims.expires_at.timestamp().to_be_bytes());
    payload
}

fn decode_claims(payload: &[u8]) -> Result<UnsubscribeClaims, TokenError> {
    let fixed_prefix = UUID_BYTES * 2 + 1;
    if payload.len() < fixed_prefix + EXPIRY_BYTES {
        return Err(TokenError::Invalid);
    }

    let tenant_id = Uuid::from_slice(&payload[..UUID_BYTES]).map_err(|_| TokenError::Invalid)?;
    let membership_id =
        Uuid::from_slice(&payload[UUID_BYTES..UUID_BYTES * 2]).map_err(|_| TokenError::Invalid)?;
    let kind_len = usize::from(payload[UUID_BYTES * 2]);
    let kind_start = fixed_prefix;
    let kind_end = kind_start
        .checked_add(kind_len)
        .ok_or(TokenError::Invalid)?;
    let expected_len = kind_end
        .checked_add(EXPIRY_BYTES)
        .ok_or(TokenError::Invalid)?;
    if kind_len == 0 || payload.len() != expected_len {
        return Err(TokenError::Invalid);
    }

    let kind_str =
        std::str::from_utf8(&payload[kind_start..kind_end]).map_err(|_| TokenError::Invalid)?;
    let kind = EmailKind::parse(kind_str).ok_or(TokenError::Invalid)?;
    let expires_at_seconds: [u8; EXPIRY_BYTES] = payload[kind_end..]
        .try_into()
        .map_err(|_| TokenError::Invalid)?;
    let expires_at = DateTime::<Utc>::from_timestamp(i64::from_be_bytes(expires_at_seconds), 0)
        .ok_or(TokenError::Invalid)?;

    Ok(UnsubscribeClaims {
        tenant_id,
        membership_id,
        kind,
        expires_at,
    })
}

/// Signs claims with the first configured key.
pub fn sign(keys: &TokenKeys, claims: &UnsubscribeClaims) -> String {
    let key = &keys.keys[0];
    let payload = URL_SAFE_NO_PAD.encode(encode_claims(claims));
    let signed = format!("{VERSION}.{payload}.{}", key.id);
    let mut mac = key.mac.clone();
    mac.update(signed.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{signed}.{signature}")
}

/// Verifies a token against all configured key ids and returns its authenticated claims.
pub fn verify(
    keys: &TokenKeys,
    token: &str,
    now: DateTime<Utc>,
) -> Result<UnsubscribeClaims, TokenError> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(TokenError::Invalid);
    }

    let mut segments = token.split('.');
    let version = segments.next().ok_or(TokenError::Invalid)?;
    let payload_segment = segments.next().ok_or(TokenError::Invalid)?;
    let key_id = segments.next().ok_or(TokenError::Invalid)?;
    let signature_segment = segments.next().ok_or(TokenError::Invalid)?;
    if segments.next().is_some() || version != VERSION || !is_valid_key_id(key_id) {
        return Err(TokenError::Invalid);
    }

    let key = keys
        .keys
        .iter()
        .find(|key| key.id == key_id)
        .ok_or(TokenError::Invalid)?;
    let signature = URL_SAFE_NO_PAD
        .decode(signature_segment)
        .map_err(|_| TokenError::Invalid)?;
    let signed = format!("{VERSION}.{payload_segment}.{key_id}");
    let mut mac = key.mac.clone();
    mac.update(signed.as_bytes());
    mac.verify_slice(&signature)
        .map_err(|_| TokenError::Invalid)?;

    let payload = URL_SAFE_NO_PAD
        .decode(payload_segment)
        .map_err(|_| TokenError::Invalid)?;
    let claims = decode_claims(&payload)?;
    if claims.is_expired(now) {
        return Err(TokenError::Invalid);
    }
    Ok(claims)
}

/// Creates claims expiring after the requested number of days.
pub fn claims_for(
    tenant_id: Uuid,
    membership_id: Uuid,
    kind: EmailKind,
    now: DateTime<Utc>,
    ttl_days: u32,
) -> UnsubscribeClaims {
    let ttl = Duration::days(i64::from(ttl_days));
    let expires_at = now
        .checked_add_signed(ttl)
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    UnsubscribeClaims {
        tenant_id,
        membership_id,
        kind,
        expires_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(id, secret)| ((*id).to_owned(), (*secret).to_owned()))
            .collect()
    }

    fn keys(values: &[(&str, &str)]) -> TokenKeys {
        TokenKeys::new(&pairs(values)).expect("test key list is valid")
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap()
    }

    fn claims(kind: EmailKind) -> UnsubscribeClaims {
        claims_for(
            Uuid::from_u128(0x1234),
            Uuid::from_u128(0x5678),
            kind,
            now(),
            30,
        )
    }

    #[test]
    fn round_trips_every_kind_and_verifies_across_rotation_order() {
        let signer = keys(&[("k2", "secret-two"), ("k1", "secret-one")]);
        let verify_old_first = keys(&[("k1", "secret-one"), ("k2", "secret-two")]);
        let verify_new_first = keys(&[("k2", "secret-two"), ("k1", "secret-one")]);

        for kind in EmailKind::ALL {
            let expected = claims(kind);
            let token = sign(&signer, &expected);
            assert_eq!(
                verify(&verify_old_first, &token, now()),
                Ok(expected.clone())
            );
            assert_eq!(verify(&verify_new_first, &token, now()), Ok(expected));
        }
    }

    #[test]
    fn removed_signing_key_is_rejected() {
        let token = sign(
            &keys(&[("k2", "secret-two")]),
            &claims(EmailKind::EscalationNew),
        );
        assert_eq!(
            verify(&keys(&[("k1", "secret-one")]), &token, now()),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn process_local_ephemeral_key_is_stable_across_calls() {
        let (signer, ephemeral) = configured_or_ephemeral(&[]).expect("ephemeral key is valid");
        let (verifier, still_ephemeral) =
            configured_or_ephemeral(&[]).expect("ephemeral key is valid");
        assert!(ephemeral && still_ephemeral);
        let expected = claims(EmailKind::EscalationNew);
        let token = sign(&signer, &expected);
        assert_eq!(verify(&verifier, &token, now()), Ok(expected));
    }

    #[test]
    fn altering_each_token_segment_invalidates_it() {
        let keys = keys(&[("k1", "secret-one")]);
        let token = sign(&keys, &claims(EmailKind::EscalationNew));
        let segments: Vec<&str> = token.split('.').collect();
        assert_eq!(segments.len(), 4);

        for index in 0..4 {
            let mut altered = segments
                .iter()
                .map(|segment| (*segment).to_owned())
                .collect::<Vec<_>>();
            match index {
                0 => altered[index] = "v2".to_owned(),
                1 => altered[index].push('A'),
                2 => altered[index].push('x'),
                _ => altered[index].push('A'),
            }
            assert_eq!(
                verify(&keys, &altered.join("."), now()),
                Err(TokenError::Invalid),
                "segment {index} must be authenticated"
            );
        }
    }

    #[test]
    fn payload_from_another_valid_token_fails_authentication() {
        let keys = keys(&[("k1", "secret-one")]);
        let first = sign(&keys, &claims(EmailKind::EscalationNew));
        let second = sign(&keys, &claims(EmailKind::ToolApprovalRequired));
        let mut first_segments = first.split('.').map(str::to_owned).collect::<Vec<_>>();
        let second_payload = second.split('.').nth(1).expect("token has payload");
        first_segments[1] = second_payload.to_owned();
        assert_eq!(
            verify(&keys, &first_segments.join("."), now()),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn wrong_secret_and_unknown_key_id_are_rejected() {
        let token = sign(
            &keys(&[("k1", "secret-one")]),
            &claims(EmailKind::EscalationNew),
        );
        assert_eq!(
            verify(&keys(&[("k1", "wrong-secret")]), &token, now()),
            Err(TokenError::Invalid)
        );
        assert_eq!(
            verify(&keys(&[("k2", "secret-one")]), &token, now()),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn expiry_is_inclusive_and_one_second_before_is_valid() {
        let keys = keys(&[("k1", "secret-one")]);
        let mut claims = claims(EmailKind::EscalationNew);
        claims.expires_at = now();
        let token = sign(&keys, &claims);
        assert!(verify(&keys, &token, now() - Duration::seconds(1)).is_ok());
        assert_eq!(verify(&keys, &token, now()), Err(TokenError::Invalid));
        assert_eq!(
            verify(&keys, &token, now() + Duration::seconds(1)),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn malformed_tokens_are_rejected_without_panicking() {
        let keys = keys(&[("k1", "secret-one")]);
        let oversized = "x".repeat(513);
        for token in ["", "....", oversized.as_str(), "non-ASCII-é", "."] {
            assert_eq!(verify(&keys, token, now()), Err(TokenError::Invalid));
        }
        assert_eq!(
            verify(&keys, "v2.AA.k1.AA", now()),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn key_ids_are_validated_and_debug_redacts_secrets() {
        assert!(matches!(TokenKeys::new(&[]), Err(TokenError::EmptyKeyList)));
        assert!(matches!(
            TokenKeys::new(&pairs(&[("bad.id", "super-secret")])),
            Err(TokenError::InvalidKeyId)
        ));

        let longest_id = "k".repeat(MAX_KEY_ID_BYTES);
        let longest =
            TokenKeys::new(&pairs(&[(&longest_id, "secret")])).expect("maximum id is accepted");
        let token = sign(&longest, &claims(EmailKind::ToolApprovalRequired));
        assert!(token.len() <= MAX_TOKEN_BYTES);
        assert!(verify(&longest, &token, now()).is_ok());
        let rejected_id = "k".repeat(MAX_KEY_ID_BYTES + 1);
        assert!(matches!(
            TokenKeys::new(&pairs(&[(&rejected_id, "secret")])),
            Err(TokenError::InvalidKeyId)
        ));

        let keys = keys(&[("k1", "unique-secret-value")]);
        let debug = format!("{keys:?}");
        assert!(debug.contains("k1"));
        assert!(!debug.contains("unique-secret-value"));
    }

    #[test]
    fn claims_for_uses_the_requested_ttl() {
        let claims = claims_for(
            Uuid::nil(),
            Uuid::from_u128(1),
            EmailKind::ConversationAssigned,
            now(),
            7,
        );
        assert_eq!(claims.expires_at, now() + Duration::days(7));
    }

    #[test]
    fn empty_configuration_builds_a_working_ephemeral_key() {
        let (keys, ephemeral) = configured_or_ephemeral(&[]).expect("ephemeral key is valid");
        assert!(ephemeral);
        let claims = claims(EmailKind::EscalationNew);
        let token = sign(&keys, &claims);
        assert_eq!(verify(&keys, &token, now()), Ok(claims));
        assert!(format!("{keys:?}").contains("ephemeral"));
    }
}
