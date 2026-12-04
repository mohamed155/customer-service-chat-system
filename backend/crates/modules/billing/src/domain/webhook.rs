//! Paddle signature verification and a deliberately small, privacy-preserving event projection.

use crate::domain::provider_identifier::is_valid_provider_identifier;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedEvent {
    pub event_id: String,
    pub event_type: String,
    pub occurred_at: DateTime<Utc>,
    pub subscription_id: Option<String>,
    pub transaction_id: Option<String>,
    pub customer_id: Option<String>,
    pub price_ids: Vec<String>,
    pub subscription_status: Option<String>,
    pub currency_code: Option<String>,
    pub total_amount_cents: Option<i64>,
    pub tax_amount_cents: Option<i64>,
    pub period_starts_at: Option<DateTime<Utc>>,
    pub period_ends_at: Option<DateTime<Utc>>,
    /// `None` means Paddle omitted `scheduled_change`; `Some(None)` is an explicit null or
    /// another scheduled action; `Some(Some(_))` is a scheduled cancellation.
    pub scheduled_cancel_at: Option<Option<DateTime<Utc>>>,
    pub known: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    #[error("invalid webhook")]
    Invalid,
}

pub fn verify_signature(
    secret: &[u8],
    signature_header: &str,
    raw_body: &[u8],
    now: DateTime<Utc>,
    tolerance: Duration,
) -> Result<(), WebhookError> {
    if signature_header.len() > 4096 || secret.is_empty() || tolerance <= Duration::zero() {
        return Err(WebhookError::Invalid);
    }
    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in signature_header.split(';').flat_map(|s| s.split(',')) {
        let Some((key, value)) = part.trim().split_once('=') else {
            continue;
        };
        match key.trim() {
            "ts" if timestamp.is_none() => timestamp = value.trim().parse::<i64>().ok(),
            "h1" if signatures.len() < 8 => signatures.push(value.trim()),
            _ => {}
        }
    }
    let ts = timestamp.ok_or(WebhookError::Invalid)?;
    let signed_at = DateTime::from_timestamp(ts, 0).ok_or(WebhookError::Invalid)?;
    if (now - signed_at).abs() > tolerance {
        return Err(WebhookError::Invalid);
    }

    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| WebhookError::Invalid)?;
    mac.update(ts.to_string().as_bytes());
    mac.update(b":");
    mac.update(raw_body);
    if signatures.iter().any(|value| {
        hex::decode(value)
            .ok()
            .is_some_and(|provided| mac.clone().verify_slice(&provided).is_ok())
    }) {
        Ok(())
    } else {
        Err(WebhookError::Invalid)
    }
}

/// Keeps only identifiers and billing state needed by the worker. The customer name, email,
/// address, custom_data and the rest of the provider payload are never retained.
pub fn normalize(raw: &[u8]) -> Result<NormalizedEvent, WebhookError> {
    if raw.is_empty() || raw.len() > 256 * 1024 {
        return Err(WebhookError::Invalid);
    }
    let value: serde_json::Value =
        serde_json::from_slice(raw).map_err(|_| WebhookError::Invalid)?;
    let event_id = provider_identifier(value.get("event_id").and_then(|v| v.as_str()), 100)?;
    let event_type = bounded(value.get("event_type").and_then(|v| v.as_str()), 100)?;
    let occurred_at = value
        .get("occurred_at")
        .and_then(|v| v.as_str())
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|v| v.with_timezone(&Utc))
        .ok_or(WebhookError::Invalid)?;
    let data_value = value.get("data").ok_or(WebhookError::Invalid)?;
    let data = data_value.as_object().ok_or(WebhookError::Invalid)?;
    let pick = |key: &str| -> Result<Option<String>, WebhookError> {
        data.get(key)
            .and_then(|v| v.as_str())
            .map(|v| provider_identifier(Some(v), 255))
            .transpose()
    };
    let subscription_id = if event_type.starts_with("subscription.") {
        pick("id")?
    } else {
        pick("subscription_id")?
    };
    let transaction_id = if event_type.starts_with("transaction.") {
        pick("id")?
    } else {
        pick("transaction_id")?
    };
    let customer_id = pick("customer_id")?;
    let subscription_status = data
        .get("status")
        .and_then(|v| v.as_str())
        .map(|v| bounded(Some(v), 40))
        .transpose()?;
    let currency_code = data
        .get("currency_code")
        .and_then(|v| v.as_str())
        .map(|v| bounded(Some(v), 3))
        .transpose()?;
    let total_amount_cents = amount(data_value.pointer("/details/totals/grand_total"))?;
    let tax_amount_cents = amount(data_value.pointer("/details/totals/grand_total_tax"))?;
    let period_starts_at = timestamp(data_value.pointer("/current_billing_period/starts_at"))?;
    let period_ends_at = timestamp(data_value.pointer("/current_billing_period/ends_at"))?;
    let scheduled_cancel_at = match data.get("scheduled_change") {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::Object(change)) => {
            let action = change.get("action").and_then(serde_json::Value::as_str);
            if action == Some("cancel") {
                Some(Some(
                    timestamp(change.get("effective_at"))?.ok_or(WebhookError::Invalid)?,
                ))
            } else {
                Some(None)
            }
        }
        Some(_) => return Err(WebhookError::Invalid),
    };
    let items = data.get("items").and_then(|v| v.as_array());
    if items.is_some_and(|items| items.len() > 100) {
        return Err(WebhookError::Invalid);
    }
    let mut price_ids = Vec::new();
    if let Some(items) = items {
        for item in items {
            if let Some(id) = item.pointer("/price/id").and_then(|v| v.as_str()) {
                let id = provider_identifier(Some(id), 255)?;
                if !price_ids.contains(&id) {
                    price_ids.push(id);
                }
            }
        }
    }
    let known = matches!(
        event_type.as_str(),
        "subscription.created"
            | "subscription.updated"
            | "subscription.activated"
            | "subscription.past_due"
            | "subscription.paused"
            | "subscription.resumed"
            | "subscription.trialing"
            | "subscription.canceled"
            | "transaction.completed"
            | "transaction.payment_failed"
            | "transaction.canceled"
    );
    Ok(NormalizedEvent {
        event_id,
        event_type,
        occurred_at,
        subscription_id,
        transaction_id,
        customer_id,
        price_ids,
        subscription_status,
        currency_code,
        total_amount_cents,
        tax_amount_cents,
        period_starts_at,
        period_ends_at,
        scheduled_cancel_at,
        known,
    })
}

