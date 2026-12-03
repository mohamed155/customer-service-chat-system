use std::sync::Arc;

use async_trait::async_trait;
use resilience::{Guard, Hub, Policy};
use serde::{de::DeserializeOwned, Deserialize};

use crate::application::{
    PaddleCheckout, PaddleLink, PaddlePreview, PaddlePrice, PaddleProvider, PaddleSubscription,
    ProrationMode, ProviderError,
};

const PADDLE_GUARD: &str = "paddle:api";

#[derive(Clone)]
pub struct PaddleApi {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    guard: Arc<Guard>,
}

impl PaddleApi {
    pub fn new(
        client: reqwest::Client,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        hub: &Hub,
    ) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            guard: hub.guard(
                PADDLE_GUARD,
                Policy {
                    max_concurrent: 8,
                    ..Policy::default()
                },
            ),
        }
    }

    async fn request_json<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, ProviderError> {
        let mut permit = self
            .guard
            .acquire()
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        let response = request.send().await.map_err(|error| {
            if error.is_connect() || error.is_timeout() {
                permit.failure();
                ProviderError::Request
            } else {
                permit.success();
                ProviderError::Request
            }
        })?;
        if !response.status().is_success() {
            let status = response.status();
            tracing::warn!(
                status = status.as_u16(),
                "Paddle request returned a non-success status"
            );
            if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                permit.failure();
            } else {
                permit.success();
            }
            return Err(ProviderError::HttpStatus(status.as_u16()));
        }
        let result = response
            .json::<T>()
            .await
            .map_err(|_| ProviderError::InvalidResponse);
        match result {
            Ok(value) => {
                permit.success();
                Ok(value)
            }
            Err(error) => {
                permit.failure();
                Err(error)
            }
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ProviderError> {
        self.request_json(
            self.client
                .get(format!("{}{path}", self.base_url))
                .bearer_auth(&self.api_key),
        )
        .await
    }

    async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, ProviderError> {
        self.request_json(
            self.client
                .post(format!("{}{path}", self.base_url))
                .bearer_auth(&self.api_key)
                .json(&body),
        )
        .await
    }

    async fn patch<T: DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, ProviderError> {
        self.request_json(
            self.client
                .patch(format!("{}{path}", self.base_url))
                .bearer_auth(&self.api_key)
                .json(&body),
        )
        .await
    }

    pub async fn cancel_immediately(&self, subscription_id: &str) -> Result<(), ProviderError> {
        self.cancel_at_period_end(subscription_id, "immediately")
            .await
            .map(|_| ())
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}
#[derive(Deserialize)]
struct PriceData {
    id: String,
    unit_price: UnitPrice,
    #[serde(deserialize_with = "deserialize_required_nullable")]
    billing_cycle: Option<BillingCycle>,
}

fn deserialize_required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}
#[derive(Deserialize)]
struct UnitPrice {
    amount: String,
    currency_code: String,
}
#[derive(Deserialize)]
struct BillingCycle {
    interval: String,
    frequency: u32,
}
#[derive(Deserialize)]
struct SubscriptionData {
    id: String,
    status: String,
    #[serde(default)]
    items: Vec<SubscriptionItem>,
    next_billed_at: Option<chrono::DateTime<chrono::Utc>>,
    scheduled_change: Option<ScheduledChange>,
}
#[derive(Deserialize)]
struct SubscriptionItem {
    price: SubscriptionPrice,
}
#[derive(Deserialize)]
struct SubscriptionPrice {
    id: String,
}
#[derive(Deserialize)]
struct ScheduledChange {
    action: String,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
}
#[derive(Deserialize)]
struct TransactionData {
    id: String,
    checkout: Option<CheckoutData>,
}
#[derive(Deserialize)]
struct CheckoutData {
    url: Option<String>,
}
#[derive(Deserialize)]
struct PreviewData {
    immediate_transaction: Option<PreviewTransaction>,
}
#[derive(Deserialize)]
struct PreviewTransaction {
    details: PreviewDetails,
}
#[derive(Deserialize)]
struct PreviewDetails {
    totals: PreviewTotals,
}
#[derive(Deserialize)]
struct PreviewTotals {
    total: String,
    currency_code: String,
}
#[derive(Deserialize)]
struct InvoiceData {
    #[serde(alias = "url")]
    invoice_url: Option<String>,
}

