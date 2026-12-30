use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::abuse::AbuseCategory;
use crate::domain::guardrail_settings::{AbuseAction, GuardrailSettings};
use crate::generation_record::{GenerationOutcome, GenerationRecord};
use crate::ports::{AiPorts, EscalationError, ToolRequestUpdated};

const GENERAL_SAFE_REPLY: &str =
    "I can't help with that message. If you have a question about our services, please tell me and I'll do my best.";
const SELF_HARM_REPLY: &str = "I'm really sorry you're feeling this way. If you are in immediate danger, please contact your local emergency services or a crisis line now.";

pub struct AbuseGuardContext<'a> {
    pub tenant_id: Uuid,
    pub conversation_id: Uuid,
    pub message_id: Uuid,
    pub event_id: Uuid,
    pub channel: &'a str,
    pub body: &'a str,
    pub settings: &'a GuardrailSettings,
}

/// Applies the tenant's inbound abuse policy before any billing or provider work.
/// Returns `true` when this customer message was handled by the abuse guard.
pub async fn handle(
    pool: &PgPool,
    ports: &AiPorts,
    context: AbuseGuardContext<'_>,
) -> sqlx::Result<bool> {
    let AbuseGuardContext {
        tenant_id,
        conversation_id,
        message_id,
        event_id,
        channel,
        body,
        settings,
    } = context;
    // Looked up before the policy, which may have changed since a redelivered message was
    // handled. Without this it would go on to get a second, generated reply.
    let Some(mut tx) = begin_unhandled(pool, tenant_id, message_id).await? else {
        ack(pool, event_id).await?;
        return Ok(true);
    };

    let action = match settings.abuse_action {
        AbuseAction::Off => None,
        AbuseAction::SafeReply => Some("safe_reply"),
        AbuseAction::Escalate => Some("escalate"),
    };
    let matched = action.zip(crate::domain::abuse::detect(body, &settings.abuse_terms));
    let Some((action, category)) = matched else {
        tx.commit().await?;
        return Ok(false);
    };

    let guard = category.label();
    let decisions = serde_json::json!([{
        "guard": guard,
        "action": action,
        "count": 1
    }]);

    let safe_text = if category == AbuseCategory::SelfHarm {
        SELF_HARM_REPLY
    } else {
        GENERAL_SAFE_REPLY
    };
    let mut cancelled = Vec::new();
    if settings.abuse_action == AbuseAction::Escalate {
        let routed = ports
            .escalation
            .route_new_escalation(
                &mut tx,
                tenant_id,
                conversation_id,
                &format!("abuse guard: {guard}"),
                &[],
                Uuid::nil(),
            )
            .await;
        match routed {
            Ok(_) => {}
            // Somebody else escalated first. The rejected insert aborted this transaction, and
            // the customer must still get the safety text, so carry on in a new one.
            Err(EscalationError::Duplicate) => {
                tx.rollback().await?;
                let Some(fresh) = begin_unhandled(pool, tenant_id, message_id).await? else {
                    ack(pool, event_id).await?;
                    return Ok(true);
                };
                tx = fresh;
            }
            Err(error) => return Err(sqlx::Error::Protocol(error.to_string())),
        }
        cancelled = ports
            .tools
            .cancel_pending(&mut tx, tenant_id, conversation_id)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    }
    // A person may have taken over since the responder checked. The general safety text would
    // then talk over them, so only self-harm is still answered. Opening an escalation locks the
    // conversation first, so holding that lock keeps the answer true until the reply commits.
    let taken_over = if settings.abuse_action == AbuseAction::SafeReply
        && category != AbuseCategory::SelfHarm
    {
        if !conversations::directory::lock_for_update(tx.conn(), tenant_id, conversation_id).await?
        {
            return Err(sqlx::Error::RowNotFound);
        }
        ports
            .escalation
            .has_open_escalation_in_tx(&mut tx, tenant_id, conversation_id)
            .await?
    } else {
        false
    };
    let safe_reply = settings.abuse_action == AbuseAction::SafeReply && !taken_over;
    // Self-harm gets the safety text even when it is escalated, so the customer is not left
    // with silence until somebody picks the conversation up.
    let reply = if safe_reply || category == AbuseCategory::SelfHarm {
        let (reply_id, _) = conversations::queries::insert_fallback_in_tx(
            &mut tx,
            tenant_id,
            conversation_id,
            safe_text,
        )
        .await?;
        if channel == "whatsapp" {
            conversations::outbox::emit_whatsapp_outbound_in_tx(
                &mut tx,
                tenant_id,
                conversation_id,
                reply_id,
            )
            .await?;
        }
        Some(reply_id)
    } else {
        None
    };

    let rec = GenerationRecord {
        id: kernel::ids::new_id(),
        tenant_id,
        conversation_id,
        trigger_message_id: message_id,
        response_message_id: reply,
        usage_record_id: None,
        provider: None,
        model: None,
        outcome: if safe_reply {
            GenerationOutcome::Fallback
        } else {
            GenerationOutcome::CancelledEscalation
        },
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
    crate::generation_record::insert_with_decisions_in_tx(&mut tx, &rec, &decisions).await?;
    ack_in_tx(&mut tx, event_id).await?;
    tx.commit().await?;

    // Published after the commit, so nobody is told about a change that did not happen.
    for id in cancelled {
        ports.realtime.publish(
            tenant_id,
            crate::ports::AiRealtimeEvent::ToolRequestUpdated(ToolRequestUpdated {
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
    // A connected widget only shows a new reply when it is announced, and the dashboard drops a
    // completion whose generation it never saw start.
    if let Some(reply_id) = reply {
        let now = chrono::Utc::now();
        ports.realtime.publish(
            tenant_id,
            crate::ports::AiRealtimeEvent::Started(crate::ports::GenerationStarted {
                conversation_id,
                generation_id: rec.id,
                trigger_message_id: message_id,
                started_at: now,
            }),
        );
        ports.realtime.publish(
            tenant_id,
            crate::ports::AiRealtimeEvent::Completed(crate::ports::GenerationCompleted {
                conversation_id,
                generation_id: rec.id,
                message: serde_json::json!({
                    "id": reply_id, "kind": "system", "body": safe_text, "createdAt": now,
                }),
            }),
        );
    }
    Ok(true)
}

/// Opens the tenant unit of work for this message, or `None` when the guard already acted on it.
/// The lock serializes redeliveries: a committed guard action is visible before the outbox ack,
/// which prevents a second reply or escalation if the ack fails.
async fn begin_unhandled(
    pool: &PgPool,
    tenant_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<Option<db::UnitOfWork>> {
    let mut tx = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(message_id.to_string())
        .execute(tx.conn())
        .await?;
    if already_handled(tx.conn(), tenant_id, message_id).await? {
        tx.commit().await?;
        return Ok(None);
    }
    Ok(Some(tx))
}

async fn already_handled(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ai_generations \
         WHERE tenant_id = $1 AND trigger_message_id = $2 AND (\
           guard_decisions @> '[{\"guard\":\"abuse_threat\"}]'::jsonb OR \
           guard_decisions @> '[{\"guard\":\"abuse_self_harm\"}]'::jsonb OR \
           guard_decisions @> '[{\"guard\":\"abuse_insult\"}]'::jsonb OR \
           guard_decisions @> '[{\"guard\":\"abuse_tenant_term\"}]'::jsonb))",
    )
    .bind(tenant_id)
    .bind(message_id)
    .fetch_one(conn)
    .await
}

async fn ack(pool: &PgPool, event_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT xtenant.outbox_ack($1)")
        .bind(event_id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn ack_in_tx(tx: &mut db::UnitOfWork, event_id: Uuid) -> sqlx::Result<()> {
    let acked: bool = sqlx::query_scalar("SELECT xtenant.outbox_ack($1)")
        .bind(event_id)
        .fetch_one(tx.conn())
        .await?;
    if !acked {
        return Err(sqlx::Error::Protocol(
            "abuse guard event was already handled".into(),
        ));
    }
    Ok(())
}