fn bounded(value: Option<&str>, max: usize) -> Result<String, WebhookError> {
    let value = value.ok_or(WebhookError::Invalid)?;
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(WebhookError::Invalid);
    }
    Ok(value.to_owned())
}

fn provider_identifier(value: Option<&str>, max: usize) -> Result<String, WebhookError> {
    let value = bounded(value, max)?;
    if !is_valid_provider_identifier(&value) {
        return Err(WebhookError::Invalid);
    }
    Ok(value)
}

fn amount(value: Option<&serde_json::Value>) -> Result<Option<i64>, WebhookError> {
    match value {
        None => Ok(None),
        Some(serde_json::Value::String(value)) => {
            let amount = value.parse::<i64>().map_err(|_| WebhookError::Invalid)?;
            (amount >= 0)
                .then_some(Some(amount))
                .ok_or(WebhookError::Invalid)
        }
        Some(serde_json::Value::Number(value)) => {
            let amount = value.as_i64().ok_or(WebhookError::Invalid)?;
            (amount >= 0)
                .then_some(Some(amount))
                .ok_or(WebhookError::Invalid)
        }
        Some(_) => Err(WebhookError::Invalid),
    }
}

fn timestamp(value: Option<&serde_json::Value>) -> Result<Option<DateTime<Utc>>, WebhookError> {
    value
        .and_then(|v| v.as_str())
        .map(|s| {
            DateTime::parse_from_rfc3339(s)
                .map(|d| d.with_timezone(&Utc))
                .map_err(|_| WebhookError::Invalid)
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn header(secret: &[u8], ts: i64, body: &[u8], other: bool) -> String {
        let mut mac = HmacSha256::new_from_slice(secret).unwrap();
        mac.update(ts.to_string().as_bytes());
        mac.update(b":");
        mac.update(body);
        let valid = hex::encode(mac.finalize().into_bytes());
        if other {
            format!("ts={ts};h1={};h1={valid}", "00".repeat(32))
        } else {
            format!("ts={ts};h1={valid}")
        }
    }

    #[test]
    fn signature_accepts_any_matching_h1_and_rejects_bad_or_stale_signatures() {
        let now = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
        let body = br#"{"event_id":"evt_1"}"#;
        assert!(verify_signature(
            b"secret",
            &header(b"secret", now.timestamp(), body, true),
            body,
            now,
            Duration::minutes(5)
        )
        .is_ok());
        assert!(verify_signature(
            b"secret",
            &header(b"secret", now.timestamp() - 301, body, false),
            body,
            now,
            Duration::minutes(5)
        )
        .is_err());
        assert!(
            verify_signature(b"secret", "ts=1;h1=00", body, now, Duration::minutes(5)).is_err()
        );
    }

    #[test]
    fn normalization_keeps_only_bounded_billing_fields_and_marks_unknown_events_ignored() {
        let body = br#"{"event_id":"evt_1","event_type":"subscription.created","occurred_at":"2026-12-01T12:00:00Z","data":{"id":"sub_1","customer_id":"ctm_1","status":"active","items":[{"price":{"id":"pri_1"}}],"custom_data":{"tenant_id":"leak"},"email":"private@example.test"}}"#;
        let event = normalize(body).unwrap();
        assert_eq!(event.subscription_id.as_deref(), Some("sub_1"));
        assert_eq!(event.price_ids, ["pri_1"]);
        assert!(event.known);
        assert!(!format!("{event:?}").contains("private@example.test"));
        assert!(!format!("{event:?}").contains("leak"));

        let unknown = br#"{"event_id":"evt_2","event_type":"customer.updated","occurred_at":"2026-12-01T12:00:00Z","data":{"id":"ctm_2"}}"#;
        assert!(!normalize(unknown).unwrap().known);
    }

    #[test]
    fn normalization_distinguishes_scheduled_cancel_null_and_absent() {
        let base = |scheduled_change: Option<&str>| {
            let change = scheduled_change
                .map(|value| format!(",\"scheduled_change\":{value}"))
                .unwrap_or_default();
            format!(
                r#"{{"event_id":"evt_sched","event_type":"subscription.updated","occurred_at":"2026-12-01T12:00:00Z","data":{{"id":"sub_1","status":"active"{change}}}}}"#
            )
        };
        let scheduled = normalize(
            base(Some(
                r#"{"action":"cancel","effective_at":"2027-01-01T00:00:00Z"}"#,
            ))
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            scheduled.scheduled_cancel_at,
            Some(Some(
                DateTime::parse_from_rfc3339("2027-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc)
            ))
        );
        assert_eq!(
            normalize(base(Some("null")).as_bytes())
                .unwrap()
                .scheduled_cancel_at,
            Some(None)
        );
        assert_eq!(
            normalize(base(None).as_bytes())
                .unwrap()
                .scheduled_cancel_at,
            None
        );
    }

    #[test]
    fn normalization_uses_grand_total_tax_for_ordinary_and_credited_transactions() {
        let ordinary = br#"{"event_id":"evt_ordinary","event_type":"transaction.completed","occurred_at":"2026-12-01T12:00:00Z","data":{"id":"txn_ordinary","currency_code":"USD","details":{"totals":{"grand_total":"1200","grand_total_tax":"100","tax":"100"}}}}"#;
        let event = normalize(ordinary).unwrap();
        assert_eq!(event.total_amount_cents, Some(1200));
        assert_eq!(event.tax_amount_cents, Some(100));

        let credited = br#"{"event_id":"evt_credited","event_type":"transaction.completed","occurred_at":"2026-12-01T12:00:00Z","data":{"id":"txn_credited","currency_code":"USD","details":{"totals":{"grand_total":"0","grand_total_tax":"0","tax":"125"}}}}"#;
        let event = normalize(credited).unwrap();
        assert_eq!(event.total_amount_cents, Some(0));
        assert_eq!(event.tax_amount_cents, Some(0));
    }

    #[test]
    fn rejects_negative_amounts_but_accepts_zero_and_positive_values() {
        for value in [serde_json::json!("-1"), serde_json::json!(-1)] {
            assert!(amount(Some(&value)).is_err());
        }
        for value in [
            serde_json::json!("0"),
            serde_json::json!(0),
            serde_json::json!("12"),
            serde_json::json!(12),
        ] {
            assert!(amount(Some(&value)).unwrap().is_some());
        }
    }

    #[test]
    fn rejects_overlong_provider_identifiers_and_bad_json() {
        let too_long = format!(
            r#"{{"event_id":"{}","event_type":"subscription.updated","occurred_at":"2026-12-01T12:00:00Z","data":{{}}}}"#,
            "x".repeat(101)
        );
        assert!(normalize(too_long.as_bytes()).is_err());
        assert!(normalize(b"not json").is_err());
    }

    #[test]
    fn rejects_provider_identifiers_that_could_escape_a_url_path_segment() {
        for (event_type, data) in [
            (
                "subscription.updated",
                r#"{"id":"sub/other","status":"active"}"#,
            ),
            ("transaction.completed", r#"{"id":"txn?other"}"#),
            (
                "subscription.updated",
                r#"{"id":"sub_1","status":"active","items":[{"price":{"id":"pri#other"}}]}"#,
            ),
        ] {
            let raw = format!(
                r#"{{"event_id":"evt_1","event_type":"{event_type}","occurred_at":"2026-12-01T12:00:00Z","data":{data}}}"#
            );
            assert!(normalize(raw.as_bytes()).is_err(), "{raw}");
        }
    }
}
