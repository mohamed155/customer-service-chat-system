use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

use crate::agent_config::{self, AgentConfigurationRow, EscalationRule};
use crate::agent_rules::{self, RuleMatch, BASELINE_ESCALATION_REASON};

/// The agent-configuration channel that governs a conversation channel.
///
/// Conversations started from the website chat widget carry the channel
/// `widget`, but the agent configuration catalog (`CATALOG_CHANNELS`) has no
/// such entry: the widget is the product's web chat, so it follows `web_chat`.
/// Every other channel maps to itself.
pub fn agent_channel(conversation_channel: &str) -> &str {
    match conversation_channel {
        "widget" => "web_chat",
        other => other,
    }
}

pub async fn process_agent_responder_once(
    pool: &PgPool,
    ai: &crate::AiService,
    ports: &crate::ports::AiPorts,
) -> sqlx::Result<bool> {
    // Phase A — Claim + Read (no long-held locks)

    // 1. Claim one unprocessed outbox_events row
    // uuid-v4-ok: claim token, not a key
    let claim_token = Uuid::new_v4();
    // Responder-specific retry semantics must not affect notification workers.
    let maybe_row: Option<(Uuid, Uuid, String, serde_json::Value, i32)> = sqlx::query_as(
        "SELECT id, tenant_id::uuid, event_type, payload, attempts \
         FROM xtenant.ai_responder_outbox_claim($1, $2)",
    )
    .bind(&["conversation.customer_message", "ai.tool_decision"][..])
    .bind(claim_token)
    .fetch_optional(pool)
    .await?;

    let (event_id, tenant_id, event_type, payload, attempts) = match maybe_row {
        Some(row) => row,
        None => return Ok(false),
    };

    let process_result: sqlx::Result<()> = async {

    // Handle ai.tool_decision events — dispatch to follow-up generation
    if event_type.as_str() == "ai.tool_decision" {
        let conversation_id: Uuid = payload["conversationId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| {
                sqlx::Error::Protocol("missing conversationId in ai.tool_decision payload".into())
            })?;

        let tool_request_id: Uuid = payload["toolRequestId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| {
                sqlx::Error::Protocol("missing toolRequestId in ai.tool_decision payload".into())
            })?;

        let outcome = payload["outcome"].as_str().unwrap_or("");
        if !matches!(outcome, "approved" | "denied" | "expired") {
            return Err(sqlx::Error::Protocol("missing or invalid outcome in ai.tool_decision payload".into()));
        }

        crate::engine::run_followup_generation(
            pool,
            ai,
            ports,
            tenant_id,
            conversation_id,
            tool_request_id,
            event_id,
            outcome,
        )
        .await?;
        return Ok(());
    }

    let conversation_id: Uuid = payload["conversation_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| sqlx::Error::Protocol("missing conversation_id in outbox payload".into()))?;

    let message_id: Uuid = payload["message_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| sqlx::Error::Protocol("missing message_id in outbox payload".into()))?;

    let channel: String = payload["channel"].as_str().unwrap_or("").to_string();
    if channel.is_empty() {
        return Err(sqlx::Error::Protocol("missing channel in outbox payload".into()));
    }

    // 2a. Claim-time coalescing: delete older unclaimed events for the same
    // conversation (their content is already in the history the engine loads)
    sqlx::query("SELECT xtenant.outbox_coalesce_customer_messages($1, $2)")
        .bind(conversation_id)
        .bind(event_id)
        .execute(pool)
        .await?;

    // 2b. Load live agent config
    let live_config = agent_config::load_live(pool, tenant_id).await?;

    let (row, is_platform_persona) = match live_config {
        Some(cfg) => (cfg, false),
        None => {
            // 3. Unconfigured tenant
            let state =
                conversations::queries::conversation_ai_state(pool, tenant_id, conversation_id)
                    .await?;
            let (status, ai_handling) = match state {
                Some(s) => s,
                None => {
                    // Conversation not found — delete event
                    ack_event(pool, tenant_id, event_id).await?;
                    return Ok(());
                }
            };

            if matches!(status.as_str(), "resolved" | "closed")
                || ai_handling.as_deref() == Some("human")
            {
                ack_event(pool, tenant_id, event_id).await?;
                return Ok(());
            }

            if ai_handling.is_none() {
                if !conversations::queries::has_system_message(pool, tenant_id, conversation_id)
                    .await?
                {
                    let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
                    let ack_mid = conversations::queries::insert_auto_ack_in_tx(
                        &mut tx,
                        tenant_id,
                        conversation_id,
                        "Thank you for your message. A team member will be with you shortly.",
                    )
                    .await?;
                    if channel == "whatsapp" {
                        conversations::outbox::emit_whatsapp_outbound_in_tx(
                            &mut tx,
                            tenant_id,
                            conversation_id,
                            ack_mid,
                        )
                        .await?;
                    }
                    ack_in_tx(&mut tx, event_id).await?;
                    tx.commit().await?;
                } else {
                    ack_event(pool, tenant_id, event_id).await?;
                }
                return Ok(());
            }

            // ai_handling = 'platform_ai' — use a platform default persona
            let platform_row = AgentConfigurationRow {
                id: Uuid::nil(),
                tenant_id,
                name: "Assistant".into(),
                is_default: false,
                avatar_kind: "none".into(),
                avatar_preset: None,
                tone: "professional".into(),
                business_rules: serde_json::Value::Array(Vec::new()),
                escalation_rules: serde_json::Value::Array(Vec::new()),
                enabled_channels: serde_json::Value::Array(Vec::new()),
                provider: None,
                model: None,
                version: 0,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                deleted_at: None,
            };
            (platform_row, true)
        }
    };

    // 4. Configured tenant — gates
    if !is_platform_persona {
        // Gate on channel
        let channels: Vec<String> =
            serde_json::from_value(row.enabled_channels.clone()).unwrap_or_default();
        if channels.is_empty() || !channels.iter().any(|c| c == agent_channel(&channel)) {
            ack_event(pool, tenant_id, event_id).await?;
            return Ok(());
        }

        // Gate on conversation state
        let state =
            conversations::queries::conversation_ai_state(pool, tenant_id, conversation_id).await?;
        if let Some((status, _)) = state {
            if matches!(status.as_str(), "resolved" | "closed") {
                ack_event(pool, tenant_id, event_id).await?;
                return Ok(());
            }
        }

        if ports
            .escalation
            .has_open_escalation(pool, tenant_id, conversation_id)
            .await?
        {
            record_open_escalation_and_ack(pool, tenant_id, conversation_id, message_id, event_id)
                .await?;
            return Ok(());
        }

        // Get message body
        let body = conversations::queries::message_body(pool, tenant_id, message_id).await?;
        let body = match body {
            Some(b) => b,
            None => {
                ack_event(pool, tenant_id, event_id).await?;
                return Ok(());
            }
        };

        // Parse escalation rules and evaluate
        let rules: Vec<EscalationRule> =
            serde_json::from_value(row.escalation_rules.clone()).unwrap_or_default();
        let rule_match = agent_rules::evaluate(&body, &rules);

        match rule_match {
            RuleMatch::Baseline => {
                let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
                sqlx::query("SAVEPOINT responder_rule_escalation")
                    .execute(tx.conn())
                    .await?;
                let outcome = ports
                    .escalation
                    .route_new_escalation(
                        &mut tx,
                        tenant_id,
                        conversation_id,
                        BASELINE_ESCALATION_REASON,
                        &[],
                        Uuid::nil(),
                    )
                    .await;
                release_expected_escalation_conflict(&mut tx, &outcome).await?;
                // Cancel any pending tool requests for this conversation
                let ids = ports
                    .tools
                    .cancel_pending(&mut tx, tenant_id, conversation_id)
                    .await?;
                for id in &ids {
                    let updated_ev = crate::ports::ToolRequestUpdated {
                        id: *id,
                        conversation_id,
                        status: "cancelled".into(),
                        decided_by_display_name: None,
                        duration_ms: None,
                        has_result: false,
                        error: None,
                    };
                    ports.realtime.publish(
                        tenant_id,
                        crate::ports::AiRealtimeEvent::ToolRequestUpdated(updated_ev),
                    );
                }
                handle_routing_outcome(outcome, tx, pool, tenant_id, event_id).await?;
                return Ok(());
            }
            RuleMatch::Tenant {
                rule_name,
                required_skill_ids,
                ..
            } => {
                let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
                sqlx::query("SAVEPOINT responder_rule_escalation")
                    .execute(tx.conn())
                    .await?;
                let outcome = ports
                    .escalation
                    .route_new_escalation(
                        &mut tx,
                        tenant_id,
                        conversation_id,
                        &rule_name,
                        &required_skill_ids,
                        Uuid::nil(),
                    )
                    .await;
                release_expected_escalation_conflict(&mut tx, &outcome).await?;
                // Cancel any pending tool requests for this conversation
                let ids = ports
                    .tools
                    .cancel_pending(&mut tx, tenant_id, conversation_id)
                    .await?;
                for id in &ids {
                        let updated_ev = crate::ports::ToolRequestUpdated {
                            id: *id,
                            conversation_id,
                            status: "cancelled".into(),
                            decided_by_display_name: None,
                            duration_ms: None,
                            has_result: false,
                            error: None,
                        };
                        ports.realtime.publish(
                            tenant_id,
                            crate::ports::AiRealtimeEvent::ToolRequestUpdated(updated_ev),
                        );
                }
                handle_routing_outcome(outcome, tx, pool, tenant_id, event_id).await?;
                return Ok(());
            }
            RuleMatch::None => {}
        }
    }

    // The platform-persona path has no configured-rule block above, but it still
    // respects the open-escalation gate before the abuse guard.
    if is_platform_persona
        && ports
            .escalation
            .has_open_escalation(pool, tenant_id, conversation_id)
            .await?
    {
        record_open_escalation_and_ack(pool, tenant_id, conversation_id, message_id, event_id)
            .await?;
        return Ok(());
    }

    // Abuse settings are loaded only after the existing human/escalation and
    // channel/state gates, and before billing or any embedding/provider work.
    let abuse_settings = crate::infrastructure::guardrail_settings::load(pool, tenant_id).await?;
    if let Some(body) = conversations::queries::message_body(pool, tenant_id, message_id).await? {
        if crate::application::abuse_guard::handle(
            pool,
            ports,
            crate::application::abuse_guard::AbuseGuardContext {
                tenant_id,
                conversation_id,
                message_id,
                event_id,
                channel: &channel,
                body: &body,
                settings: &abuse_settings,
            },
        )
        .await?
        {
            return Ok(());
        }
    }

    if !is_platform_persona {
        let decision = billing::enforcement::check(pool, tenant_id).await?;
        if !decision.allowed {
            tracing::info!(?tenant_id, reason = ?decision.reason, "agent responder: billing gate paused AI reply");
            ack_event(pool, tenant_id, event_id).await?;
            return Ok(());
        }
    }

    // Phase B + C — Delegate to the engine
    if tool_already_requested(pool, ports, tenant_id, conversation_id, message_id).await? {
        return Err(sqlx::Error::Protocol(
            "tool request already exists; terminal fallback required".into(),
        ));
    }
    let generation_result = crate::engine::run_generation(
        pool,
        ai,
        ports,
        tenant_id,
        conversation_id,
        message_id,
        event_id,
        &row,
        is_platform_persona,
        &channel,
    ).await;
    if let Err(error) = generation_result {
        if tool_already_requested(pool, ports, tenant_id, conversation_id, message_id).await? {
            return Err(sqlx::Error::Protocol(
                "tool request already exists; terminal fallback required".into(),
            ));
        }
        return Err(error);
    }

    Ok(())
    }.await;

    match process_result {
        Ok(()) => Ok(true),
        Err(error) => {
            let detail = error.to_string();
            // Matched on the variant: its `Display` adds a prefix in front of this message.
            let malformed = matches!(
                &error,
                sqlx::Error::Protocol(message)
                    if message.starts_with("missing ") && message.contains("payload")
            );
            if malformed {
                let dead: bool = sqlx::query_scalar(
                    "SELECT xtenant.ai_responder_outbox_dead_letter($1, $2, $3)",
                )
                .bind(event_id)
                .bind(claim_token)
                .bind(&detail)
                .fetch_one(pool)
                .await?;
                if !dead {
                    tracing::warn!(%event_id, "AI responder lost malformed event claim");
                }
                return Err(error);
            }
            if attempts >= 20 {
                tracing::error!(%event_id, attempts, error = %detail, "AI responder event exhausted retries; dead-lettering");
                let dead: bool = sqlx::query_scalar(
                    "SELECT xtenant.ai_responder_outbox_dead_letter($1, $2, $3)",
                )
                .bind(event_id)
                .bind(claim_token)
                .bind(&detail)
                .fetch_one(pool)
                .await?;
                if !dead {
                    tracing::warn!(%event_id, "AI responder lost exhausted event claim");
                } else if let Some(conversation_id) = payload_conversation_id(&payload) {
                    crate::outbox::emit_response_failed(
                        pool,
                        tenant_id,
                        conversation_id,
                        chrono::Utc::now(),
                    )
                    .await;
                }
                return Err(error);
            }
            // Follow-up events may safely retry generation after the approved tool has reached
            // a terminal state: run_followup_generation gates execution with mark_executing and
            // reuses the persisted result when the claim has already been consumed.
            let tool_request_exists =
                event_type != "ai.tool_decision" && detail.contains("tool request already exists");
            if tool_request_exists {
                match provider_unavailable_fallback(
                    pool,
                    ports,
                    tenant_id,
                    &payload,
                    event_id,
                    claim_token,
                )
                .await
                {
                    Ok(()) => return Err(error),
                    Err(fallback_error) => {
                        tracing::error!(%fallback_error, %event_id, attempts, "AI responder terminal fallback after tool execution failed")
                    }
                }
            }
            if attempts >= 5 && !tool_request_exists {
                if let Err(fallback_error) = provider_unavailable_fallback(
                    pool,
                    ports,
                    tenant_id,
                    &payload,
                    event_id,
                    claim_token,
                )
                .await
                {
                    tracing::error!(%fallback_error, %event_id, attempts, "AI responder terminal fallback failed");
                } else {
                    return Err(error);
                }
            }
            let backoff = 5_i64 * (1_i64 << attempts.saturating_sub(1).min(3));
            let rescheduled: bool = sqlx::query_scalar(
                "SELECT xtenant.outbox_reschedule($1, $2, now() + make_interval(secs => $3::double precision), $4)",
            ).bind(event_id).bind(claim_token).bind(backoff as f64).bind(&detail).fetch_one(pool).await?;
            if !rescheduled {
                tracing::warn!(%event_id, "AI responder lost event claim while rescheduling");
            }
            Err(error)
        }
    }
}

