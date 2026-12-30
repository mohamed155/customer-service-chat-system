use std::convert::Infallible;
use std::future::ready;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use futures::{Stream, StreamExt};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tracing::{error, info};
use uuid::Uuid;

use identity::Principal;
use tenancy::{PlatformAccessGrant, TenantContext};

use crate::audit;
use crate::presence;
use crate::queries;
use crate::routing;

type RevocationExtensions = (
    Option<Extension<kernel::stream_revocation::Bus>>,
    Option<Extension<config::SseRevalidation>>,
    Option<Extension<Arc<config::AppConfig>>>,
);

pub struct GuardedStream {
    pub guard: presence::PresenceGuard,
    pub inner: BroadcastStream<presence::Event>,
    pub seq: u64,
    pub tenant_id: Uuid,
    pub membership_id: Uuid,
}

impl Stream for GuardedStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(presence::Event::EscalationAssigned(ev)))) => {
                self.seq += 1;
                let event_type = "escalation.assigned";
                let data = serde_json::to_string(&ev).unwrap_or_default();
                Poll::Ready(Some(Ok(Event::default()
                    .event(event_type)
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Ok(presence::Event::EscalationQueued(ev)))) => {
                self.seq += 1;
                let event_type = "escalation.queued";
                let data = serde_json::to_string(&ev).unwrap_or_default();
                Poll::Ready(Some(Ok(Event::default()
                    .event(event_type)
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Ok(presence::Event::EscalationRemoved(ev)))) => {
                self.seq += 1;
                let event_type = "escalation.removed";
                let data = serde_json::to_string(&ev).unwrap_or_default();
                Poll::Ready(Some(Ok(Event::default()
                    .event(event_type)
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Ok(presence::Event::AvailabilityChanged(ev)))) => {
                let is_target = ev.membership_id == self.membership_id;
                if is_target {
                    self.seq += 1;
                    let event_type = "availability.changed";
                    let data = serde_json::to_string(&ev).unwrap_or_default();
                    Poll::Ready(Some(Ok(Event::default()
                        .event(event_type)
                        .data(data)
                        .id(self.seq.to_string()))))
                } else {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            }
            Poll::Ready(Some(Ok(presence::Event::ConversationAi(ev)))) => {
                self.seq += 1;
                let (event_type, data) = match ev {
                    crate::model::ConversationAiEvent::Started(payload) => (
                        "ai.message.started",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                    crate::model::ConversationAiEvent::Delta(payload) => (
                        "ai.message.delta",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                    crate::model::ConversationAiEvent::Completed(payload) => (
                        "ai.message.completed",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                    crate::model::ConversationAiEvent::Superseded(payload) => (
                        "ai.message.superseded",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                    crate::model::ConversationAiEvent::Failed(payload) => (
                        "ai.message.failed",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                };
                Poll::Ready(Some(Ok(Event::default()
                    .event(event_type)
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Ok(presence::Event::ConversationTool(ev)))) => {
                self.seq += 1;
                let (event_type, data) = match ev {
                    presence::ConversationToolEvent::Created(payload) => (
                        "tool.request.created",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                    presence::ConversationToolEvent::Updated(payload) => (
                        "tool.request.updated",
                        serde_json::to_string(&payload).unwrap_or_default(),
                    ),
                };
                Poll::Ready(Some(Ok(Event::default()
                    .event(event_type)
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Ok(presence::Event::NotificationCreated(ev)))) => {
                if ev.membership_id == self.membership_id {
                    let data = serde_json::to_string(&ev).unwrap_or_default();
                    return Poll::Ready(Some(Ok::<_, Infallible>(
                        Event::default().event("notification.created").data(data),
                    )));
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(Some(Ok(presence::Event::NotificationCleared(ev)))) => {
                if ev.membership_id == self.membership_id {
                    let data = serde_json::to_string(&ev).unwrap_or_default();
                    return Poll::Ready(Some(Ok::<_, Infallible>(
                        Event::default().event("notification.cleared").data(data),
                    )));
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(Some(Ok(presence::Event::ConversationMessageStatus(payload)))) => {
                self.seq += 1;
                let data = serde_json::to_string(&payload).unwrap_or_default();
                Poll::Ready(Some(Ok(Event::default()
                    .event("conversation.message_status")
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Ok(presence::Event::SlaBreached(payload)))) => {
                self.seq += 1;
                let data = serde_json::to_string(&payload).unwrap_or_default();
                Poll::Ready(Some(Ok(Event::default()
                    .event("sla.breached")
                    .data(data)
                    .id(self.seq.to_string()))))
            }
            Poll::Ready(Some(Err(BroadcastStreamRecvError::Lagged(n)))) => {
                info!(%n, "SSE stream lagged, skipping");
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Server-Sent Events stream of real-time escalations and availability
/// changes scoped to the caller's tenant.
///
/// # Event payload schemas
///
/// Each event's `data` field is the JSON serialization of one of:
/// - [`crate::model::EscalationAssignedEvent`] (SSE event `escalation.assigned`)
/// - [`crate::model::EscalationQueuedEvent`]   (SSE event `escalation.queued`)
/// - [`crate::model::EscalationRemovedEvent`]  (SSE event `escalation.removed`)
/// - [`crate::model::AvailabilityChangedEvent`] (SSE event `availability.changed`)
///
/// Keep-alive comments are emitted every 20 seconds.
#[utoipa::path(
    get,
    path = "/tenant/events",
    tag = "escalations",
    responses(
        (status = 200, description = "Server-Sent Events stream of escalations and availability changes. Content-Type: text/event-stream. Each event's data is a JSON object — see schema components for the event payload shapes.", content_type = "text/event-stream", body = String),
        (status = 401, description = "Authentication required", body = kernel::ErrorEnvelope),
        (status = 403, description = "Insufficient permissions", body = kernel::ErrorEnvelope),
    ),
    security(("session_cookie" = []))
)]
pub async fn stream_events(
    State(pool): State<sqlx::PgPool>,
    ctx: TenantContext,
    Extension(principal): Extension<Principal>,
    Extension(runtime): Extension<Arc<presence::Runtime>>,
    grant: Option<Extension<PlatformAccessGrant>>,
    claims: Option<Extension<identity::session::SessionClaims>>,
    (bus, interval, config): RevocationExtensions,
) -> Response {
    let is_production = config
        .is_none_or(|Extension(config)| config.environment == config::Environment::Production);
    let session_id = claims.map(|Extension(claims)| claims.sid);
    let signals = bus.map(|Extension(bus)| bus.subscribe());
    let mut uow = match ctx.unit_of_work(&pool).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let membership_id = match tenancy::directory::active_membership_id_of_user(
        uow.conn(),
        ctx.tenant_id,
        principal.user_id,
    )
    .await
    {
        Ok(Some(mid)) => mid,
        Ok(None) => {
            return kernel::ApiError::not_found("Membership not found in tenant")
                .with_request_id(&ctx.request_id)
                .into_response();
        }
        Err(error) => {
            tracing::error!(%error, "failed to resolve membership_id for SSE");
            return kernel::ApiError::internal_error("Failed to start event stream")
                .with_request_id(&ctx.request_id)
                .into_response();
        }
    };
    if let Err(r) = ctx.commit(uow).await {
        return r;
    }
    let (guard, rx) = runtime.connect(ctx.tenant_id, membership_id);

    // Reconnect drain: if the agent is already available (reconnect within grace window),
    // drain one queued escalation for them. Awaited before the stream is returned so the
    // assignment is settled once the connection is up (no race with the caller).
    let pool_for_drain = pool.clone();
    let tenant_id = ctx.tenant_id;
    let runtime_for_drain = runtime.clone();
    async move {
        let avail_state: Option<String> =
            match db::UnitOfWork::begin_for_tenant(&pool_for_drain, tenant_id).await {
                Ok(mut lookup) => {
                    let state = sqlx::query_scalar(
                        "SELECT state FROM agent_availability \
                     WHERE tenant_id = $1 AND membership_id = $2",
                    )
                    .bind(tenant_id)
                    .bind(membership_id)
                    .fetch_optional(lookup.conn())
                    .await
                    .ok()
                    .flatten();
                    lookup.commit().await.ok();
                    state
                }
                Err(_) => None,
            };
        if avail_state.as_deref() == Some("available") {
            let present_ids = runtime_for_drain
                .present_membership_ids_async(tenant_id)
                .await;
            let mut tx = match db::UnitOfWork::begin_for_tenant(&pool_for_drain, tenant_id).await {
                Ok(tx) => tx,
                Err(_) => return,
            };
            if let Err(e) = routing::drain_one_for_membership_in_tx(
                &mut tx,
                tenant_id,
                membership_id,
                &present_ids,
                Uuid::nil(),
            )
            .await
            {
                tracing::error!(%e, "reconnect drain failed");
                tx.rollback().await.ok();
                return;
            }
            tx.commit().await.ok();
        }
    }
    .await;

    let stream = GuardedStream {
        guard,
        inner: BroadcastStream::new(rx),
        seq: 0,
        tenant_id: ctx.tenant_id,
        membership_id,
    };

    let keep_alive = KeepAlive::new().interval(Duration::from_secs(20)).text("");
    let platform_grant = grant.map(|Extension(grant)| grant);
    let recheck_pool = pool.clone();
    let user_id = principal.user_id;
    let tenant_id = ctx.tenant_id;
    let mut ticks = tokio::time::interval(interval.map_or_else(
        || config::SseRevalidation::default().0,
        |Extension(interval)| interval.0,
    ));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // The check and the event reader share one state machine. Once a check starts, buffered
    // events stay queued until the database confirms authorization. A failed check ends SSE.
    let stream = futures::stream::unfold(
        (stream, signals, ticks),
        move |(mut stream, mut signals, mut ticks)| {
            let pool = recheck_pool.clone();
            async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = ticks.tick() => {}
                        signal = async {
                            match signals.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        } => match signal {
                            Ok(signal) if !signal.matches(session_id, user_id, tenant_id) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                signals = None;
                                continue;
                            }
                            _ => {}
                        },
                        event = stream.next() => {
                            return event.map(|event| (event, (stream, signals, ticks)));
                        }
                    }
                    if let Some(grant) = platform_grant {
                        if !platform_stream_is_authorized(grant, &pool, user_id, is_production)
                            .await
                        {
                            return None;
                        }
                        continue;
                    }
                    if let Some(sid) = session_id {
                        if !identity::sessions::active_session_ids(&pool, &[sid])
                            .await
                            .is_ok_and(|active| active.contains(&sid))
                        {
                            return None;
                        }
                    }
                    if !tenancy::can_view_conversation_stream(
                        &pool,
                        tenant_id,
                        user_id,
                        membership_id,
                    )
                    .await
                    .unwrap_or(false)
                    {
                        return None;
                    }
                }
            }
        },
    );
    if let Some(grant) = platform_grant {
        let stream_pool = pool.clone();
        let guarded = stream
            .then(move |event| {
                let pool = stream_pool.clone();
                async move {
                    platform_stream_is_authorized(grant, &pool, user_id, is_production)
                        .await
                        .then_some(event)
                }
            })
            .take_while(|event| ready(event.is_some()))
            .filter_map(ready)
            .take_until(grant.wait_for_end(pool));
        return Sse::new(guarded).keep_alive(keep_alive).into_response();
    }
    Sse::new(stream).keep_alive(keep_alive).into_response()
}

async fn platform_stream_is_authorized(
    grant: PlatformAccessGrant,
    pool: &sqlx::PgPool,
    user_id: Uuid,
    is_production: bool,
) -> bool {
    if !grant.is_current(pool).await {
        return false;
    }
    match tenancy::staff_can_view_conversation_stream(pool, user_id, is_production).await {
        Ok(allowed) => allowed,
        Err(error) => {
            tracing::warn!(%error, "Failed to revalidate platform stream permission");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Outbox consumer
// ---------------------------------------------------------------------------

pub async fn process_escalation_outbox_once(
    pool: &sqlx::PgPool,
    runtime: &Arc<presence::Runtime>,
) -> sqlx::Result<bool> {
    // uuid-v4-ok: claim token, not a key
    let claim_token = Uuid::new_v4();
    // outbox_events.id is UUID and tenant_id is TEXT (0002_outbox.sql).
    // Across tenants, so it goes through the audited, escalation-specific claim function. It
    // keeps conversation events ordered and reclaims leases abandoned by crashed workers.
    let maybe_row: Option<(Uuid, Option<String>, String, serde_json::Value, i32)> = sqlx::query_as(
        "SELECT id, tenant_id, event_type, payload, attempts FROM xtenant.escalation_outbox_claim($1)",
    )
    .bind(claim_token)
    .fetch_optional(pool)
    .await?;

    let (event_id, tenant_text, event_type, payload, attempts) = match maybe_row {
        Some(row) => row,
        None => return Ok(false),
    };
    let Some(tenant_id) = tenant_text.as_deref().and_then(|t| Uuid::parse_str(t).ok()) else {
        // Not a tenant-scoped event; nothing for escalations to do.
        acknowledge_escalation_event(pool, event_id, claim_token).await?;
        return Ok(true);
    };

    let origin = payload.get("origin").and_then(|v| v.as_str()).unwrap_or("");
    if origin == "escalations" {
        acknowledge_escalation_event(pool, event_id, claim_token).await?;
        return Ok(true);
    }

    let conversation_id: Uuid = payload
        .get("conversationId")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or(Uuid::nil());

    let mut tx = begin_for_tenant_with_recovery(
        pool,
        event_id,
        claim_token,
        db::UnitOfWork::begin_for_tenant(pool, tenant_id),
        attempts,
    )
    .await?;

    let mut defer = false;
    let result: Result<(), sqlx::Error> = async {
        let occurred_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT created_at FROM outbox_events WHERE id = $1 AND tenant_id = $2")
            .bind(event_id).bind(tenant_id.to_string()).fetch_one(tx.conn()).await?;
        if event_type == "conversation.status_changed" || event_type == "conversation.human_reply" {
            let earlier: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM outbox_events WHERE tenant_id = $1 AND payload->>'conversationId' = $2 AND event_type IN ('conversation.status_changed', 'conversation.human_reply') AND processed_at IS NULL AND dead_lettered_at IS NULL AND (created_at, id) < ($3, $4))")
                .bind(tenant_id.to_string()).bind(conversation_id.to_string()).bind(occurred_at).bind(event_id).fetch_one(tx.conn()).await?;
            if earlier {
                defer = true;
                return Ok(());
            }
        }
        match event_type.as_str() {
            "conversation.status_changed" => {
                let new_status = payload
                    .get("newStatus")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if new_status == "resolved" || new_status == "closed" {
                    crate::queries::take_tenant_routing_lock_in_tx(&mut tx, tenant_id).await?;
                }
                crate::sla_sweeper::breach_before_event(tx.conn(), tenant_id, conversation_id, occurred_at).await?;
                let prev_status = payload
                    .get("oldStatus")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if new_status == "pending" {
                    sqlx::query("UPDATE escalations SET sla_paused_at = $3 WHERE tenant_id = $1 AND conversation_id = $2 AND status IN ('queued','assigned') AND sla_pause_enabled AND sla_paused_at IS NULL AND escalated_at <= $3")
                        .bind(tenant_id).bind(conversation_id).bind(occurred_at).execute(tx.conn()).await?;
                } else if prev_status == "pending" {
                    sqlx::query("UPDATE escalations SET first_response_due_at = CASE WHEN first_response_breached_at IS NULL AND first_response_met_at IS NULL THEN first_response_due_at + ($3 - sla_paused_at) ELSE first_response_due_at END, resolution_due_at = CASE WHEN resolution_breached_at IS NULL THEN resolution_due_at + ($3 - sla_paused_at) ELSE resolution_due_at END, sla_paused_at = NULL WHERE tenant_id = $1 AND conversation_id = $2 AND status IN ('queued','assigned') AND sla_paused_at IS NOT NULL AND $3 >= sla_paused_at")
                        .bind(tenant_id).bind(conversation_id).bind(occurred_at).execute(tx.conn()).await?;
                }
                if new_status == "resolved" || new_status == "closed" {
                    close_active_escalation_in_tx(
                        &mut tx,
                        tenant_id,
                        conversation_id,
                        new_status,
                        occurred_at,
                        runtime,
                    )
                    .await?;

                    // Freed load: try to drain a queued escalation
                    if prev_status == "open" || prev_status == "pending" {
                        let present_ids = runtime.present_membership_ids_async(tenant_id).await;
                        routing::drain_any_in_tx(&mut tx, tenant_id, &present_ids, Uuid::nil())
                            .await?;
                    }
                }
            }
            "conversation.human_reply" => {
                let sent_at = payload.get("sentAt").and_then(|v| v.as_str()).and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok()).map(|v| v.with_timezone(&chrono::Utc));
                if let Some(sent_at) = sent_at {
                    crate::sla_sweeper::breach_before_event(tx.conn(), tenant_id, conversation_id, sent_at).await?;
                    sqlx::query("UPDATE escalations SET first_response_due_at = NULL, first_response_met_at = $3 WHERE tenant_id = $1 AND conversation_id = $2 AND status IN ('queued','assigned') AND first_response_due_at IS NOT NULL AND first_response_met_at IS NULL AND escalated_at <= $3")
                        .bind(tenant_id).bind(conversation_id).bind(sent_at).execute(tx.conn()).await?;
                }
            }
            "conversation.assignment_changed" => {
                let new_membership = payload
                    .get("newMembershipId")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Uuid::parse_str(s).ok());
                let old_membership = payload
                    .get("oldMembershipId")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Uuid::parse_str(s).ok());
                if old_membership.is_some() && old_membership != new_membership {
                    crate::queries::take_tenant_routing_lock_in_tx(&mut tx, tenant_id).await?;
                }
                relabel_reassignment_in_tx(
                    &mut tx,
                    tenant_id,
                    conversation_id,
                    new_membership,
                    runtime,
                )
                .await?;

                // Freed load: old assignee lost a conversation
                if old_membership.is_some() && old_membership != new_membership {
                    let present_ids = runtime.present_membership_ids_async(tenant_id).await;
                    routing::drain_any_in_tx(&mut tx, tenant_id, &present_ids, Uuid::nil()).await?;
                }
            }
            "conversation.message_status" => {
                runtime.broadcast(
                    tenant_id,
                    presence::Event::ConversationMessageStatus(payload.clone()),
                );
            }
            "sla.breached" => {
                runtime.broadcast(tenant_id, presence::Event::SlaBreached(payload.clone()));
            }
            _ => {}
        }
        Ok(())
    }
    .await;

    match result {
        Ok(()) if defer => {
            let rollback = tx.rollback().await;
            reschedule_escalation_event(
                pool,
                event_id,
                claim_token,
                "earlier conversation event has not been processed",
            )
            .await?;
            rollback?;
            Ok(true)
        }
        Ok(()) => {
            if let Err(error) = tx.commit().await {
                fail_escalation_event(pool, event_id, claim_token, attempts, &error.to_string())
                    .await?;
                return Err(error);
            }
            acknowledge_escalation_event(pool, event_id, claim_token).await?;
            Ok(true)
        }
        Err(e) => {
            let rollback = tx.rollback().await;
            fail_escalation_event(pool, event_id, claim_token, attempts, &e.to_string()).await?;
            if let Err(rollback_error) = rollback {
                error!(%rollback_error, %event_id, "escalation outbox rollback failed after event error");
            }
            Err(e)
        }
    }
}

// Longer than the worker's five-second error sleep so a persistently failing event does not
// become eligible again before the consumer has had a chance to process other tenants' work.
const ESCALATION_OUTBOX_RETRY_SECONDS: i64 = 30;

async fn begin_for_tenant_with_recovery<T>(
    pool: &sqlx::PgPool,
    event_id: Uuid,
    claim_token: Uuid,
    begin: impl Future<Output = sqlx::Result<T>>,
    attempts: i32,
) -> sqlx::Result<T> {
    match begin.await {
        Ok(value) => Ok(value),
        Err(error) => {
            fail_escalation_event(pool, event_id, claim_token, attempts, &error.to_string())
                .await?;
            Err(error)
        }
    }
}

async fn fail_escalation_event(
    pool: &sqlx::PgPool,
    event_id: Uuid,
    claim_token: Uuid,
    attempts: i32,
    error: &str,
) -> sqlx::Result<()> {
    if attempts >= 20 {
        let dead_lettered: bool =
            sqlx::query_scalar("SELECT xtenant.escalation_outbox_dead_letter($1, $2, $3)")
                .bind(event_id)
                .bind(claim_token)
                .bind(error)
                .fetch_one(pool)
                .await?;
        if dead_lettered {
            tracing::error!(%event_id, "escalation outbox event dead-lettered");
        } else {
            tracing::warn!(%event_id, "escalation outbox claim was lost before dead-lettering");
        }
        Ok(())
    } else {
        reschedule_escalation_event(pool, event_id, claim_token, error).await
    }
}

async fn reschedule_escalation_event(
    pool: &sqlx::PgPool,
    event_id: Uuid,
    claim_token: Uuid,
    error: &str,
) -> sqlx::Result<()> {
    sqlx::query("SELECT xtenant.outbox_reschedule($1, $2, now() + make_interval(secs => $3::double precision), $4)")
        .bind(event_id)
        .bind(claim_token)
        .bind(ESCALATION_OUTBOX_RETRY_SECONDS)
        .bind(error)
        .execute(pool)
        .await?;
    Ok(())
}

async fn acknowledge_escalation_event(
    pool: &sqlx::PgPool,
    event_id: Uuid,
    claim_token: Uuid,
) -> sqlx::Result<()> {
    match sqlx::query("SELECT xtenant.escalation_outbox_ack($1, $2)")
        .bind(event_id)
        .bind(claim_token)
        .execute(pool)
        .await
    {
        Ok(_) => Ok(()),
        Err(error) => {
            reschedule_escalation_event(pool, event_id, claim_token, &error.to_string()).await?;
            Err(error)
        }
    }
}

async fn close_active_escalation_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
    conversation_id: Uuid,
    cause: &str,
    occurred_at: chrono::DateTime<chrono::Utc>,
    runtime: &Arc<presence::Runtime>,
) -> sqlx::Result<()> {
    let escalation_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE escalations SET status = 'closed', closed_at = now(), resolution_due_at = NULL, sla_paused_at = NULL \
         WHERE tenant_id = $1 AND conversation_id = $2 AND status IN ('queued', 'assigned') AND escalated_at <= $3 \
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(occurred_at)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some(eid) = escalation_id {
        conversations::queries::set_escalated_in_tx(tx, tenant_id, conversation_id, None).await?;
        audit::record_escalation_closed(tx, None, tenant_id, eid, cause).await?;
        sqlx::query("INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at) VALUES ($1, 'notification', $2, $3, 'notification.resolved', $4, clock_timestamp())")
            .bind(kernel::ids::new_id())
            .bind(conversation_id)
            .bind(tenant_id.to_string())
            .bind(serde_json::json!({"tenantId":tenant_id,"subjectType":"conversation","subjectId":conversation_id,"resolvedByMembershipId":null,"kind":"sla.breached"}))
            .execute(&mut **tx).await?;
        let notification =
            presence::Event::EscalationRemoved(crate::model::EscalationRemovedEvent {
                v: 1,
                escalation_id: eid,
                cause: "closed".into(),
            });
        runtime.broadcast(tenant_id, notification);
    }
    Ok(())
}

async fn relabel_reassignment_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
    conversation_id: Uuid,
    new_membership_id: Option<Uuid>,
    runtime: &Arc<presence::Runtime>,
) -> sqlx::Result<()> {
    // Case 1: queued escalation → transition to assigned (CHECK requires all assignment columns)
    if let Some(mid) = new_membership_id {
        let queued: Option<(Uuid,)> = sqlx::query_as(
            "UPDATE escalations SET status = 'assigned', routing_reason = 'manual_reassignment', \
             assigned_membership_id = $1, assigned_at = now() \
             WHERE tenant_id = $2 AND conversation_id = $3 \
             AND status = 'queued' \
             RETURNING id",
        )
        .bind(mid)
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_optional(&mut **tx)
        .await?;

        if let Some((eid,)) = queued {
            queries::record_last_assignment_in_tx(tx, tenant_id, mid).await?;
            audit::record_escalation_assigned(
                tx,
                Uuid::nil(),
                tenant_id,
                eid,
                "manual_reassignment",
                &[],
                0,
                mid,
            )
            .await?;
            let notification =
                presence::Event::EscalationAssigned(crate::model::EscalationAssignedEvent {
                    v: 1,
                    escalation_id: eid,
                    conversation_id,
                    reason: String::new(),
                    routing_reason: crate::model::RoutingReason::ManualReassignment,
                    matched_skills: Vec::new(),
                    assigned_at: chrono::Utc::now(),
                });
            runtime.broadcast(tenant_id, notification);
            return Ok(());
        }
    }

    // Case 2: already-assigned escalation → relabel
    let escalation_id: Option<(Uuid,)> = sqlx::query_as(
        "UPDATE escalations SET routing_reason = 'manual_reassignment', \
         assigned_membership_id = COALESCE($3, assigned_membership_id), \
         assigned_at = COALESCE(assigned_at, now()) \
         WHERE tenant_id = $1 AND conversation_id = $2 \
         AND status = 'assigned' \
         AND (routing_reason IS DISTINCT FROM 'manual_reassignment' \
              OR ($3 IS NOT NULL AND assigned_membership_id IS DISTINCT FROM $3)) \
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(new_membership_id)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some((eid,)) = escalation_id {
        if let Some(mid) = new_membership_id {
            queries::record_last_assignment_in_tx(tx, tenant_id, mid).await?;
            audit::record_escalation_assigned(
                tx,
                Uuid::nil(),
                tenant_id,
                eid,
                "manual_reassignment",
                &[],
                0,
                mid,
            )
            .await?;
            let notification =
                presence::Event::EscalationAssigned(crate::model::EscalationAssignedEvent {
                    v: 1,
                    escalation_id: eid,
                    conversation_id,
                    reason: String::new(),
                    routing_reason: crate::model::RoutingReason::ManualReassignment,
                    matched_skills: Vec::new(),
                    assigned_at: chrono::Utc::now(),
                });
            runtime.broadcast(tenant_id, notification);
        }
    }
    Ok(())
}

pub async fn run_escalation_outbox_worker(
    pool: sqlx::PgPool,
    runtime: Arc<presence::Runtime>,
) -> ! {
    loop {
        match process_escalation_outbox_once(&pool, &runtime).await {
            Ok(true) => {}
            Ok(false) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => {
                error!(%e, "escalation outbox consumer error");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    #[serial_test::serial(escalations_db)]
    async fn begin_for_tenant_failure_reschedules_the_event_claim() {
        if std::env::var("REQUIRE_DB_TESTS").as_deref() != Ok("1")
            && std::env::var("DATABASE_URL").is_err()
        {
            eprintln!("skipping escalation claim recovery test: DATABASE_URL not set");
            return;
        }
        db::testing::migrate().await;
        let database_url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let pool = db::lazy_pool(&database_url, 2, Duration::from_secs(5));
        let seed = db::testing::seed_pool();
        let event_id = Uuid::new_v4();
        let claim_token = Uuid::new_v4();
        sqlx::query("INSERT INTO outbox_events (id,aggregate_type,aggregate_id,tenant_id,event_type,payload,created_at,claimed_at,claim_token) VALUES ($1,'conversation','test',$2,'conversation.human_reply',$3,now(),now(),$4)")
            .bind(event_id)
            .bind(Uuid::new_v4().to_string())
            .bind(serde_json::json!({"conversationId":Uuid::new_v4()}))
            .bind(claim_token)
            .execute(&seed)
            .await
            .expect("insert claimed outbox event");

        let result: sqlx::Result<()> = begin_for_tenant_with_recovery(
            &pool,
            event_id,
            claim_token,
            async { Err(sqlx::Error::Protocol("simulated begin failure".into())) },
            1,
        )
        .await;
        assert!(result.is_err());
        let state: (
            Option<chrono::DateTime<chrono::Utc>>,
            Option<Uuid>,
            chrono::DateTime<chrono::Utc>,
        ) = sqlx::query_as(
            "SELECT claimed_at,claim_token,available_at FROM outbox_events WHERE id=$1",
        )
        .bind(event_id)
        .fetch_one(&seed)
        .await
        .expect("read rescheduled claim");
        assert_eq!(state.0, None);
        assert_eq!(state.1, None);
        assert!(state.2 > chrono::Utc::now());
        sqlx::query("DELETE FROM outbox_events WHERE id=$1")
            .bind(event_id)
            .execute(&seed)
            .await
            .expect("remove test event");
        pool.close().await;
    }
}
