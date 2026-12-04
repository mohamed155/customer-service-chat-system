use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct PlanDto {
    pub id: Uuid,
    pub name: String,
    pub monthly_price_cents: i32,
    pub token_allowance: Option<i64>,
    pub conversation_allowance: Option<i32>,
    pub is_default: bool,
    pub status: String,
    pub provider_price_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PeriodDto {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MetricUsageDto {
    pub used: i64,
    pub allowance: Option<i64>,
    pub percent: Option<i32>,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UsageDto {
    pub tokens: MetricUsageDto,
    pub conversations: MetricUsageDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BillingOverviewDto {
    pub plan: PlanDto,
    pub subscription_status: String,
    pub subscription_source: String,
    pub next_billed_at: Option<DateTime<Utc>>,
    pub cancel_scheduled_at: Option<DateTime<Utc>>,
    pub pending_change: Option<PendingPlanDto>,
    pub plan_purchasable: bool,
    pub pause_at: Option<chrono::DateTime<chrono::Utc>>,
    pub period: PeriodDto,
    pub usage: UsageDto,
    pub ai_paused: bool,
    pub ai_paused_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PendingPlanDto {
    pub plan_id: Uuid,
    pub plan_name: String,
    pub effective_at: DateTime<Utc>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct TenantPlanDto {
    pub id: Uuid,
    pub name: String,
    pub monthly_price_cents: i32,
    pub token_allowance: Option<i64>,
    pub conversation_allowance: Option<i32>,
    pub current: bool,
    pub pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TenantPlansResponse {
    pub plans: Vec<TenantPlanDto>,
    pub current_plan_id: Uuid,
    pub pending_change: Option<PendingPlanDto>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckoutRequest {
    pub plan_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CheckoutResponse {
    pub checkout_url: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanChangeRequest {
    pub plan_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanChangeKind {
    Immediate,
    Downgrade,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PlanChangePreviewDto {
    pub change_kind: PlanChangeKind,
    pub amount_due_now_cents: i64,
    pub currency_code: String,
    pub effective_at: DateTime<Utc>,
    pub payment_method_update_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PlanChangeResponse {
    pub pending_change: PendingPlanDto,
    pub amount_due_now_cents: i64,
    pub currency_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ScheduledCancellationDto {
    pub effective_at: DateTime<Utc>,
    pub ai_replies_stop_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BillingActionResponse {
    pub status: String,
    pub effective_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProviderLinkResponse {
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct InvoiceDto {
    pub id: Uuid,
    pub paid_at: DateTime<Utc>,
    pub total_amount_cents: i64,
    pub tax_amount_cents: i64,
    pub currency_code: String,
    pub downloadable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct InvoiceListResponse {
    pub items: Vec<InvoiceDto>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PlanListResponse {
    pub plans: Vec<PlanDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreatePlanRequest {
    pub name: String,
    pub monthly_price_cents: i32,
    pub token_allowance: Option<i64>,
    pub conversation_allowance: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdatePlanRequest {
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SubscriptionRowDto {
    pub tenant_id: Uuid,
    pub tenant_name: String,
    pub plan_id: Uuid,
    pub plan_name: String,
    pub plan_is_default: bool,
    pub status: String,
    pub explicit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SubscriptionListResponse {
    pub subscriptions: Vec<SubscriptionRowDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PutSubscriptionRequest {
    pub plan_id: Uuid,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SubscriptionDto {
    pub tenant_id: Uuid,
    pub plan_id: Uuid,
    pub status: String,
}

/// `normal` below 80%, `warning` at 80..100%, `exceeded` at or above 100%.
/// An unlimited allowance (None) is always `normal` with no percent.
/// A zero allowance (`Some(0)`) is `exceeded` from the start — a deliberate
/// "AI disabled for this metric" plan, not a division-by-zero guard.
pub fn metric_usage(used: i64, allowance: Option<i64>) -> MetricUsageDto {
    match allowance {
        None => MetricUsageDto {
            used,
            allowance: None,
            percent: None,
            state: "normal".into(),
        },
        Some(limit) if limit <= 0 => MetricUsageDto {
            used,
            allowance: Some(limit),
            percent: Some(100),
            state: "exceeded".into(),
        },
        Some(limit) => {
            let percent = ((used as f64 / limit as f64) * 100.0).floor() as i32;
            let state = if used >= limit {
                "exceeded"
            } else if percent >= 80 {
                "warning"
            } else {
                "normal"
            };
            MetricUsageDto {
                used,
                allowance: Some(limit),
                percent: Some(percent),
                state: state.into(),
            }
        }
    }
}
