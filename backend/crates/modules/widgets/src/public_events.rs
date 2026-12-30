use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use futures::Stream;
use sqlx::PgPool;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tracing::Instrument;
use tracing::{error, info, info_span};
use uuid::Uuid;

use kernel::{ApiError, ErrorEnvelope};

use crate::origin::origin_allowed;
use crate::queries;

static SSE_SUBSCRIBED: AtomicU64 = AtomicU64::new(0);
static SSE_DROPPED: AtomicU64 = AtomicU64::new(0);

struct WidgetEventStream {
    inner: BroadcastStream<escalations::presence::Event>,
    conversation_id: Uuid,
    team_online: bool,
    seq: u64,
}

impl Stream for WidgetEventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(ev))) => {
                let (event_type, payload) = match self.filter_and_map(&ev) {
                    Some(result) => result,
                    None => {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                };
                self.seq += 1;
                Poll::Ready(Some(Ok(Event::default()
                    .event(event_type)
                    .data(payload)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Err(BroadcastStreamRecvError::Lagged(n)))) => {
                info!(%n, "widget SSE stream lagged, skipping");
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(None) => {
                SSE_DROPPED.fetch_add(1, Ordering::Relaxed);
                info!("widget SSE stream dropped");
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl WidgetEventStream {
    fn filter_and_map(&self, ev: &escalations::presence::Event) -> Option<(&'static str, String)> {
        match ev {
            escalations::presence::Event::ConversationAi(ai_ev) => {
                let conversation_id = match &ai_ev {
                    escalations::model::ConversationAiEvent::Started(p) => p.conversation_id,
                    escalations::model::ConversationAiEvent::Delta(p) => p.conversation_id,
                    escalations::model::ConversationAiEvent::Completed(p) => p.conversation_id,
                    escalations::model::ConversationAiEvent::Superseded(p) => p.conversation_id,
                    escalations::model::ConversationAiEvent::Failed(p) => p.conversation_id,
                };
                if conversation_id != self.conversation_id {
                    return None;
                }
                match ai_ev {
                    escalations::model::ConversationAiEvent::Delta(payload) => {
                        let data = serde_json::json!({
                            "messageId": null,
                            "text": payload.text,
                        });
                        Some(("ai.delta", serde_json::to_string(&data).unwrap_or_default()))
                    }
                    escalations::model::ConversationAiEvent::Completed(payload) => {
                        let sender = if payload.message["kind"] == "system" {
                            "system"
                        } else {
                            "assistant"
                        };
                        let created_at = payload.message["createdAt"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
                            });
                        let msg_view = serde_json::json!({
                            "id": payload.message["id"],
                            "sender": sender,
                            "senderDisplayName": null,
                            "body": payload.message["body"],
                            "createdAt": created_at,
                        });
                        let data = serde_json::json!({
                            "message": msg_view,
                        });
                        Some((
                            "message.created",
                            serde_json::to_string(&data).unwrap_or_default(),
                        ))
                    }
                    escalations::model::ConversationAiEvent::Started(_)
                    | escalations::model::ConversationAiEvent::Superseded(_)
                    | escalations::model::ConversationAiEvent::Failed(_) => None,
                }
            }
            escalations::presence::Event::EscalationAssigned(ev) => {
                if ev.conversation_id != self.conversation_id {
                    return None;
                }
                let data = serde_json::json!({
                    "handling": "human",
                    "teamOnline": self.team_online,
                });
                Some((
                    "conversation.updated",
                    serde_json::to_string(&data).unwrap_or_default(),
                ))
            }
            escalations::presence::Event::EscalationQueued(ev) => {
                if ev.conversation_id != self.conversation_id {
                    return None;
                }
                let data = serde_json::json!({
                    "handling": "human",
                    "teamOnline": self.team_online,
                });
                Some((
                    "conversation.updated",
                    serde_json::to_string(&data).unwrap_or_default(),
                ))
            }
            escalations::presence::Event::ConversationTool(_)
            | escalations::presence::Event::EscalationRemoved(_)
            | escalations::presence::Event::AvailabilityChanged(_)
            | escalations::presence::Event::NotificationCreated(_)
            | escalations::presence::Event::NotificationCleared(_)
            | escalations::presence::Event::ConversationMessageStatus(_)
            | escalations::presence::Event::SlaBreached(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_reply_without_a_timestamp_has_a_valid_widget_timestamp() {
        let conversation_id = Uuid::now_v7();
        let stream = WidgetEventStream {
            inner: BroadcastStream::new(tokio::sync::broadcast::channel(1).1),
            conversation_id,
            team_online: false,
            seq: 0,
        };
        let event = escalations::presence::Event::ConversationAi(
            escalations::model::ConversationAiEvent::Completed(
                escalations::model::ConversationAiCompleted {
                    conversation_id,
                    generation_id: Uuid::now_v7(),
                    message: serde_json::json!({
                        "id": Uuid::now_v7(),
                        "kind": "ai",
                        "body": "How can I help?",
                    }),
                },
            ),
        );

        let (event_type, payload) = stream
            .filter_and_map(&event)
            .expect("AI reply is projected");
        assert_eq!(event_type, "message.created");
        let value: serde_json::Value = serde_json::from_str(&payload).expect("valid JSON");
        assert_eq!(value["message"]["sender"], "assistant");
        let created_at = value["message"]["createdAt"]
            .as_str()
            .expect("timestamp string");
        chrono::DateTime::parse_from_rfc3339(created_at).expect("valid RFC 3339 timestamp");
    }

    #[test]
    fn completed_fallback_is_projected_once_only_to_its_conversation() {
        let conversation_id = Uuid::now_v7();
        let other_conversation_id = Uuid::now_v7();
        let message_id = Uuid::now_v7();
        let created_at = chrono::DateTime::parse_from_rfc3339("2026-12-30T16:22:00Z")
            .expect("valid fixture timestamp")
            .with_timezone(&chrono::Utc);
        let event = escalations::presence::Event::ConversationAi(
            escalations::model::ConversationAiEvent::Completed(
                escalations::model::ConversationAiCompleted {
                    conversation_id,
                    generation_id: Uuid::now_v7(),
                    message: serde_json::json!({
                        "id": message_id,
                        "kind": "system",
                        "body": "I'm sorry — I'm having trouble responding right now. A team member will follow up shortly.",
                        "createdAt": created_at,
                    }),
                },
            ),
        );
        let own_stream = WidgetEventStream {
            inner: BroadcastStream::new(tokio::sync::broadcast::channel(1).1),
            conversation_id,
            team_online: false,
            seq: 0,
        };
        let other_stream = WidgetEventStream {
            inner: BroadcastStream::new(tokio::sync::broadcast::channel(1).1),
            conversation_id: other_conversation_id,
            team_online: false,
            seq: 0,
        };

        let (event_type, payload) = own_stream
            .filter_and_map(&event)
            .expect("own conversation receives persisted fallback");
        assert_eq!(event_type, "message.created");
        let value: serde_json::Value = serde_json::from_str(&payload).expect("valid JSON");
        assert_eq!(value["message"]["id"], serde_json::json!(message_id));
        assert_eq!(value["message"]["sender"], "system");
        assert_eq!(value["message"]["createdAt"], serde_json::json!(created_at));
        assert!(
            other_stream.filter_and_map(&event).is_none(),
            "other conversation receives no fallback"
        );
        assert!(
            own_stream.filter_and_map(&event).is_some(),
            "one completed event maps to one widget message event"
        );
    }
}

#[utoipa::path(
    get,
    path = "/widget/v1/conversations/{conversationId}/events",
    tag = "widget-public",
    operation_id = "stream_widget_events",
    summary = "SSE stream of widget conversation events",
    params(
        ("conversationId" = Uuid, Path, description = "Conversation ID"),
    ),
    responses(
        (status = 200, description = "SSE event stream.", content_type = "text/event-stream"),
        (status = 401, description = "Session invalid.", body = ErrorEnvelope),
        (status = 404, description = "Conversation not found.", body = ErrorEnvelope),
    ),
    security(())
)]
pub async fn stream_events(
    State(pool): State<PgPool>,
    Extension(runtime): Extension<Arc<escalations::presence::Runtime>>,
    headers: axum::http::HeaderMap,
    Path(conversation_id): Path<Uuid>,
) -> Response {
    let span = info_span!("widget_sse_subscribe", conversation_id = %conversation_id);
    async move {
        let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
        let session = match crate::session::authenticate_session(&pool, auth).await {
            Ok(s) => s,
            Err(e) => return e.into_response(),
        };

        let origin = headers.get("origin").and_then(|v| v.to_str().ok());
        let referer = headers.get("referer").and_then(|v| v.to_str().ok());
        let instance = match queries::find_instance_by_id(
            &pool,
            session.tenant_id,
            session.widget_instance_id,
        )
        .await
        {
            Ok(Some(i)) => i,
            Ok(None) => {
                return ApiError::not_found("Widget instance not found").into_response();
            }
            Err(e) => {
                error!(%e, "stream_events: instance lookup failed");
                return ApiError::internal_error("Failed to look up widget instance")
                    .into_response();
            }
        };
        if !origin_allowed(&instance.allowed_domains, origin, referer) {
            return ApiError::new_with_code(
                axum::http::StatusCode::FORBIDDEN,
                "origin_not_allowed",
                "Origin not allowed",
            )
            .into_response();
        }

        let mut uow = match db::UnitOfWork::begin_for_tenant(&pool, session.tenant_id).await {
            Ok(u) => u,
            Err(e) => {
                error!(%e, "stream_events: begin unit of work failed");
                return ApiError::not_found("Conversation not found").into_response();
            }
        };
        // Asked for in the session's own tenant, so another tenant's conversation is as absent as
        // an unknown one.
        let conv_owner: Option<Uuid> = conversations::directory::customer_of_live_conversation(
            uow.conn(),
            session.tenant_id,
            conversation_id,
        )
        .await
        .map_err(|e| {
            error!(%e, "stream_events: lookup failed");
        })
        .ok()
        .flatten();
        drop(uow);

        let Some(customer_id) = conv_owner else {
            return ApiError::not_found("Conversation not found").into_response();
        };

        if session.customer_id != Some(customer_id) {
            return ApiError::not_found("Conversation not found").into_response();
        }

        let (_guard, rx) = runtime.connect(session.tenant_id, Uuid::nil());

        let team_online = !runtime
            .present_membership_ids_async(session.tenant_id)
            .await
            .is_empty();
        let count = SSE_SUBSCRIBED.fetch_add(1, Ordering::Relaxed) + 1;
        info!(count, "widget SSE subscribed");

        let stream = WidgetEventStream {
            inner: BroadcastStream::new(rx),
            conversation_id,
            team_online,
            seq: 0,
        };

        let sse = Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)).text(""));

        sse.into_response()
    }
    .instrument(span)
    .await
}
