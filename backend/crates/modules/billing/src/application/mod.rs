//! Application ports for provider operations used by phase 2.

use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddlePrice {
    pub id: String,
    pub currency_code: String,
    pub amount_minor: i64,
    pub interval: String,
    pub frequency: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddleSubscription {
    pub id: String,
    pub status: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider circuit is unavailable")]
    Unavailable,
    #[error("provider price is not recurring")]
    NonRecurringPrice,
    #[error("provider returned an invalid response")]
    InvalidResponse,
    #[error("provider request failed")]
    Request,
    #[error("provider returned HTTP status {0}")]
    HttpStatus(u16),
}

#[async_trait]
pub trait PaddleProvider: Send + Sync {
    async fn get_price(&self, price_id: &str) -> Result<PaddlePrice, ProviderError>;
    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<PaddleSubscription, ProviderError>;
    async fn cancel_immediately(&self, subscription_id: &str) -> Result<(), ProviderError>;
}
