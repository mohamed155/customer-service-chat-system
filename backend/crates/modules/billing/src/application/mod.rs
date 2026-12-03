//! Application ports for provider operations used by billing.

use async_trait::async_trait;
use chrono::{DateTime, Utc};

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
    pub price_ids: Vec<String>,
    pub next_billed_at: Option<DateTime<Utc>>,
    pub scheduled_cancel_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddleCheckout {
    pub transaction_id: String,
    pub url: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddlePreview {
    pub amount_due_now_cents: i64,
    pub currency_code: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProrationMode {
    ProratedImmediately,
    DoNotBill,
}

impl ProrationMode {
    pub fn as_paddle_value(self) -> &'static str {
        match self {
            Self::ProratedImmediately => "prorated_immediately",
            Self::DoNotBill => "do_not_bill",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddleLink {
    pub url: String,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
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
    async fn create_checkout(&self, price_id: &str) -> Result<PaddleCheckout, ProviderError>;
    async fn checkout(&self, transaction_id: &str) -> Result<PaddleCheckout, ProviderError>;
    async fn preview_subscription_change(
        &self,
        subscription_id: &str,
        price_id: &str,
        mode: ProrationMode,
    ) -> Result<PaddlePreview, ProviderError>;
    async fn change_subscription(
        &self,
        subscription_id: &str,
        price_id: &str,
        mode: ProrationMode,
    ) -> Result<PaddleSubscription, ProviderError>;
    async fn cancel_at_period_end(
        &self,
        subscription_id: &str,
        effective_from: &str,
    ) -> Result<Option<DateTime<Utc>>, ProviderError>;
    async fn undo_scheduled_cancel(
        &self,
        subscription_id: &str,
    ) -> Result<PaddleSubscription, ProviderError>;
    async fn payment_method_link(&self, subscription_id: &str)
        -> Result<PaddleLink, ProviderError>;
    async fn invoice_link(&self, transaction_id: &str) -> Result<PaddleLink, ProviderError>;
    async fn cancel_immediately(&self, subscription_id: &str) -> Result<(), ProviderError>;
}