/// Whether any generation answering this message has asked for a tool. Such a message is never
/// generated again: the tool may already have acted.
async fn tool_already_requested(
    pool: &PgPool,
    ports: &crate::ports::AiPorts,
    tenant_id: Uuid,
    conversation_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<bool> {
    // Read in the tenant's Unit of Work: without it Row-Level Security returns no rows.
    let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let generation_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM ai_generations \
         WHERE tenant_id = $1 AND conversation_id = $2 AND trigger_message_id = $3",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .bind(message_id)
    .fetch_all(tx.conn())
    .await?;
    drop(tx);
    for generation_id in generation_ids {
        if ports
            .tools
            .has_request_for_generation(pool, generation_id, tenant_id)
            .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn record_open_escalation_and_ack(
    pool: &PgPool,
    tenant_id: Uuid,
    conversation_id: Uuid,
    message_id: Uuid,
    event_id: Uuid,
) -> sqlx::Result<()> {
    let rec = crate::generation_record::GenerationRecord {
        id: kernel::ids::new_id(),
        tenant_id,
        conversation_id,
        trigger_message_id: message_id,
        response_message_id: None,
        usage_record_id: None,
        provider: None,
        model: None,
        outcome: crate::generation_record::GenerationOutcome::CancelledEscalation,
        error_category: None,
        attempts: 0,
        continuation_used: false,
        retrieval_chunk_count: 0,
        retrieval_top_similarity: None,
        retrieval_degraded: false,
        confidence_score: None,
        latency_ms: 0,
        request_id: None,
        created_at: Some(chrono::Utc::now()),
    };
    crate::generation_record::insert(pool, &rec).await?;
    ack_event(pool, tenant_id, event_id).await?;
    Ok(())
}

async fn ack_in_tx(tx: &mut db::UnitOfWork, event_id: Uuid) -> sqlx::Result<()> {
    let acked: bool = sqlx::query_scalar("SELECT xtenant.outbox_ack($1)")
        .bind(event_id)
        .fetch_one(tx.conn())
        .await?;
    if !acked {
        return Err(sqlx::Error::Protocol(
            "responder event was already handled".into(),
        ));
    }
    Ok(())
}

async fn ack_event(pool: &PgPool, tenant_id: Uuid, event_id: Uuid) -> sqlx::Result<()> {
    let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    ack_in_tx(&mut tx, event_id).await?;
    tx.commit().await
}

async fn provider_unavailable_fallback(
    pool: &PgPool,
    ports: &crate::ports::AiPorts,
    tenant_id: Uuid,
    payload: &serde_json::Value,
    event_id: Uuid,
    claim_token: Uuid,
) -> sqlx::Result<()> {
    let conversation_id = payload_conversation_id(payload).ok_or_else(|| {
        sqlx::Error::Protocol("missing conversation id in responder fallback payload".into())
    })?;
    let generation_id = kernel::ids::new_id();
    let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    ports.escalation.lock_routing(&mut tx, tenant_id).await?;
    let state =
        conversations::queries::conversation_ai_state_in_tx(tx.conn(), tenant_id, conversation_id)
            .await?;
    let active = state.as_ref().is_some_and(|(status, handling)| {
        !matches!(status.as_str(), "resolved" | "closed") && handling.as_deref() != Some("human")
    });
    let mut cancelled = Vec::new();
    let message_id = if active {
        let message_id = conversations::queries::insert_fallback_in_tx(
            &mut tx, tenant_id, conversation_id,
            "I'm sorry — I'm having trouble responding right now. A team member will follow up shortly.",
        ).await?;
        let channel =
            conversations::queries::conversation_row_in_tx(&mut tx, tenant_id, conversation_id)
                .await?
                .map(|row| row.channel)
                .unwrap_or_default();
        if channel == "whatsapp" {
            conversations::outbox::emit_whatsapp_outbound_in_tx(
                &mut tx,
                tenant_id,
                conversation_id,
                message_id,
            )
            .await?;
        }
        if !ports
            .escalation
            .has_open_escalation_in_tx(&mut tx, tenant_id, conversation_id)
            .await?
        {
            sqlx::query("SAVEPOINT responder_unavailable_escalation")
                .execute(tx.conn())
                .await?;
            match ports
                .escalation
                .route_new_escalation(
                    &mut tx,
                    tenant_id,
                    conversation_id,
                    "AI assistant unavailable",
                    &[],
                    Uuid::nil(),
                )
                .await
            {
                Ok(_) => {
                    sqlx::query("RELEASE SAVEPOINT responder_unavailable_escalation")
                        .execute(tx.conn())
                        .await?;
                }
                Err(
                    crate::ports::EscalationError::Duplicate
                    | crate::ports::EscalationError::InvalidState
                    | crate::ports::EscalationError::ConversationNotFound,
                ) => {
                    sqlx::query("ROLLBACK TO SAVEPOINT responder_unavailable_escalation")
                        .execute(tx.conn())
                        .await?;
                    sqlx::query("RELEASE SAVEPOINT responder_unavailable_escalation")
                        .execute(tx.conn())
                        .await?;
                }
                Err(crate::ports::EscalationError::Internal(error)) => {
                    return Err(sqlx::Error::Protocol(error))
                }
            }
        }
        cancelled = ports
            .tools
            .cancel_pending(&mut tx, tenant_id, conversation_id)
            .await?;
        Some(message_id)
    } else {
        None
    };
    let dead: bool =
        sqlx::query_scalar("SELECT xtenant.ai_responder_outbox_dead_letter($1, $2, $3)")
            .bind(event_id)
            .bind(claim_token)
            .bind("responder attempt limit reached")
            .fetch_one(tx.conn())
            .await?;
    if !dead {
        return Err(sqlx::Error::Protocol(
            "responder fallback lost event claim".into(),
        ));
    }
    tx.commit().await?;

    // Published after the commit, so nobody is told about a change that did not happen.
    for id in cancelled {
        ports.realtime.publish(
            tenant_id,
            crate::ports::AiRealtimeEvent::ToolRequestUpdated(crate::ports::ToolRequestUpdated {
                id,
                conversation_id,
                status: "cancelled".into(),
                decided_by_display_name: None,
                duration_ms: None,
                has_result: false,
                error: None,
            }),
        );
    }
    if let Some(message_id) = message_id {
        if let Some(trigger_message_id) = payload
            .get("message_id")
            .or_else(|| payload.get("messageId"))
            .and_then(|value| value.as_str())
            .and_then(|value| Uuid::parse_str(value).ok())
        {
            ports.realtime.publish(
                tenant_id,
                crate::ports::AiRealtimeEvent::Started(crate::ports::GenerationStarted {
                    conversation_id,
                    generation_id,
                    trigger_message_id,
                    started_at: chrono::Utc::now(),
                }),
            );
        }
        ports.realtime.publish(
            tenant_id,
            crate::ports::AiRealtimeEvent::Completed(crate::ports::GenerationCompleted {
                conversation_id,
                generation_id,
                message: serde_json::json!({
                    "id": message_id,
                    "kind": "system",
                    "body": "I'm sorry — I'm having trouble responding right now. A team member will follow up shortly.",
                    "createdAt": chrono::Utc::now(),
                }),
            }),
        );
        ports.realtime.publish(
            tenant_id,
            crate::ports::AiRealtimeEvent::Failed(crate::ports::GenerationFailed {
                conversation_id,
                generation_id,
                category: crate::ports::FailureCategory::Unavailable,
            }),
        );
    }
    if active {
        crate::outbox::emit_response_failed(pool, tenant_id, conversation_id, chrono::Utc::now())
            .await;
    }
    Ok(())
}

fn payload_conversation_id(payload: &serde_json::Value) -> Option<Uuid> {
    payload
        .get("conversation_id")
        .or_else(|| payload.get("conversationId"))
        .and_then(|value| value.as_str())
        .and_then(|value| Uuid::parse_str(value).ok())
}

async fn release_expected_escalation_conflict(
    tx: &mut db::UnitOfWork,
    outcome: &Result<serde_json::Value, crate::ports::EscalationError>,
) -> sqlx::Result<()> {
    if matches!(
        outcome,
        Err(crate::ports::EscalationError::Duplicate
            | crate::ports::EscalationError::InvalidState
            | crate::ports::EscalationError::ConversationNotFound)
    ) {
        sqlx::query("ROLLBACK TO SAVEPOINT responder_rule_escalation")
            .execute(tx.conn())
            .await?;
    }
    sqlx::query("RELEASE SAVEPOINT responder_rule_escalation")
        .execute(tx.conn())
        .await?;
    Ok(())
}

async fn handle_routing_outcome(
    outcome: Result<serde_json::Value, crate::ports::EscalationError>,
    mut tx: db::UnitOfWork,
    pool: &PgPool,
    tenant_id: Uuid,
    event_id: Uuid,
) -> sqlx::Result<()> {
    match outcome {
        Ok(_)
        | Err(
            crate::ports::EscalationError::InvalidState
            | crate::ports::EscalationError::ConversationNotFound,
        ) => {
            ack_in_tx(&mut tx, event_id).await?;
            tx.commit().await
        }
        Err(crate::ports::EscalationError::Duplicate) => {
            tx.rollback().await?;
            ack_event(pool, tenant_id, event_id).await
        }
        Err(e @ crate::ports::EscalationError::Internal(_)) => {
            tracing::warn!(?e, "agent responder: escalation routing failed");
            let _ = tx.rollback().await;
            Err(sqlx::Error::Protocol(e.to_string()))
        }
    }
}

pub async fn run_agent_responder_worker(
    pool: PgPool,
    ai: crate::AiService,
    ports: crate::ports::AiPorts,
) -> ! {
    loop {
        match process_agent_responder_once(&pool, &ai, &ports).await {
            Ok(true) => {}
            Ok(false) => tokio::time::sleep(Duration::from_secs(1)).await,
            Err(e) => {
                tracing::error!(%e, "agent responder consumer error");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::agent_channel;

    #[test]
    fn widget_conversations_follow_the_web_chat_agent_channel() {
        assert_eq!(agent_channel("widget"), "web_chat");
    }

    #[test]
    fn other_channels_map_to_themselves() {
        for channel in ["email", "phone", "web_chat", "whatsapp", "telegram", ""] {
            assert_eq!(agent_channel(channel), channel);
        }
    }

    #[test]
    fn every_conversation_channel_has_a_catalog_entry() {
        // Conversation channels come from the CHECK constraint (plus 'widget');
        // each must resolve to a channel an agent can enable.
        for channel in [
            "email", "phone", "web_chat", "whatsapp", "telegram", "widget",
        ] {
            assert!(
                crate::agent_config::CATALOG_CHANNELS.contains(&agent_channel(channel)),
                "{channel} has no agent channel"
            );
        }
    }
}
