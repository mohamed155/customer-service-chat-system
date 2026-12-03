use std::sync::Arc;

use async_trait::async_trait;
use resilience::{Guard, Hub, Policy};
use serde::Deserialize;

use crate::application::{PaddlePrice, PaddleProvider, PaddleSubscription, ProviderError};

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

    async fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, ProviderError> {
        let mut permit = self
            .guard
            .acquire()
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        let response = self
            .client
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.api_key)
            .send()
            .await
            .map_err(|error| {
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

    pub async fn cancel_immediately(&self, subscription_id: &str) -> Result<(), ProviderError> {
        #[derive(Deserialize)]
        struct Ack {
            #[allow(dead_code)]
            data: serde_json::Value,
        }
        let mut permit = self
            .guard
            .acquire()
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        let response = self
            .client
            .post(format!(
                "{}/subscriptions/{subscription_id}/cancel",
                self.base_url
            ))
            .bearer_auth(&self.api_key)
            .json(&serde_json::json!({"effective_from":"immediately"}))
            .send()
            .await
            .map_err(|error| {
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
        let ack = response
            .json::<Ack>()
            .await
            .map_err(|_| ProviderError::InvalidResponse);
        match ack {
            Ok(_) => {
                permit.success();
                Ok(())
            }
            Err(e) => {
                permit.failure();
                Err(e)
            }
        }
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
        })
    }

    async fn cancel_immediately(&self, subscription_id: &str) -> Result<(), ProviderError> {
        PaddleApi::cancel_immediately(self, subscription_id).await
    }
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
                status: "active".into()
            }
        );
        api.cancel_immediately("sub_test").await.unwrap();
    }
}
