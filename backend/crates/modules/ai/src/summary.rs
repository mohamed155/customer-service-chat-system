use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::Extension;
use axum::Json;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use tenancy::TenantContext;

use crate::agent_prompt;
use crate::application::prompt_envelope::PromptEnvelope;
use crate::{AiCallContext, AiCallError, AiInput, AiService};

const SUMMARY_SYSTEM_PROMPT: &str = "\
You are a support-operations assistant helping a human agent take over a customer conversation. \
Summarize the conversation below for an internal teammate — not for the customer. \
Write 3 to 5 sentences, plain and factual, covering exactly:
1. What the customer wants (their goal or problem).
2. What has already been tried or answered so far.
3. The current state and any open question or next step.
Do not address the customer. Do not invent details that are not in the transcript. \
Do not include pleasantries, headings, or bullet formatting — return only the summary prose.";

#[derive(Serialize)]
pub struct SummaryResponse {
    summary: String,
    #[serde(rename = "generatedAt")]
    generated_at: chrono::DateTime<chrono::Utc>,
    #[serde(rename = "messageCount")]
    message_count: usize,
}

/// Handle `POST /tenant/conversations/{id}/summary`.
///
/// Generates a staff-only, on-demand summary of the conversation.
/// Side-effect-free — nothing is persisted.
/// Authz is enforced by the route's permission layer (ConversationsView).
pub async fn handle_summary(
    State(pool): State<PgPool>,
    Extension(ai): Extension<AiService>,
    ctx: TenantContext,
    Path(conversation_id): Path<Uuid>,
) -> axum::response::Response {
    let tenant_id = ctx.tenant_id;
    let err = |status: axum::http::StatusCode, code: &'static str, msg: &str| {
        kernel::ApiError::new_with_code(status, code, msg.to_string())
            .with_request_id(&ctx.request_id)
            .into_response()
    };

    // Verify the conversation belongs to the tenant
    let mut uow = match ctx.unit_of_work(&pool).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let conv_exists: bool = match sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM conversations WHERE tenant_id = $1 AND id = $2 AND deleted_at IS NULL)",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .fetch_one(uow.conn())
    .await
    {
        Ok(e) => e,
        Err(_) => return err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Database error"),
    };
    if let Err(r) = ctx.commit(uow).await {
        return r;
    }

    if !conv_exists {
        return err(
            axum::http::StatusCode::NOT_FOUND,
            "not_found",
            "Conversation not found",
        );
    }

    // Load conversation history
    let history = match conversations::queries::summary_history(
        &pool,
        tenant_id,
        conversation_id,
        50,
    )
    .await
    {
        Ok(h) => h,
        Err(e) => {
            tracing::error!(%e, "summary: history load failed");
            return err(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Database error",
            );
        }
    };

    if history.is_empty() {
        return err(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            "Conversation has no messages to summarize",
        );
    }

    let guard_settings =
        match crate::infrastructure::guardrail_settings::load(&pool, tenant_id).await {
            Ok(settings) => settings,
            Err(error) => {
                tracing::error!(%error, "summary: guardrail settings load failed");
                return err(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "AI settings unavailable",
                );
            }
        };
    let mut masker = crate::Masker::default();

    let envelope = PromptEnvelope::new();
    let input = AiInput {
        system: Some(agent_prompt::with_data_policy(
            SUMMARY_SYSTEM_PROMPT.to_string(),
            &envelope,
        )),
        messages: vec![ai_providers::Message {
            role: ai_providers::Role::User,
            content: {
                if guard_settings.mask_provider_input {
                    let masked: Vec<(String, String)> = history
                        .iter()
                        .map(|(kind, body)| (kind.clone(), masker.mask(body)))
                        .collect();
                    envelope.transcript(&masked)
                } else {
                    envelope.transcript(&history)
                }
            },
            tool_calls: vec![],
            tool_call_id: None,
        }],
        tools: vec![],
    };

    let call_ctx = AiCallContext {
        tenant_id,
        request_id: None,
        conversation_id: Some(conversation_id),
    };

    let result = ai.complete(call_ctx, input).await;

    match result {
        Ok(completion) => {
            let response = SummaryResponse {
                summary: if guard_settings.mask_provider_input {
                    masker.restore(&completion.content)
                } else {
                    completion.content
                },
                generated_at: chrono::Utc::now(),
                message_count: history.len(),
            };
            (axum::http::StatusCode::OK, Json(response)).into_response()
        }
        Err(AiCallError::NotConfigured) => err(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "ai_not_configured",
            "AI is not configured for this tenant",
        ),
        Err(e) => {
            tracing::warn!(?e, "summary generation failed");
            err(
                axum::http::StatusCode::BAD_GATEWAY,
                "provider_error",
                "AI provider failed to generate summary",
            )
        }
    }
}