#[async_trait]
impl PaddleProvider for PaddleApi {
    async fn get_price(&self, price_id: &str) -> Result<PaddlePrice, ProviderError> {
        let envelope: Envelope<PriceData> = self.get(&format!("/prices/{price_id}")).await?;
        let amount_minor = envelope
            .data
            .unit_price
            .amount
            .parse()
            .map_err(|_| ProviderError::InvalidResponse)?;
        let cycle = envelope
            .data
            .billing_cycle
            .ok_or(ProviderError::NonRecurringPrice)?;
        Ok(PaddlePrice {
            id: envelope.data.id,
            currency_code: envelope.data.unit_price.currency_code,
            amount_minor,
            interval: cycle.interval,
            frequency: cycle.frequency,
        })
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<PaddleSubscription, ProviderError> {
        let envelope: Envelope<SubscriptionData> = self
            .get(&format!("/subscriptions/{subscription_id}"))
            .await?;
        Ok(PaddleSubscription {
            id: envelope.data.id,
            status: envelope.data.status,
            price_ids: envelope
                .data
                .items
                .into_iter()
                .map(|item| item.price.id)
                .collect(),
            next_billed_at: envelope.data.next_billed_at,
            scheduled_cancel_at: envelope.data.scheduled_change.and_then(|change| {
                (change.action == "cancel")
                    .then_some(change.effective_at)
                    .flatten()
            }),
        })
    }

    async fn create_checkout(&self, price_id: &str) -> Result<PaddleCheckout, ProviderError> {
        let envelope: Envelope<TransactionData> = self
            .post(
                "/transactions",
                serde_json::json!({
                    "items": [{ "price_id": price_id, "quantity": 1 }]
                }),
            )
            .await?;
        let url = envelope
            .data
            .checkout
            .and_then(|checkout| checkout.url)
            .ok_or(ProviderError::InvalidResponse)?;
        Ok(PaddleCheckout {
            transaction_id: envelope.data.id,
            url,
        })
    }

    async fn checkout(&self, transaction_id: &str) -> Result<PaddleCheckout, ProviderError> {
        let envelope: Envelope<TransactionData> =
            self.get(&format!("/transactions/{transaction_id}")).await?;
        let url = envelope
            .data
            .checkout
            .and_then(|checkout| checkout.url)
            .ok_or(ProviderError::InvalidResponse)?;
        Ok(PaddleCheckout {
            transaction_id: envelope.data.id,
            url,
        })
    }

    async fn preview_subscription_change(
        &self,
        subscription_id: &str,
        price_id: &str,
        mode: ProrationMode,
    ) -> Result<PaddlePreview, ProviderError> {
        let envelope: Envelope<PreviewData> = self
            .post(
                &format!("/subscriptions/{subscription_id}/preview"),
                serde_json::json!({
                    "items": [{ "price_id": price_id, "quantity": 1 }],
                    "proration_billing_mode": mode.as_paddle_value()
                }),
            )
            .await?;
        let Some(transaction) = envelope.data.immediate_transaction else {
            return Ok(PaddlePreview {
                amount_due_now_cents: 0,
                currency_code: "USD".into(),
            });
        };
        let total = transaction.details.totals;
        let amount_due_now_cents = parse_major_amount_cents(&total.total)?;
        Ok(PaddlePreview {
            amount_due_now_cents,
            currency_code: total.currency_code,
        })
    }

    async fn change_subscription(
        &self,
        subscription_id: &str,
        price_id: &str,
        mode: ProrationMode,
    ) -> Result<PaddleSubscription, ProviderError> {
        let mut body = serde_json::json!({
            "items": [{ "price_id": price_id, "quantity": 1 }],
            "proration_billing_mode": mode.as_paddle_value()
        });
        if mode == ProrationMode::ProratedImmediately {
            body["on_payment_failure"] = serde_json::json!("prevent_change");
        }
        let envelope: Envelope<SubscriptionData> = self
            .patch(&format!("/subscriptions/{subscription_id}"), body)
            .await?;
        Ok(subscription_from_data(envelope.data))
    }

    async fn cancel_at_period_end(
        &self,
        subscription_id: &str,
        effective_from: &str,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>, ProviderError> {
        let envelope: Envelope<SubscriptionData> = self
            .post(
                &format!("/subscriptions/{subscription_id}/cancel"),
                serde_json::json!({ "effective_from": effective_from }),
            )
            .await?;
        Ok(envelope
            .data
            .scheduled_change
            .and_then(|change| change.effective_at))
    }

    async fn undo_scheduled_cancel(
        &self,
        subscription_id: &str,
    ) -> Result<PaddleSubscription, ProviderError> {
        let envelope: Envelope<SubscriptionData> = self
            .patch(
                &format!("/subscriptions/{subscription_id}"),
                serde_json::json!({ "scheduled_change": null }),
            )
            .await?;
        Ok(subscription_from_data(envelope.data))
    }

    async fn payment_method_link(
        &self,
        subscription_id: &str,
    ) -> Result<PaddleLink, ProviderError> {
        let envelope: Envelope<TransactionData> = self
            .get(&format!(
                "/subscriptions/{subscription_id}/update-payment-method-transaction"
            ))
            .await?;
        let url = envelope
            .data
            .checkout
            .and_then(|checkout| checkout.url)
            .ok_or(ProviderError::InvalidResponse)?;
        Ok(PaddleLink { url })
    }

    async fn invoice_link(&self, transaction_id: &str) -> Result<PaddleLink, ProviderError> {
        let envelope: Envelope<InvoiceData> = self
            .get(&format!("/transactions/{transaction_id}/invoice"))
            .await?;
        let url = envelope
            .data
            .invoice_url
            .ok_or(ProviderError::InvalidResponse)?;
        Ok(PaddleLink { url })
    }

    async fn cancel_immediately(&self, subscription_id: &str) -> Result<(), ProviderError> {
        PaddleApi::cancel_immediately(self, subscription_id).await
    }
}

fn subscription_from_data(data: SubscriptionData) -> PaddleSubscription {
    PaddleSubscription {
        id: data.id,
        status: data.status,
        price_ids: data.items.into_iter().map(|item| item.price.id).collect(),
        next_billed_at: data.next_billed_at,
        scheduled_cancel_at: data.scheduled_change.and_then(|change| {
            (change.action == "cancel")
                .then_some(change.effective_at)
                .flatten()
        }),
    }
}

fn parse_major_amount_cents(amount: &str) -> Result<i64, ProviderError> {
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    if whole.is_empty()
        || fraction.len() > 2
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ProviderError::InvalidResponse);
    }
    let whole = whole
        .parse::<i64>()
        .map_err(|_| ProviderError::InvalidResponse)?;
    let fraction = match fraction.len() {
        0 => 0,
        1 => {
            fraction
                .parse::<i64>()
                .map_err(|_| ProviderError::InvalidResponse)?
                * 10
        }
        _ => fraction
            .parse::<i64>()
            .map_err(|_| ProviderError::InvalidResponse)?,
    };
    whole
        .checked_mul(100)
        .and_then(|value| value.checked_add(fraction))
        .ok_or(ProviderError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn client(base_url: String) -> PaddleApi {
        let hub = Hub::new();
        PaddleApi::new(
            outbound::build(&outbound::HttpSettings::from_millis(200, 1_000)).unwrap(),
            base_url,
            "fake-api-key",
            &hub,
        )
    }

    #[tokio::test]
    async fn reads_the_price_shape_used_by_price_link_validation() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/prices/pri_test"))
            .and(header("authorization", "Bearer fake-api-key"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":{
                "id":"pri_test","unit_price":{"amount":"1299","currency_code":"USD"},
                    "billing_cycle":{"interval":"month","frequency":1}
                }})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let price = client(server.uri()).get_price("pri_test").await.unwrap();
        assert_eq!(
            price,
            PaddlePrice {
                id: "pri_test".into(),
                currency_code: "USD".into(),
                amount_minor: 1299,
                interval: "month".into(),
                frequency: 1
            }
        );
    }

    #[tokio::test]
    async fn distinguishes_one_time_prices_from_malformed_billing_cycles() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/prices/pri_one_time"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":{
                    "id":"pri_one_time","unit_price":{"amount":"1299","currency_code":"USD"},
                    "billing_cycle":null
                }})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/prices/pri_malformed_cycle"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":{
                    "id":"pri_malformed_cycle","unit_price":{"amount":"1299","currency_code":"USD"},
                    "billing_cycle":{"interval":"month"}
                }})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/prices/pri_missing_cycle"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":{
                    "id":"pri_missing_cycle","unit_price":{"amount":"1299","currency_code":"USD"}
                }})),
            )
            .mount(&server)
            .await;
        let api = client(server.uri());
        assert!(matches!(
            api.get_price("pri_one_time").await,
            Err(ProviderError::NonRecurringPrice)
        ));
        assert!(matches!(
            api.get_price("pri_malformed_cycle").await,
            Err(ProviderError::InvalidResponse)
        ));
        assert!(matches!(
            api.get_price("pri_missing_cycle").await,
            Err(ProviderError::InvalidResponse)
        ));
    }

    #[tokio::test]
    async fn preserves_paddle_http_status_without_reading_the_response_body() {
        let server = MockServer::start().await;
        for status in [400u16, 404, 401, 429, 503] {
            let price_id = format!("pri_status_{status}");
            Mock::given(method("GET"))
                .and(path(format!("/prices/{price_id}")))
                .respond_with(
                    ResponseTemplate::new(status).set_body_string("provider response body"),
                )
                .expect(1)
                .mount(&server)
                .await;
        }
        let api = client(server.uri());
        for status in [400u16, 404, 401, 429, 503] {
            let error = api
                .get_price(&format!("pri_status_{status}"))
                .await
                .unwrap_err();
            assert!(matches!(error, ProviderError::HttpStatus(code) if code == status));
        }
    }

    #[tokio::test]
    async fn reads_subscription_and_cancels_immediately() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/subscriptions/sub_test"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data":{"id":"sub_test","status":"active"}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/subscriptions/sub_test/cancel"))
            .and(wiremock::matchers::body_json(
                serde_json::json!({"effective_from":"immediately"}),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"data":{"id":"sub_test","status":"canceled"}}),
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        let api = client(server.uri());
        assert_eq!(
            api.get_subscription("sub_test").await.unwrap(),
            PaddleSubscription {
                id: "sub_test".into(),
                status: "active".into(),
                price_ids: Vec::new(),
                next_billed_at: None,
                scheduled_cancel_at: None,
            }
        );
        api.cancel_immediately("sub_test").await.unwrap();
    }

    #[test]
    fn parses_provider_major_amounts_without_rounding() {
        assert_eq!(parse_major_amount_cents("12"), Ok(1200));
        assert_eq!(parse_major_amount_cents("12.3"), Ok(1230));
        assert_eq!(parse_major_amount_cents("12.34"), Ok(1234));
        assert!(matches!(
            parse_major_amount_cents("12.345"),
            Err(ProviderError::InvalidResponse)
        ));
        assert!(matches!(
            parse_major_amount_cents("1e2"),
            Err(ProviderError::InvalidResponse)
        ));
    }

    #[tokio::test]
    async fn creates_and_reuses_a_transaction_checkout_with_expected_items() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/transactions"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "items": [{ "price_id": "pri_monthly", "quantity": 1 }]
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "data": {"id":"txn_new", "checkout":{"url":"https://billing.example.test/txn_new"}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/transactions/txn_new"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"id":"txn_new", "checkout":{"url":"https://billing.example.test/txn_new"}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let api = client(server.uri());
        let created = api.create_checkout("pri_monthly").await.unwrap();
        assert_eq!(created.transaction_id, "txn_new");
        assert_eq!(api.checkout("txn_new").await.unwrap(), created);
    }

    #[tokio::test]
    async fn previews_change_with_requested_proration_mode_and_returns_due_now() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/subscriptions/sub_test/preview"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "items": [{ "price_id": "pri_target", "quantity": 1 }],
                "proration_billing_mode": "prorated_immediately"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data":{"immediate_transaction":{"details":{"totals":{"total":"9.25","currency_code":"USD"}}}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let preview = client(server.uri())
            .preview_subscription_change(
                "sub_test",
                "pri_target",
                ProrationMode::ProratedImmediately,
            )
            .await
            .unwrap();
        assert_eq!(preview.amount_due_now_cents, 925);
        assert_eq!(preview.currency_code, "USD");
    }

    #[tokio::test]
    async fn immediate_subscription_changes_prevent_a_failed_payment_from_changing_the_plan() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/subscriptions/sub_test"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "items": [{ "price_id": "pri_target", "quantity": 1 }],
                "proration_billing_mode": "prorated_immediately",
                "on_payment_failure": "prevent_change"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"id":"sub_test", "status":"active", "items":[{"price":{"id":"pri_target"}}]}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let changed = client(server.uri())
            .change_subscription("sub_test", "pri_target", ProrationMode::ProratedImmediately)
            .await
            .unwrap();
        assert_eq!(changed.price_ids, vec!["pri_target"]);
    }

    #[tokio::test]
    async fn schedules_and_undoes_cancellation_with_provider_effective_time() {
        let server = MockServer::start().await;
        let effective_at = "2027-01-01T00:00:00Z";
        Mock::given(method("POST"))
            .and(path("/subscriptions/sub_test/cancel"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "effective_from": "next_billing_period"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"id":"sub_test", "status":"active", "scheduled_change":{"action":"cancel","effective_at":effective_at}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/subscriptions/sub_test"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "scheduled_change": null
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"id":"sub_test", "status":"active", "scheduled_change":null}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let api = client(server.uri());
        assert_eq!(
            api.cancel_at_period_end("sub_test", "next_billing_period")
                .await
                .unwrap(),
            Some(
                chrono::DateTime::parse_from_rfc3339(effective_at)
                    .unwrap()
                    .to_utc()
            )
        );
        let after_undo = api.undo_scheduled_cancel("sub_test").await.unwrap();
        assert_eq!(after_undo.status, "active");
        assert_eq!(after_undo.scheduled_cancel_at, None);
    }

    #[tokio::test]
    async fn issues_payment_method_and_invoice_links() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/subscriptions/sub_test/update-payment-method-transaction",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data":{"id":"txn_update","checkout":{"url":"https://billing.example.test/update"}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/transactions/txn_paid/invoice"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data":{"url":"https://billing.example.test/invoice.pdf"}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let api = client(server.uri());
        assert_eq!(
            api.payment_method_link("sub_test").await.unwrap().url,
            "https://billing.example.test/update"
        );
        assert_eq!(
            api.invoice_link("txn_paid").await.unwrap().url,
            "https://billing.example.test/invoice.pdf"
        );
    }
}
