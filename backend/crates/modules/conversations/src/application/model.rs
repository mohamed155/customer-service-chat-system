//! The shapes conversations are exchanged in: what the dashboard, the widget and the other
//! modules receive and send. They are the wire format, so a field or a rename here is an API
//! change.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub use crate::domain::{confidence_band, ConversationStatus, MessageKind};

// Response DTOs
// ---------------------------------------------------------------------------

/// Feedback left by a customer on a conversation, rendered in the dashboard.
/// Defined locally in the conversations crate to avoid a circular dependency
/// with the feedback crate.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TenantFeedbackDto {
    pub rating: i16,
    pub comment: Option<String>,
    pub submitted_at: DateTime<Utc>,
}

/// Staff assignee reference embedded in conversation and message responses.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Assignee {
    pub membership_id: Uuid,
    pub display_name: String,
    pub active: bool,
}

/// Light-weight customer reference used in inbox and detail responses.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CustomerRef {
    pub id: Uuid,
    pub display_name: String,
}

/// Reference to a widget instance that originated a conversation.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct WidgetInstanceRef {
    pub id: Uuid,
    pub name: String,
}

/// Preview snippet of the most recent message on a conversation.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LastMessagePreview {
    pub kind: MessageKind,
    pub preview: String,
}

/// One party in a conversation: either the customer (and a `type` of
/// `customer` with `id` set) or a staff assignee (and a `type` of
/// `assignee` with `membership_id` and `active` set).  The `type` field is
/// renamed via serde to match the wire shape; the OpenAPI schema surfaces
/// the same field name.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Participant {
    #[serde(rename = "type")]
    pub participant_type: String,
    pub id: Option<Uuid>,
    pub membership_id: Option<Uuid>,
    pub display_name: String,
    pub active: Option<bool>,
}

/// Inbox-row projection of a conversation, returned by
/// `GET /tenant/conversations`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Conversation {
    pub id: Uuid,
    pub version: i64,
    pub customer: CustomerRef,
    pub channel: String,
    pub status: ConversationStatus,
    pub assignee: Option<Assignee>,
    pub last_message: Option<LastMessagePreview>,
    pub last_activity_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub ai_handling: Option<String>,
    pub awaiting_ai_decision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_instance: Option<WidgetInstanceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<i16>,
}

/// Full conversation detail returned by the create / update / get handlers.
///
/// `participants` lists every party on the conversation (the customer plus
/// any staff assignees).  Optional fields follow the wire's nullable
/// semantics; `assignee` and `last_message` are both optional+nullable.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConversationDetail {
    pub id: Uuid,
    pub version: i64,
    pub customer: CustomerRef,
    pub channel: String,
    pub status: ConversationStatus,
    pub assignee: Option<Assignee>,
    pub last_message: Option<LastMessagePreview>,
    pub last_activity_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub participants: Vec<Participant>,
    pub ai_handling: Option<String>,
    pub awaiting_ai_decision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_instance: Option<WidgetInstanceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<TenantFeedbackDto>,
    /// Whether retention is currently suspended by a legal hold.
    pub legal_hold: bool,
    /// Time the current legal hold was set, omitted when no hold is active.
    pub legal_hold_since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AttachmentInfo {
    pub id: Uuid,
    pub kind: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DeliveryInfo {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
}

/// One message in a conversation, returned by the timeline endpoint and
/// embedded in `AddMessageResponse`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Message {
    pub id: Uuid,
    pub kind: MessageKind,
    pub sender: Participant,
    pub logged_by: Option<Assignee>,
    pub body: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub citations: Vec<CitationView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<ConfidenceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<AttachmentInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<DeliveryInfo>,
}

/// Deterministic confidence metadata attached to AI messages.
/// Band is derived server-side using a local 3-line function (see
/// `confidence_band`) — intentionally duplicated from `ai::confidence`
/// to avoid a circular crate dependency.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConfidenceView {
    pub score: f32,
    pub band: String,
}

/// A citation linking an AI message to a knowledge-base passage at the
/// time the reply was generated.  Snapshotted so the citation remains
/// readable even if the source item is later deleted or updated.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CitationView {
    pub knowledge_item_id: Uuid,
    pub item_title: String,
    pub passage_text: String,
    pub relevance_score: f32,
    pub item_available: bool,
    #[serde(default)]
    pub item_type: Option<String>,
}

/// Input type for inserting a batch of citations inside a transaction.
pub struct CitationToInsert {
    pub knowledge_item_id: Uuid,
    pub item_title: String,
    pub passage_text: String,
    pub relevance_score: f32,
    pub ordinal: i32,
}

/// Updated conversation status + activity timestamp returned alongside an
/// inserted message.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConversationStatusRef {
    pub status: ConversationStatus,
    pub last_activity_at: DateTime<Utc>,
    pub version: i64,
}

/// Response of `POST /tenant/conversations/{id}/messages`: the inserted
/// message plus the refreshed conversation status reference.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AddMessageResponse {
    pub message: Message,
    pub conversation: ConversationStatusRef,
}

// ---------------------------------------------------------------------------
// Request payloads
// ---------------------------------------------------------------------------

/// Body of `POST /tenant/conversations`.  Creates a conversation with the
/// first message (always a `reply` per FR-007).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateConversationPayload {
    pub customer_id: Uuid,
    pub channel: String,
    pub message: CreateMessagePayload,
}

/// First-message body carried by `CreateConversationPayload`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateMessagePayload {
    pub body: String,
}

/// Body of `POST /tenant/conversations/{id}/messages`.  `kind` is the
/// sender role; the handler resolves the membership id and audit metadata
/// from the authenticated principal.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AddMessagePayload {
    pub kind: MessageKind,
    pub body: String,
}

/// Body of `PATCH /tenant/conversations/{id}`.  At least one of `status`
/// or `assigned_membership_id` MUST be supplied (the handler returns 422
/// otherwise).  `assigned_membership_id` is tri-state on the wire:
///
///   * field absent            → leave assignment unchanged.
///   * field = `null`          → unassign.
///   * field = `uuid`          → assign to that membership.
#[derive(Debug, Clone, Serialize, Deserialize, Default, ToSchema)]
pub struct PatchConversationPayload {
    /// Version returned by the latest conversation read or write, when supplied.
    #[schema(nullable = false)]
    #[serde(default, deserialize_with = "deserialize_optional_version")]
    pub version: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ConversationStatus>,
    #[serde(
        default,
        deserialize_with = "deserialize_present_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub assigned_membership_id: Option<Option<Uuid>>,
}

fn deserialize_optional_version<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    i64::deserialize(deserializer).map(Some)
}

/// Distinguish an explicit `null` (→ `Some(None)`) from an absent field
/// (→ `None` via `#[serde(default)]`). Plain `Option<Option<T>>` collapses
/// both to `None`, which made "unassign" impossible.
fn deserialize_present_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod patch_payload_tests {
    use super::PatchConversationPayload;

    #[test]
    fn omitted_version_is_accepted_but_null_version_is_rejected() {
        let omitted: PatchConversationPayload =
            serde_json::from_str(r#"{"status":"open"}"#).unwrap();
        assert_eq!(omitted.version, None);

        assert!(serde_json::from_str::<PatchConversationPayload>(
            r#"{"status":"open","version":null}"#
        )
        .is_err());
    }
}
