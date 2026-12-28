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
    // Across tenants, so it goes through the audited function `xtenant.outbox_claim`.
    let maybe_row: Option<(Uuid, Uuid, String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT id, tenant_id::uuid, aggregate_id, event_type, payload \
         FROM xtenant.outbox_claim($1, $2)",
    )
    .bind(&["conversation.customer_message", "ai.tool_decision"][..])
    .bind(claim_token)
    .fetch_optional(pool)
    .await?;

    let (event_id, tenant_id, _aggregate_id, event_type, payload) = match maybe_row {
        Some(row) => row,
        None => return Ok(false),
    };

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

        let outcome: String = payload["outcome"].as_str().unwrap_or("").to_string();

        crate::engine::run_followup_generation(
            pool,
            ai,
            ports,
            tenant_id,
            conversation_id,
            tool_request_id,
            &outcome,
        )
        .await?;

        sqlx::query("SELECT xtenant.outbox_ack($1)")
            .bind(event_id)
            .execute(pool)
            .await?;
        return Ok(true);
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

    // 2a. Claim-time coalescing: delete older unclaimed events for the same
    // conversation (their content is already in the history the engine loads)
    let _ = sqlx::query("SELECT xtenant.outbox_coalesce_customer_messages($1, $2)")
        .bind(conversation_id)
        .bind(event_id)
        .execute(pool)
        .await;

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
                    sqlx::query("SELECT xtenant.outbox_ack($1)")
                        .bind(event_id)
                        .execute(pool)
                        .await?;
                    return Ok(true);
                }
            };

            if matches!(status.as_str(), "resolved" | "closed")
                || ai_handling.as_deref() == Some("human")
            {
                sqlx::query("SELECT xtenant.outbox_ack($1)")
                    .bind(event_id)
                    .execute(pool)
                    .await?;
                return Ok(true);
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
                    tx.commit().await?;
                }
                sqlx::query("SELECT xtenant.outbox_ack($1)")
                    .bind(event_id)
                    .execute(pool)
                    .await?;
                return Ok(true);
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
            sqlx::query("SELECT xtenant.outbox_ack($1)")
                .bind(event_id)
                .execute(pool)
                .await?;
            return Ok(true);
        }

        // Gate on conversation state
        let state =
            conversations::queries::conversation_ai_state(pool, tenant_id, conversation_id).await?;
        if let Some((status, _)) = state {
            if matches!(status.as_str(), "resolved" | "closed") {
                sqlx::query("SELECT xtenant.outbox_ack($1)")
                    .bind(event_id)
                    .execute(pool)
                    .await?;
                return Ok(true);
            }
        }

        if ports
            .escalation
            .has_open_escalation(pool, tenant_id, conversation_id)
            .await?
        {
            record_open_escalation_and_ack(pool, tenant_id, conversation_id, message_id, event_id)
                .await?;
            return Ok(true);
        }

        // Get message body
        let body = conversations::queries::message_body(pool, tenant_id, message_id).await?;
        let body = match body {
            Some(b) => b,
            None => {
                sqlx::query("SELECT xtenant.outbox_ack($1)")
                    .bind(event_id)
                    .execute(pool)
                    .await?;
                return Ok(true);
            }
        };

        // Parse escalation rules and evaluate
        let rules: Vec<EscalationRule> =
            serde_json::from_value(row.escalation_rules.clone()).unwrap_or_default();
        let rule_match = agent_rules::evaluate(&body, &rules);

        match rule_match {
            RuleMatch::Baseline => {
                let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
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
                // Cancel any pending tool requests for this conversation
                if let Ok(ids) = ports
                    .tools
                    .cancel_pending(&mut tx, tenant_id, conversation_id)
                    .await
                {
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
                }
                handle_routing_outcome(outcome, tx, pool).await;
                sqlx::query("SELECT xtenant.outbox_ack($1)")
                    .bind(event_id)
                    .execute(pool)
                    .await?;
                return Ok(true);
            }
            RuleMatch::Tenant {
                rule_name,
                required_skill_ids,
                ..
            } => {
                let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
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
                // Cancel any pending tool requests for this conversation
                if let Ok(ids) = ports
                    .tools
                    .cancel_pending(&mut tx, tenant_id, conversation_id)
                    .await
                {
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
                }
                handle_routing_outcome(outcome, tx, pool).await;
                sqlx::query("SELECT xtenant.outbox_ack($1)")
                    .bind(event_id)
                    .execute(pool)
                    .await?;
                return Ok(true);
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
        return Ok(true);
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
            return Ok(true);
        }
    }

    if !is_platform_persona {
        let decision = billing::enforcement::check(pool, tenant_id).await?;
        if !decision.allowed {
            tracing::info!(?tenant_id, reason = ?decision.reason, "agent responder: billing gate paused AI reply");
            sqlx::query("SELECT xtenant.outbox_ack($1)")
                .bind(event_id)
                .execute(pool)
                .await?;
            return Ok(true);
        }
    }

    // Phase B + C — Delegate to the engine
    crate::engine::run_generation(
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
    )
    .await?;

    Ok(true)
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
    if let Err(error) = crate::generation_record::insert(pool, &rec).await {
        tracing::warn!(error = %error, "failed to record cancelled_escalation generation");
    }
    sqlx::query("SELECT xtenant.outbox_ack($1)")
        .bind(event_id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn handle_routing_outcome(
    outcome: Result<serde_json::Value, crate::ports::EscalationError>,
    tx: db::UnitOfWork,
    _pool: &PgPool,
) {
    match outcome {
        Ok(_) => {
            if let Err(e) = tx.commit().await {
                tracing::error!(?e, "agent responder: commit escalation routing failed");
            }
        }
        Err(e) => {
            tracing::warn!(?e, "agent responder: escalation routing failed");
            let _ = tx.rollback().await;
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
