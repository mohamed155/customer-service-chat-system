use crate::model::{AiConfigRow, FallbackEntry};
use crate::resolution::{resolve_config, resolve_credential, Scope};
use crate::usage;
use ai_providers::{self, TokenUsage};
use futures::stream::BoxStream;
use rand::RngExt;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

const RETRY_BASE_MS: &[u64] = &[200, 1000];

#[derive(Clone, Debug)]
pub struct AiCallContext {
    pub tenant_id: Uuid,
    pub request_id: Option<String>,
    pub conversation_id: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AiInput {
    pub system: Option<String>,
    pub messages: Vec<ai_providers::Message>,
    pub tools: Vec<ai_providers::ToolSpec>,
}

#[derive(Clone, Debug)]
pub struct AiCallResult {
    pub content: String,
    pub provider: String,
    pub model: String,
    pub usage: TokenUsage,
    pub finish: ai_providers::FinishReason,
    pub tool_calls: Vec<ai_providers::ToolCall>,
}

#[derive(Clone, Debug)]
pub enum AiCallError {
    NotConfigured,
    Provider {
        category: ai_providers::ErrorCategory,
        provider: String,
        model: String,
    },
    Internal(String),
}

pub enum AiStreamEvent {
    Delta(String),
    ToolCall(ai_providers::ToolCall),
    Done(AiCallResult),
    Error {
        category: ai_providers::ErrorCategory,
    },
}

pub type AiResultStream = BoxStream<'static, AiStreamEvent>;

#[derive(Clone)]
pub struct AiService(Arc<AiServiceInner>);

struct AiServiceInner {
    pool: PgPool,
    registry: ai_providers::Registry,
    vault: Option<Arc<secrets::Vault>>,
    /// Client for tenant-registered tool endpoints (MOH-82): `APP_HTTP_TOOLS_*` timeouts, no
    /// redirects.
    tools_http: outbound::GuardedClient,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct Attempt {
    pub provider: String,
    pub model: String,
    pub key: ai_providers::SecretKey,
    pub credential_scope: &'static str,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

fn credential_scope_for_provider(attempts: &[Attempt], provider: &str) -> Option<&'static str> {
    attempts
        .iter()
        .find(|attempt| attempt.provider == provider)
        .map(|attempt| attempt.credential_scope)
}

#[doc(hidden)]
pub async fn run_attempts(
    registry: &ai_providers::Registry,
    attempts: &[Attempt],
    system: Option<String>,
    messages: Vec<ai_providers::Message>,
    tools: Vec<ai_providers::ToolSpec>,
) -> Result<AiCallResult, AiCallError> {
    run_attempts_traced(registry, attempts, None, system, messages, tools).await
}

#[doc(hidden)]
pub async fn run_attempts_traced(
    registry: &ai_providers::Registry,
    attempts: &[Attempt],
    request_id: Option<&str>,
    system: Option<String>,
    messages: Vec<ai_providers::Message>,
    tools: Vec<ai_providers::ToolSpec>,
) -> Result<AiCallResult, AiCallError> {
    let mut last_error: Option<AiCallError> = None;

    for attempt in attempts {
        let provider = match registry.resolve(&attempt.provider) {
            Some(p) => p,
            None => {
                tracing::warn!(provider = %attempt.provider, "unknown provider in run_attempts");
                continue;
            }
        };

        let req = ai_providers::ChatRequest {
            system: system.clone(),
            messages: messages.clone(),
            model: attempt.model.clone(),
            max_output_tokens: attempt.max_output_tokens,
            temperature: attempt.temperature,
            request_id: request_id.map(String::from),
            tools: tools.clone(),
        };

        for retry in 0..=2 {
            // A provider whose circuit is open refuses the call at once. Go to the next provider
            // in the chain instead of retrying it, and report it as unavailable if none is left.
            if registry.skip_open_circuit(&attempt.provider) {
                tracing::warn!(
                    provider = %attempt.provider,
                    model = %attempt.model,
                    outcome = "circuit_open",
                    request_id = request_id.unwrap_or(""),
                    "AI provider skipped: its circuit is open"
                );
                last_error = Some(AiCallError::Provider {
                    category: ai_providers::ErrorCategory::Unavailable,
                    provider: attempt.provider.clone(),
                    model: attempt.model.clone(),
                });
                break;
            }
            let attempt_start = Instant::now();
            match provider.complete(&attempt.key, &req).await {
                Ok(completion) => {
                    let latency = attempt_start.elapsed();
                    tracing::info!(
                        provider = %attempt.provider,
                        model = %attempt.model,
                        attempt = retry + 1,
                        outcome = "success",
                        latency_ms = latency.as_millis() as u64,
                        request_id = request_id.unwrap_or(""),
                        "AI provider call succeeded"
                    );
                    return Ok(AiCallResult {
                        content: completion.content,
                        provider: attempt.provider.clone(),
                        model: completion.model,
                        usage: completion.usage,
                        finish: completion.finish,
                        tool_calls: completion.tool_calls,
                    });
                }
                // The provider's own circuit breaker or bulkhead refused the call, nothing was
                // sent: another caller opened the circuit after the check above, or every slot to
                // this provider is busy. Try the next provider in the chain.
                Err(err) if err.is_guard_refusal() => {
                    tracing::warn!(
                        provider = %attempt.provider,
                        model = %attempt.model,
                        outcome = "guard_refused",
                        detail = %err.detail,
                        request_id = request_id.unwrap_or(""),
                        "AI provider skipped: call refused before sending"
                    );
                    last_error = Some(AiCallError::Provider {
                        category: err.category,
                        provider: attempt.provider.clone(),
                        model: attempt.model.clone(),
                    });
                    break;
                }
                Err(err) if !err.retriable => {
                    let latency = attempt_start.elapsed();
                    tracing::info!(
                        provider = %attempt.provider,
                        model = %attempt.model,
                        attempt = retry + 1,
                        outcome = "non_retriable_error",
                        category = %err.category.as_str(),
                        latency_ms = latency.as_millis() as u64,
                        request_id = request_id.unwrap_or(""),
                        "AI provider call failed with non-retriable error"
                    );
                    return Err(AiCallError::Provider {
                        category: err.category,
                        provider: attempt.provider.clone(),
                        model: attempt.model.clone(),
                    });
                }
                Err(err) => {
                    let latency = attempt_start.elapsed();
                    tracing::info!(
                        provider = %attempt.provider,
                        model = %attempt.model,
                        attempt = retry + 1,
                        outcome = "retriable_error",
                        category = %err.category.as_str(),
                        latency_ms = latency.as_millis() as u64,
                        request_id = request_id.unwrap_or(""),
                        "AI provider call failed, will retry"
                    );
                    last_error = Some(AiCallError::Provider {
                        category: err.category,
                        provider: attempt.provider.clone(),
                        model: attempt.model.clone(),
                    });
                    if retry < 2 {
                        let delay = retry_delay(retry);
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }

    Err(last_error.unwrap_or(AiCallError::NotConfigured))
}

fn retry_delay(retry: u32) -> std::time::Duration {
    let base_ms = RETRY_BASE_MS[retry as usize];
    let jitter_factor: f64 = rand::rng().random_range(0.75..=1.25);
    std::time::Duration::from_millis((base_ms as f64 * jitter_factor) as u64)
}

impl AiService {
    pub fn from_config(pool: PgPool, config: &config::AppConfig) -> Result<Self, String> {
        let vault = secrets::Vault::from_config(
            &pool,
            config.ai_key_encryption_key.as_deref(),
            config.secrets_root_key(),
            config.secrets_root_key_previous.as_deref(),
        )?;
        let vault = vault.has_keys().then(|| Arc::new(vault));
        let ai_http = config.outbound_http.ai;
        let registry_config = ai_providers::RegistryConfig {
            openai_base_url: config.ai_openai_base_url.clone(),
            anthropic_base_url: config.ai_anthropic_base_url.clone(),
            gemini_base_url: config.ai_gemini_base_url.clone(),
            http: outbound::HttpSettings::from_millis(ai_http.connect_ms, ai_http.request_ms),
            ..ai_providers::RegistryConfig::new()
        };
        let tools_http = config.outbound_http.tools;
        let tools_http = outbound::build_guarded(&outbound::HttpSettings::from_millis(
            tools_http.connect_ms,
            tools_http.request_ms,
        ))
        .map_err(|e| format!("tools HTTP client: {e}"))?;
        Ok(Self(Arc::new(AiServiceInner {
            pool,
            registry: ai_providers::Registry::try_new(registry_config)
                .map_err(|e| format!("AI providers HTTP client: {e}"))?,
            vault,
            tools_http,
        })))
    }

    pub async fn complete(
        &self,
        ctx: AiCallContext,
        input: AiInput,
    ) -> Result<AiCallResult, AiCallError> {
        let scope = Scope::Tenant(ctx.tenant_id);

        let resolved = resolve_config(&self.0.pool, scope)
            .await
            .map_err(|e| AiCallError::Internal(e.to_string()))?
            .ok_or(AiCallError::NotConfigured)?;

        let config: &AiConfigRow = &resolved.row;
        let vault = self.0.vault.as_deref().ok_or(AiCallError::NotConfigured)?;

        let mut attempts: Vec<Attempt> = Vec::new();

        if let Some((key, source_is_tenant)) =
            resolve_credential(&self.0.pool, vault, scope, &config.provider)
                .await
                .map_err(AiCallError::Internal)?
        {
            attempts.push(Attempt {
                provider: config.provider.clone(),
                model: config.model.clone(),
                key,
                credential_scope: if source_is_tenant {
                    "tenant"
                } else {
                    "platform"
                },
                max_output_tokens: config.max_output_tokens.map(|v| v as u32),
                temperature: config.temperature,
            });
        }

        let fallbacks: Vec<FallbackEntry> =
            config
                .fallbacks
                .as_array()
                .map(|arr| {
                    arr.iter()
                    .filter_map(|v| match serde_json::from_value::<FallbackEntry>(v.clone()) {
                        Ok(entry) => Some(entry),
                        Err(e) => {
                            tracing::warn!(error = %e, "malformed fallback entry, skipping");
                            None
                        }
                    })
                    .collect()
                })
                .unwrap_or_default();

        for fb in &fallbacks {
            if let Some((key, source_is_tenant)) =
                resolve_credential(&self.0.pool, vault, scope, &fb.provider)
                    .await
                    .map_err(AiCallError::Internal)?
            {
                attempts.push(Attempt {
                    provider: fb.provider.clone(),
                    model: fb.model.clone(),
                    key,
                    credential_scope: if source_is_tenant {
                        "tenant"
                    } else {
                        "platform"
                    },
                    max_output_tokens: config.max_output_tokens.map(|v| v as u32),
                    temperature: config.temperature,
                });
            }
        }

        if attempts.is_empty() {
            return Err(AiCallError::NotConfigured);
        }

        let started = Instant::now();
        let capture_content = resolved.capture_content;
        let request_content = capture_content.then(|| {
            serde_json::json!({
                "system": &input.system,
                "messages": &input.messages,
            })
        });

        let result = run_attempts_traced(
            &self.0.registry,
            &attempts,
            ctx.request_id.as_deref(),
            input.system,
            input.messages,
            input.tools,
        )
        .await;

        let elapsed = started.elapsed();
        let elapsed_millis = elapsed.as_millis();

        match &result {
            Ok(ai_result) => {
                let w = usage::UsageWrite {
                    tenant_id: ctx.tenant_id,
                    conversation_id: ctx.conversation_id,
                    provider: ai_result.provider.clone(),
                    model: ai_result.model.clone(),
                    input_tokens: ai_result.usage.input.map(|v| v as i32),
                    output_tokens: ai_result.usage.output.map(|v| v as i32),
                    cached_read_tokens: ai_result.usage.cached_read.map(|v| v as i32),
                    cache_write_tokens: ai_result.usage.cache_write.map(|v| v as i32),
                    cache_included_in_input: ai_result.usage.cache_included_in_input,
                    credential_scope: credential_scope_for_provider(&attempts, &ai_result.provider),
                    status: "success",
                    error_category: None,
                    streamed: false,
                    latency_ms: elapsed_millis as i32,
                    request_id: ctx.request_id,
                    request_content,
                    response_content: if capture_content {
                        Some(ai_result.content.clone())
                    } else {
                        None
                    },
                };
                if let Err(e) = usage::insert(&self.0.pool, w).await {
                    tracing::error!(%e, "failed to record successful AI usage");
                }
            }
            Err(AiCallError::Provider {
                category,
                provider,
                model,
            }) => {
                let w = usage::UsageWrite {
                    tenant_id: ctx.tenant_id,
                    conversation_id: ctx.conversation_id,
                    provider: provider.clone(),
                    model: model.clone(),
                    input_tokens: None,
                    output_tokens: None,
                    cached_read_tokens: None,
                    cache_write_tokens: None,
                    cache_included_in_input: false,
                    credential_scope: attempts
                        .iter()
                        .find(|attempt| attempt.provider == *provider && attempt.model == *model)
                        .map(|attempt| attempt.credential_scope),
                    status: "failure",
                    error_category: Some(category.as_str()),
                    streamed: false,
                    latency_ms: elapsed_millis as i32,
                    request_id: ctx.request_id,
                    request_content: if capture_content {
                        request_content
                    } else {
                        None
                    },
                    response_content: None,
                };
                if let Err(e) = usage::insert(&self.0.pool, w).await {
                    tracing::error!(%e, "failed to record failed AI usage");
                }
            }
            Err(AiCallError::NotConfigured) | Err(AiCallError::Internal(_)) => {}
        }

        result
    }

    pub async fn complete_with_override(
        &self,
        ctx: AiCallContext,
        input: AiInput,
        provider: &str,
        model: &str,
    ) -> Result<AiCallResult, AiCallError> {
        let scope = Scope::Tenant(ctx.tenant_id);

        let resolved = resolve_config(&self.0.pool, scope)
            .await
            .map_err(|e| AiCallError::Internal(e.to_string()))?
            .ok_or(AiCallError::NotConfigured)?;

        let vault = self.0.vault.as_deref().ok_or(AiCallError::NotConfigured)?;

        let (key, source_is_tenant) = resolve_credential(&self.0.pool, vault, scope, provider)
            .await
            .map_err(AiCallError::Internal)?
            .ok_or(AiCallError::NotConfigured)?;

        let attempts = vec![Attempt {
            provider: provider.to_string(),
            model: model.to_string(),
            key,
            credential_scope: if source_is_tenant {
                "tenant"
            } else {
                "platform"
            },
            max_output_tokens: None,
            temperature: None,
        }];

        let started = Instant::now();
        let capture_content = resolved.capture_content;
        let request_content = capture_content.then(|| {
            serde_json::json!({
                "system": &input.system,
                "messages": &input.messages,
            })
        });

        let result = run_attempts_traced(
            &self.0.registry,
            &attempts,
            ctx.request_id.as_deref(),
            input.system,
            input.messages,
            input.tools,
        )
        .await;

        let elapsed = started.elapsed();
        let elapsed_millis = elapsed.as_millis();

        match &result {
            Ok(ai_result) => {
                let w = usage::UsageWrite {
                    tenant_id: ctx.tenant_id,
                    conversation_id: ctx.conversation_id,
                    provider: ai_result.provider.clone(),
                    model: ai_result.model.clone(),
                    input_tokens: ai_result.usage.input.map(|v| v as i32),
                    output_tokens: ai_result.usage.output.map(|v| v as i32),
                    cached_read_tokens: ai_result.usage.cached_read.map(|v| v as i32),
                    cache_write_tokens: ai_result.usage.cache_write.map(|v| v as i32),
                    cache_included_in_input: ai_result.usage.cache_included_in_input,
                    credential_scope: credential_scope_for_provider(&attempts, &ai_result.provider),
                    status: "success",
                    error_category: None,
                    streamed: false,
                    latency_ms: elapsed_millis as i32,
                    request_id: ctx.request_id,
                    request_content,
                    response_content: if capture_content {
                        Some(ai_result.content.clone())
                    } else {
                        None
                    },
                };
                if let Err(e) = usage::insert(&self.0.pool, w).await {
                    tracing::error!(%e, "failed to record successful AI usage");
                }
            }
            Err(AiCallError::Provider {
                category,
                provider,
                model,
            }) => {
                let w = usage::UsageWrite {
                    tenant_id: ctx.tenant_id,
                    conversation_id: ctx.conversation_id,
                    provider: provider.clone(),
                    model: model.clone(),
                    input_tokens: None,
                    output_tokens: None,
                    cached_read_tokens: None,
                    cache_write_tokens: None,
                    cache_included_in_input: false,
                    credential_scope: credential_scope_for_provider(&attempts, provider),
                    status: "failure",
                    error_category: Some(category.as_str()),
                    streamed: false,
                    latency_ms: elapsed_millis as i32,
                    request_id: ctx.request_id,
                    request_content: if capture_content {
                        request_content
                    } else {
                        None
                    },
                    response_content: None,
                };
                if let Err(e) = usage::insert(&self.0.pool, w).await {
                    tracing::error!(%e, "failed to record failed AI usage");
                }
            }
            Err(AiCallError::NotConfigured) | Err(AiCallError::Internal(_)) => {}
        }

        result
    }

    pub async fn embed_platform(
        &self,
        ctx: AiCallContext,
        inputs: Vec<String>,
    ) -> Result<Vec<Vec<f32>>, AiCallError> {
        let scope = Scope::Platform;

        let resolved = resolve_config(&self.0.pool, scope)
            .await
            .map_err(|e| AiCallError::Internal(e.to_string()))?
            .ok_or(AiCallError::NotConfigured)?;

        let config = &resolved.row;
        let embedding_model = config
            .embedding_model
            .clone()
            .ok_or(AiCallError::NotConfigured)?;
        let provider_name = config.provider.clone();

        let vault = self.0.vault.as_deref().ok_or(AiCallError::NotConfigured)?;

        let (key, _source_is_tenant) =
            resolve_credential(&self.0.pool, vault, scope, &provider_name)
                .await
                .map_err(AiCallError::Internal)?
                .ok_or(AiCallError::NotConfigured)?;

        let embedding_provider = self
            .0
            .registry
            .embedding_provider(&provider_name)
            .ok_or_else(|| {
                tracing::warn!(provider = %provider_name, "provider does not support embeddings");
                AiCallError::NotConfigured
            })?;

        let req = ai_providers::EmbeddingRequest {
            model: embedding_model,
            inputs,
            request_id: ctx.request_id.clone(),
        };

        let started = Instant::now();
        let result = embedding_provider.embed(&key, &req).await;
        let elapsed = started.elapsed();
        let elapsed_millis = elapsed.as_millis();

        match result {
            Ok(response) => {
                for (i, vec) in response.embeddings.iter().enumerate() {
                    if vec.len() != 1536 {
                        return Err(AiCallError::Internal(format!(
                            "embedding dimension mismatch at index {i}: expected 1536, got {}",
                            vec.len()
                        )));
                    }
                }

                let w = usage::UsageWrite {
                    tenant_id: ctx.tenant_id,
                    conversation_id: ctx.conversation_id,
                    provider: provider_name,
                    model: response.model.clone(),
                    input_tokens: response.usage.input.map(|v| v as i32),
                    output_tokens: response.usage.output.map(|v| v as i32),
                    cached_read_tokens: response.usage.cached_read.map(|v| v as i32),
                    cache_write_tokens: response.usage.cache_write.map(|v| v as i32),
                    cache_included_in_input: response.usage.cache_included_in_input,
                    credential_scope: Some("platform"),
                    status: "success",
                    error_category: None,
                    streamed: false,
                    latency_ms: elapsed_millis as i32,
                    request_id: ctx.request_id,
                    request_content: None,
                    response_content: None,
                };
                if let Err(e) = usage::insert(&self.0.pool, w).await {
                    tracing::error!(%e, "failed to record successful embedding usage");
                }

                Ok(response.embeddings)
            }
            Err(err) => {
                let w = usage::UsageWrite {
                    tenant_id: ctx.tenant_id,
                    conversation_id: ctx.conversation_id,
                    provider: provider_name.clone(),
                    model: req.model.clone(),
                    input_tokens: None,
                    output_tokens: None,
                    cached_read_tokens: None,
                    cache_write_tokens: None,
                    cache_included_in_input: false,
                    credential_scope: Some("platform"),
                    status: "failure",
                    error_category: Some(err.category.as_str()),
                    streamed: false,
                    latency_ms: elapsed_millis as i32,
                    request_id: ctx.request_id,
                    request_content: None,
                    response_content: None,
                };
                if let Err(e) = usage::insert(&self.0.pool, w).await {
                    tracing::error!(%e, "failed to record failed embedding usage");
                }

                Err(AiCallError::Provider {
                    category: err.category,
                    provider: provider_name,
                    model: req.model,
                })
            }
        }
    }

    pub async fn stream(
        &self,
        ctx: AiCallContext,
        input: AiInput,
    ) -> Result<AiResultStream, AiCallError> {
        let scope = Scope::Tenant(ctx.tenant_id);

        let resolved = resolve_config(&self.0.pool, scope)
            .await
            .map_err(|e| AiCallError::Internal(e.to_string()))?
            .ok_or(AiCallError::NotConfigured)?;

        let config: &AiConfigRow = &resolved.row;
        let vault = self.0.vault.as_deref().ok_or(AiCallError::NotConfigured)?;
        let pool = self.0.pool.clone();
        let _registry = self.0.registry.clone(); // Registry is not Clone — use ref
        let capture_content = resolved.capture_content;
        let request_id = ctx.request_id.clone();

        let mut attempts: Vec<Attempt> = Vec::new();

        if let Some((key, source_is_tenant)) =
            resolve_credential(&self.0.pool, vault, scope, &config.provider)
                .await
                .map_err(AiCallError::Internal)?
        {
            attempts.push(Attempt {
                provider: config.provider.clone(),
                model: config.model.clone(),
                key,
                credential_scope: if source_is_tenant {
                    "tenant"
                } else {
                    "platform"
                },
                max_output_tokens: config.max_output_tokens.map(|v| v as u32),
                temperature: config.temperature,
            });
        }

        let fallbacks: Vec<FallbackEntry> =
            config
                .fallbacks
                .as_array()
                .map(|arr| {
                    arr.iter()
                    .filter_map(|v| match serde_json::from_value::<FallbackEntry>(v.clone()) {
                        Ok(entry) => Some(entry),
                        Err(e) => {
                            tracing::warn!(error = %e, "malformed fallback entry, skipping");
                            None
                        }
                    })
                    .collect()
                })
                .unwrap_or_default();

        for fb in &fallbacks {
            if let Some((key, source_is_tenant)) =
                resolve_credential(&self.0.pool, vault, scope, &fb.provider)
                    .await
                    .map_err(AiCallError::Internal)?
            {
                attempts.push(Attempt {
                    provider: fb.provider.clone(),
                    model: fb.model.clone(),
                    key,
                    credential_scope: if source_is_tenant {
                        "tenant"
                    } else {
                        "platform"
                    },
                    max_output_tokens: config.max_output_tokens.map(|v| v as u32),
                    temperature: config.temperature,
                });
            }
        }

        if attempts.is_empty() {
            return Err(AiCallError::NotConfigured);
        }

        let started = Instant::now();
        let provider_kind = ai_providers::ProviderKind::from_str(&config.provider)
            .unwrap_or(ai_providers::ProviderKind::OpenAi);

        // Check if streaming is supported
        if !provider_kind.supports_streaming() {
            let request_content = if capture_content {
                Some(serde_json::json!({"system": &input.system, "messages": &input.messages}))
            } else {
                None
            };

            let complete_result = run_attempts_traced(
                &self.0.registry,
                &attempts,
                ctx.request_id.as_deref(),
                input.system,
                input.messages,
                input.tools,
            )
            .await?;

            let elapsed = started.elapsed();
            let content = complete_result.content.clone();

            // Record usage
            let w = usage::UsageWrite {
                tenant_id: ctx.tenant_id,
                conversation_id: ctx.conversation_id,
                provider: complete_result.provider.clone(),
                model: complete_result.model.clone(),
                input_tokens: complete_result.usage.input.map(|v| v as i32),
                output_tokens: complete_result.usage.output.map(|v| v as i32),
                cached_read_tokens: complete_result.usage.cached_read.map(|v| v as i32),
                cache_write_tokens: complete_result.usage.cache_write.map(|v| v as i32),
                cache_included_in_input: complete_result.usage.cache_included_in_input,
                credential_scope: credential_scope_for_provider(
                    &attempts,
                    &complete_result.provider,
                ),
                status: "success",
                error_category: None,
                streamed: false,
                latency_ms: elapsed.as_millis() as i32,
                request_id,
                request_content,
                response_content: if capture_content {
                    Some(content.clone())
                } else {
                    None
                },
            };
            if let Err(e) = usage::insert(&pool, w).await {
                tracing::error!(%e, "failed to record non-streaming AI usage");
            }

            let events = vec![
                AiStreamEvent::Delta(content),
                AiStreamEvent::Done(complete_result),
            ];
            return Ok(Box::pin(futures::stream::iter(events)));
        }

        // Real streaming path via channel — with retry/failover before first delta
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let capture = capture_content;
        let pool = pool.clone();
        let registry = self.0.registry.clone();
        let ctx_tenant_id = ctx.tenant_id;
        let ctx_conversation_id = ctx.conversation_id;
        let ctx_request_id = request_id;
        let input_system = input.system.clone();
        let input_messages = input.messages.clone();
        let input_tools = input.tools.clone();

        let ctx_request_id_clone = ctx_request_id.clone();

        tokio::spawn(async move {
            use futures::StreamExt;

            let mut content_accumulated = String::new();
            let mut tool_calls_accumulated: Vec<ai_providers::ToolCall> = Vec::new();
            let started = Instant::now();
            let mut first_delta_sent = false;
            let mut last_error: Option<AiCallError> = None;
            // Provider and model of the stream that emitted content or a tool call, for a cut-off usage row.
            let mut streamed_from: Option<(String, String)> = None;
            let mut streamed_credential_scope: Option<&'static str> = None;

            for attempt in &attempts {
                if first_delta_sent {
                    break;
                }

                let provider = match registry.resolve(&attempt.provider) {
                    Some(p) => p,
                    None => {
                        tracing::warn!(provider = %attempt.provider, "stream: unknown provider");
                        continue;
                    }
                };

                let stream_req = ai_providers::ChatRequest {
                    system: input_system.clone(),
                    messages: input_messages.clone(),
                    model: attempt.model.clone(),
                    max_output_tokens: attempt.max_output_tokens,
                    temperature: attempt.temperature,
                    request_id: ctx_request_id_clone.clone(),
                    tools: input_tools.clone(),
                };

                for retry in 0..=2 {
                    if first_delta_sent {
                        break;
                    }

                    let attempt_start = Instant::now();
                    match provider.stream(&attempt.key, &stream_req).await {
                        Ok(mut vendor_stream) => {
                            'stream_loop: while let Some(event) = vendor_stream.next().await {
                                match event {
                                    Ok(ai_providers::StreamEvent::ToolCall(tc)) => {
                                        streamed_from =
                                            Some((attempt.provider.clone(), attempt.model.clone()));
                                        streamed_credential_scope = Some(attempt.credential_scope);
                                        tool_calls_accumulated.push(tc.clone());
                                        if tx.send(AiStreamEvent::ToolCall(tc)).await.is_err() {
                                            return;
                                        }
                                    }
                                    Ok(ai_providers::StreamEvent::Delta(text)) => {
                                        first_delta_sent = true;
                                        streamed_credential_scope = Some(attempt.credential_scope);
                                        streamed_from =
                                            Some((attempt.provider.clone(), attempt.model.clone()));
                                        content_accumulated.push_str(&text);
                                        if tx.send(AiStreamEvent::Delta(text)).await.is_err() {
                                            let w = usage::UsageWrite {
                                                tenant_id: ctx_tenant_id,
                                                conversation_id: ctx_conversation_id,
                                                provider: attempt.provider.clone(),
                                                model: attempt.model.clone(),
                                                input_tokens: None,
                                                output_tokens: None,
                                                cached_read_tokens: None,
                                                cache_write_tokens: None,
                                                cache_included_in_input: false,
                                                credential_scope: Some(attempt.credential_scope),
                                                status: "failure",
                                                error_category: Some("unavailable"),
                                                streamed: true,
                                                latency_ms: started.elapsed().as_millis() as i32,
                                                request_id: ctx_request_id_clone.clone(),
                                                request_content: if capture {
                                                    Some(
                                                        serde_json::json!({"system": &input_system, "messages": &input_messages}),
                                                    )
                                                } else {
                                                    None
                                                },
                                                response_content: if capture {
                                                    Some(content_accumulated.clone())
                                                } else {
                                                    None
                                                },
                                            };
                                            let _ = usage::insert(&pool, w).await;
                                            return;
                                        }
                                    }
                                    Ok(ai_providers::StreamEvent::Done {
                                        usage,
                                        model,
                                        finish,
                                    }) => {
                                        let call_result = AiCallResult {
                                            content: content_accumulated.clone(),
                                            provider: attempt.provider.clone(),
                                            model: model.clone(),
                                            usage: usage.clone(),
                                            finish,
                                            tool_calls: tool_calls_accumulated.clone(),
                                        };

                                        let w = usage::UsageWrite {
                                            tenant_id: ctx_tenant_id,
                                            conversation_id: ctx_conversation_id,
                                            provider: attempt.provider.clone(),
                                            model,
                                            input_tokens: usage.input.map(|v| v as i32),
                                            output_tokens: usage.output.map(|v| v as i32),
                                            cached_read_tokens: usage.cached_read.map(|v| v as i32),
                                            cache_write_tokens: usage.cache_write.map(|v| v as i32),
                                            cache_included_in_input: usage.cache_included_in_input,
                                            credential_scope: Some(attempt.credential_scope),
                                            status: "success",
                                            error_category: None,
                                            streamed: true,
                                            latency_ms: started.elapsed().as_millis() as i32,
                                            request_id: ctx_request_id_clone.clone(),
                                            request_content: if capture {
                                                Some(
                                                    serde_json::json!({"system": input_system, "messages": input_messages}),
                                                )
                                            } else {
                                                None
                                            },
                                            response_content: if capture {
                                                Some(content_accumulated.clone())
                                            } else {
                                                None
                                            },
                                        };
                                        if let Err(e) = usage::insert(&pool, w).await {
                                            tracing::error!(%e, "failed to record streaming AI usage");
                                        }

                                        let _ = tx.send(AiStreamEvent::Done(call_result)).await;
                                        return;
                                    }
                                    Err(err) => {
                                        if !first_delta_sent {
                                            let latency = attempt_start.elapsed();
                                            tracing::info!(
                                                provider = %attempt.provider,
                                                model = %attempt.model,
                                                attempt = retry + 1,
                                                outcome = if err.retriable { "stream_retriable_error" } else { "stream_non_retriable" },
                                                category = %err.category.as_str(),
                                                latency_ms = latency.as_millis() as u64,
                                                request_id = ctx_request_id_clone.as_deref().unwrap_or(""),
                                                "stream vendor error"
                                            );
                                            if err.retriable && retry < 2 {
                                                let delay = retry_delay(retry);
                                                tokio::time::sleep(delay).await;
                                                break 'stream_loop;
                                            }
                                        }
                                        let w = usage::UsageWrite {
                                            tenant_id: ctx_tenant_id,
                                            conversation_id: ctx_conversation_id,
                                            provider: attempt.provider.clone(),
                                            model: attempt.model.clone(),
                                            input_tokens: None,
                                            output_tokens: None,
                                            cached_read_tokens: None,
                                            cache_write_tokens: None,
                                            cache_included_in_input: false,
                                            credential_scope: Some(attempt.credential_scope),
                                            status: "failure",
                                            error_category: Some(err.category.as_str()),
                                            streamed: true,
                                            latency_ms: started.elapsed().as_millis() as i32,
                                            request_id: ctx_request_id_clone.clone(),
                                            request_content: if capture {
                                                Some(
                                                    serde_json::json!({"system": &input_system, "messages": &input_messages}),
                                                )
                                            } else {
                                                None
                                            },
                                            response_content: if capture {
                                                Some(content_accumulated.clone())
                                            } else {
                                                None
                                            },
                                        };
                                        if let Err(e) = usage::insert(&pool, w).await {
                                            tracing::error!(%e, "failed to record partial streaming AI usage");
                                        }
                                        let _ = tx
                                            .send(AiStreamEvent::Error {
                                                category: err.category,
                                            })
                                            .await;
                                        return;
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            let latency = attempt_start.elapsed();
                            tracing::info!(
                                provider = %attempt.provider,
                                model = %attempt.model,
                                attempt = retry + 1,
                                outcome = "stream_start_error",
                                category = %err.category.as_str(),
                                latency_ms = latency.as_millis() as u64,
                                request_id = ctx_request_id_clone.as_deref().unwrap_or(""),
                                "stream start failed"
                            );
                            last_error = Some(AiCallError::Provider {
                                category: err.category,
                                provider: attempt.provider.clone(),
                                model: attempt.model.clone(),
                            });
                            if err.retriable && retry < 2 {
                                let delay = retry_delay(retry);
                                tokio::time::sleep(delay).await;
                                continue;
                            }
                            break;
                        }
                    }
                }
            }

            // Content was sent and the vendor stream then ended without `Done` or an error: it was cut
            // off. Every other way out of the loop returned above, so tell the consumer instead of
            // closing the stream as if the answer were complete.
            if streamed_from.is_some() {
                if let Some((provider, model)) = streamed_from.take() {
                    let w = usage::UsageWrite {
                        tenant_id: ctx_tenant_id,
                        conversation_id: ctx_conversation_id,
                        provider,
                        model,
                        input_tokens: None,
                        output_tokens: None,
                        cached_read_tokens: None,
                        cache_write_tokens: None,
                        cache_included_in_input: false,
                        credential_scope: streamed_credential_scope,
                        status: "failure",
                        error_category: Some("unavailable"),
                        streamed: true,
                        latency_ms: started.elapsed().as_millis() as i32,
                        request_id: ctx_request_id_clone.clone(),
                        request_content: if capture {
                            Some(
                                serde_json::json!({"system": &input_system, "messages": &input_messages}),
                            )
                        } else {
                            None
                        },
                        response_content: if capture {
                            Some(content_accumulated.clone())
                        } else {
                            None
                        },
                    };
                    if let Err(e) = usage::insert(&pool, w).await {
                        tracing::error!(%e, "failed to record cut-off streaming AI usage");
                    }
                }
                let _ = tx
                    .send(AiStreamEvent::Error {
                        category: ai_providers::ErrorCategory::Unavailable,
                    })
                    .await;
            } else if !first_delta_sent {
                let last_provider_error = last_error.as_ref().and_then(|error| match error {
                    AiCallError::Provider {
                        category,
                        provider,
                        model,
                    } => Some((*category, provider, model)),
                    AiCallError::NotConfigured | AiCallError::Internal(_) => None,
                });
                if let Some((cat, provider, model)) = last_provider_error {
                    let w = usage::UsageWrite {
                        tenant_id: ctx_tenant_id,
                        conversation_id: ctx_conversation_id,
                        provider: provider.clone(),
                        model: model.clone(),
                        input_tokens: None,
                        output_tokens: None,
                        cached_read_tokens: None,
                        cache_write_tokens: None,
                        cache_included_in_input: false,
                        credential_scope: attempts
                            .iter()
                            .find(|attempt| {
                                attempt.provider == *provider && attempt.model == *model
                            })
                            .map(|attempt| attempt.credential_scope),
                        status: "failure",
                        error_category: Some(cat.as_str()),
                        streamed: true,
                        latency_ms: started.elapsed().as_millis() as i32,
                        request_id: ctx_request_id_clone.clone(),
                        request_content: if capture {
                            Some(
                                serde_json::json!({"system": &input_system, "messages": &input_messages}),
                            )
                        } else {
                            None
                        },
                        response_content: None,
                    };
                    let _ = usage::insert(&pool, w).await;
                    let _ = tx.send(AiStreamEvent::Error { category: cat }).await;
                } else {
                    let _ = tx
                        .send(AiStreamEvent::Error {
                            category: ai_providers::ErrorCategory::Unavailable,
                        })
                        .await;
                }
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)) as AiResultStream)
    }

    pub async fn stream_with_override(
        &self,
        ctx: AiCallContext,
        input: AiInput,
        provider: &str,
        model: &str,
    ) -> Result<AiResultStream, AiCallError> {
        let scope = Scope::Tenant(ctx.tenant_id);

        let resolved = resolve_config(&self.0.pool, scope)
            .await
            .map_err(|e| AiCallError::Internal(e.to_string()))?
            .ok_or(AiCallError::NotConfigured)?;

        let vault = self.0.vault.as_deref().ok_or(AiCallError::NotConfigured)?;

        let (key, source_is_tenant) = resolve_credential(&self.0.pool, vault, scope, provider)
            .await
            .map_err(AiCallError::Internal)?
            .ok_or(AiCallError::NotConfigured)?;

        let attempt = Attempt {
            provider: provider.to_string(),
            model: model.to_string(),
            key,
            credential_scope: if source_is_tenant {
                "tenant"
            } else {
                "platform"
            },
            max_output_tokens: None,
            temperature: None,
        };

        let pool = self.0.pool.clone();
        let capture_content = resolved.capture_content;
        let request_id = ctx.request_id.clone();
        let provider_kind = ai_providers::ProviderKind::from_str(provider)
            .unwrap_or(ai_providers::ProviderKind::OpenAi);

        if !provider_kind.supports_streaming() {
            let request_content = if capture_content {
                Some(serde_json::json!({"system": &input.system, "messages": &input.messages}))
            } else {
                None
            };

            let started = Instant::now();
            let credential_scope = attempt.credential_scope;
            let complete_result = run_attempts_traced(
                &self.0.registry,
                &[attempt],
                ctx.request_id.as_deref(),
                input.system,
                input.messages,
                input.tools,
            )
            .await?;
            let elapsed = started.elapsed();

            let w = usage::UsageWrite {
                tenant_id: ctx.tenant_id,
                conversation_id: ctx.conversation_id,
                provider: complete_result.provider.clone(),
                model: complete_result.model.clone(),
                input_tokens: complete_result.usage.input.map(|v| v as i32),
                output_tokens: complete_result.usage.output.map(|v| v as i32),
                cached_read_tokens: complete_result.usage.cached_read.map(|v| v as i32),
                cache_write_tokens: complete_result.usage.cache_write.map(|v| v as i32),
                cache_included_in_input: complete_result.usage.cache_included_in_input,
                credential_scope: Some(credential_scope),
                status: "success",
                error_category: None,
                streamed: true,
                latency_ms: elapsed.as_millis() as i32,
                request_id,
                request_content,
                response_content: if capture_content {
                    Some(complete_result.content.clone())
                } else {
                    None
                },
            };
            if let Err(e) = usage::insert(&pool, w).await {
                tracing::error!(%e, "failed to record streaming AI usage (non-streaming fallback)");
            }

            let content = complete_result.content.clone();
            let events = vec![
                AiStreamEvent::Delta(content),
                AiStreamEvent::Done(complete_result),
            ];
            return Ok(Box::pin(futures::stream::iter(events)));
        }

        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let capture = capture_content;
        let pool = pool.clone();
        let registry = self.0.registry.clone();
        let ctx_tenant_id = ctx.tenant_id;
        let ctx_conversation_id = ctx.conversation_id;
        let ctx_request_id = request_id;
        let input_system = input.system.clone();
        let input_messages = input.messages.clone();
        let input_tools = input.tools.clone();

        tokio::spawn(async move {
            use futures::StreamExt;

            let mut content_accumulated = String::new();
            let mut tool_calls_accumulated: Vec<ai_providers::ToolCall> = Vec::new();
            let started = Instant::now();

            let provider_obj = match registry.resolve(&attempt.provider) {
                Some(p) => p,
                None => {
                    tracing::warn!(provider = %attempt.provider, "stream_with_override: unknown provider");
                    let _ = tx
                        .send(AiStreamEvent::Error {
                            category: ai_providers::ErrorCategory::Unavailable,
                        })
                        .await;
                    return;
                }
            };

            let stream_req = ai_providers::ChatRequest {
                system: input_system.clone(),
                messages: input_messages.clone(),
                model: attempt.model.clone(),
                max_output_tokens: attempt.max_output_tokens,
                temperature: attempt.temperature,
                request_id: ctx_request_id.clone(),
                tools: input_tools.clone(),
            };

            let attempt_start = started;
            match provider_obj.stream(&attempt.key, &stream_req).await {
                Ok(mut vendor_stream) => {
                    while let Some(event) = vendor_stream.next().await {
                        match event {
                            Ok(ai_providers::StreamEvent::ToolCall(tc)) => {
                                tool_calls_accumulated.push(tc.clone());
                                if tx.send(AiStreamEvent::ToolCall(tc)).await.is_err() {
                                    return;
                                }
                            }
                            Ok(ai_providers::StreamEvent::Delta(text)) => {
                                content_accumulated.push_str(&text);
                                if tx.send(AiStreamEvent::Delta(text)).await.is_err() {
                                    let w = usage::UsageWrite {
                                        tenant_id: ctx_tenant_id,
                                        conversation_id: ctx_conversation_id,
                                        provider: attempt.provider.clone(),
                                        model: attempt.model.clone(),
                                        input_tokens: None,
                                        output_tokens: None,
                                        cached_read_tokens: None,
                                        cache_write_tokens: None,
                                        cache_included_in_input: false,
                                        credential_scope: Some(attempt.credential_scope),
                                        status: "failure",
                                        error_category: Some("unavailable"),
                                        streamed: true,
                                        latency_ms: started.elapsed().as_millis() as i32,
                                        request_id: ctx_request_id.clone(),
                                        request_content: if capture {
                                            Some(
                                                serde_json::json!({"system": &input_system, "messages": &input_messages}),
                                            )
                                        } else {
                                            None
                                        },
                                        response_content: if capture {
                                            Some(content_accumulated.clone())
                                        } else {
                                            None
                                        },
                                    };
                                    let _ = usage::insert(&pool, w).await;
                                    return;
                                }
                            }
                            Ok(ai_providers::StreamEvent::Done {
                                usage,
                                model,
                                finish,
                            }) => {
                                let call_result = AiCallResult {
                                    content: content_accumulated.clone(),
                                    provider: attempt.provider.clone(),
                                    model: model.clone(),
                                    usage: usage.clone(),
                                    finish,
                                    tool_calls: tool_calls_accumulated.clone(),
                                };

                                let w = usage::UsageWrite {
                                    tenant_id: ctx_tenant_id,
                                    conversation_id: ctx_conversation_id,
                                    provider: attempt.provider.clone(),
                                    model,
                                    input_tokens: usage.input.map(|v| v as i32),
                                    output_tokens: usage.output.map(|v| v as i32),
                                    cached_read_tokens: usage.cached_read.map(|v| v as i32),
                                    cache_write_tokens: usage.cache_write.map(|v| v as i32),
                                    cache_included_in_input: usage.cache_included_in_input,
                                    credential_scope: Some(attempt.credential_scope),
                                    status: "success",
                                    error_category: None,
                                    streamed: true,
                                    latency_ms: started.elapsed().as_millis() as i32,
                                    request_id: ctx_request_id.clone(),
                                    request_content: if capture {
                                        Some(
                                            serde_json::json!({"system": input_system, "messages": input_messages}),
                                        )
                                    } else {
                                        None
                                    },
                                    response_content: if capture {
                                        Some(content_accumulated.clone())
                                    } else {
                                        None
                                    },
                                };
                                if let Err(e) = usage::insert(&pool, w).await {
                                    tracing::error!(%e, "failed to record streaming AI usage");
                                }

                                let _ = tx.send(AiStreamEvent::Done(call_result)).await;
                                return;
                            }
                            Err(err) => {
                                let w = usage::UsageWrite {
                                    tenant_id: ctx_tenant_id,
                                    conversation_id: ctx_conversation_id,
                                    provider: attempt.provider.clone(),
                                    model: attempt.model.clone(),
                                    input_tokens: None,
                                    output_tokens: None,
                                    cached_read_tokens: None,
                                    cache_write_tokens: None,
                                    cache_included_in_input: false,
                                    credential_scope: Some(attempt.credential_scope),
                                    status: "failure",
                                    error_category: Some(err.category.as_str()),
                                    streamed: true,
                                    latency_ms: started.elapsed().as_millis() as i32,
                                    request_id: ctx_request_id.clone(),
                                    request_content: if capture {
                                        Some(
                                            serde_json::json!({"system": &input_system, "messages": &input_messages}),
                                        )
                                    } else {
                                        None
                                    },
                                    response_content: if capture {
                                        Some(content_accumulated.clone())
                                    } else {
                                        None
                                    },
                                };
                                if let Err(e) = usage::insert(&pool, w).await {
                                    tracing::error!(%e, "failed to record streaming AI usage error");
                                }
                                let _ = tx
                                    .send(AiStreamEvent::Error {
                                        category: err.category,
                                    })
                                    .await;
                                return;
                            }
                        }
                    }

                    let w = usage::UsageWrite {
                        tenant_id: ctx_tenant_id,
                        conversation_id: ctx_conversation_id,
                        provider: attempt.provider.clone(),
                        model: attempt.model.clone(),
                        input_tokens: None,
                        output_tokens: None,
                        cached_read_tokens: None,
                        cache_write_tokens: None,
                        cache_included_in_input: false,
                        credential_scope: Some(attempt.credential_scope),
                        status: "failure",
                        error_category: Some("unavailable"),
                        streamed: true,
                        latency_ms: started.elapsed().as_millis() as i32,
                        request_id: ctx_request_id.clone(),
                        request_content: if capture {
                            Some(
                                serde_json::json!({"system": &input_system, "messages": &input_messages}),
                            )
                        } else {
                            None
                        },
                        response_content: if capture {
                            Some(content_accumulated.clone())
                        } else {
                            None
                        },
                    };
                    let _ = usage::insert(&pool, w).await;
                    let _ = tx
                        .send(AiStreamEvent::Error {
                            category: ai_providers::ErrorCategory::Unavailable,
                        })
                        .await;
                }
                Err(err) => {
                    let latency = attempt_start.elapsed();
                    tracing::info!(
                        provider = %attempt.provider,
                        model = %attempt.model,
                        outcome = "stream_start_error",
                        category = %err.category.as_str(),
                        latency_ms = latency.as_millis() as u64,
                        request_id = ctx_request_id.as_deref().unwrap_or(""),
                        "stream_with_override start failed"
                    );
                    let w = usage::UsageWrite {
                        tenant_id: ctx_tenant_id,
                        conversation_id: ctx_conversation_id,
                        provider: attempt.provider.clone(),
                        model: attempt.model.clone(),
                        input_tokens: None,
                        output_tokens: None,
                        cached_read_tokens: None,
                        cache_write_tokens: None,
                        cache_included_in_input: false,
                        credential_scope: Some(attempt.credential_scope),
                        status: "failure",
                        error_category: Some(err.category.as_str()),
                        streamed: true,
                        latency_ms: started.elapsed().as_millis() as i32,
                        request_id: ctx_request_id.clone(),
                        request_content: if capture {
                            Some(
                                serde_json::json!({"system": &input_system, "messages": &input_messages}),
                            )
                        } else {
                            None
                        },
                        response_content: None,
                    };
                    if let Err(e) = usage::insert(&pool, w).await {
                        tracing::error!(%e, "failed to record streaming AI usage error");
                    }
                    let _ = tx
                        .send(AiStreamEvent::Error {
                            category: err.category,
                        })
                        .await;
                }
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)) as AiResultStream)
    }

    pub fn registry(&self) -> &ai_providers::Registry {
        &self.0.registry
    }

    /// Circuit breakers and bulkheads of the AI providers, for the platform health view.
    pub fn resilience(&self) -> Arc<resilience::Hub> {
        Arc::clone(self.0.registry.resilience())
    }

    /// The keys for sealing and opening provider credentials; `None` when none are configured.
    pub fn vault(&self) -> Option<&secrets::Vault> {
        self.0.vault.as_deref()
    }

    /// The client tenant tools are called with: `APP_HTTP_TOOLS_*` timeouts, no redirects (MOH-82).
    /// Clones share one connection pool.
    pub fn tools_http(&self) -> outbound::GuardedClient {
        self.0.tools_http.clone()
    }

    /// The same vault, shared (for code that outlives the borrow, such as tool execution).
    pub fn shared_vault(&self) -> Option<Arc<secrets::Vault>> {
        self.0.vault.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai_providers::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct TestProvider {
        results: Vec<Result<ChatCompletion, ProviderError>>,
        call_count: Arc<AtomicU32>,
    }

    #[async_trait::async_trait]
    impl ChatProvider for TestProvider {
        async fn complete(
            &self,
            _key: &SecretKey,
            _req: &ChatRequest,
        ) -> Result<ChatCompletion, ProviderError> {
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst) as usize;
            if idx < self.results.len() {
                self.results[idx].clone()
            } else {
                Err(ProviderError {
                    category: ErrorCategory::Unavailable,
                    retriable: true,
                    detail: "no more results".into(),
                })
            }
        }

        async fn stream(
            &self,
            _key: &SecretKey,
            _req: &ChatRequest,
        ) -> Result<ChatStream, ProviderError> {
            Ok(Box::pin(futures::stream::empty()))
        }
    }

    fn make_registry(openai: Arc<dyn ChatProvider>, anthropic: Arc<dyn ChatProvider>) -> Registry {
        Registry::new(RegistryConfig::new())
            .with_override("openai", openai)
            .with_override("anthropic", anthropic)
    }

    fn make_attempt(provider: &str, model: &str) -> Attempt {
        Attempt {
            provider: provider.to_string(),
            model: model.to_string(),
            key: SecretKey::new("sk-test".into()),
            credential_scope: "platform",
            max_output_tokens: None,
            temperature: None,
        }
    }

    fn ok_result(content: &str) -> ChatCompletion {
        ChatCompletion {
            content: content.to_string(),
            model: "test-model".into(),
            usage: TokenUsage {
                input: Some(10),
                output: Some(5),
                ..TokenUsage::default()
            },
            finish: FinishReason::Stop,
            tool_calls: vec![],
        }
    }

    fn err_result(cat: ErrorCategory) -> ProviderError {
        ProviderError {
            category: cat,
            retriable: cat.retriable(),
            detail: format!("{:?}", cat),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn test_success_on_first_attempt() {
        let count = Arc::new(AtomicU32::new(0));
        let openai = Arc::new(TestProvider {
            results: vec![Ok(ok_result("hello"))],
            call_count: count.clone(),
        });
        let anthropic = Arc::new(TestProvider {
            results: vec![Ok(ok_result("fallback"))],
            call_count: Arc::new(AtomicU32::new(0)),
        });
        let registry = make_registry(openai, anthropic);

        let result = run_attempts(
            &registry,
            &[make_attempt("openai", "gpt-4")],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(result.content, "hello");
        assert_eq!(result.provider, "openai");
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn test_retries_then_failover() {
        let count_primary = Arc::new(AtomicU32::new(0));
        let primary = Arc::new(TestProvider {
            results: vec![
                Err(err_result(ErrorCategory::Unavailable)),
                Err(err_result(ErrorCategory::Unavailable)),
                Err(err_result(ErrorCategory::Unavailable)),
            ],
            call_count: count_primary.clone(),
        });
        let count_fallback = Arc::new(AtomicU32::new(0));
        let fallback = Arc::new(TestProvider {
            results: vec![Ok(ok_result("fallback-ok"))],
            call_count: count_fallback.clone(),
        });
        let registry = make_registry(primary, fallback);

        let mut tenant_attempt = make_attempt("openai", "gpt-4");
        tenant_attempt.credential_scope = "tenant";
        let platform_attempt = make_attempt("anthropic", "claude-3");
        let attempts = [tenant_attempt, platform_attempt];

        let handle =
            tokio::spawn(
                async move { run_attempts(&registry, &attempts, None, vec![], vec![]).await },
            );
        tokio::time::advance(Duration::from_secs(10)).await;
        let result = handle.await.unwrap().unwrap();

        assert_eq!(result.content, "fallback-ok");
        assert_eq!(result.provider, "anthropic");
        let mut tenant_attempt = make_attempt("openai", "gpt-4");
        tenant_attempt.credential_scope = "tenant";
        let platform_attempt = make_attempt("anthropic", "claude-3");
        assert_eq!(
            credential_scope_for_provider(&[tenant_attempt, platform_attempt], &result.provider),
            Some("platform"),
            "a failed tenant-key attempt must not attribute the platform-key fallback to tenant credentials"
        );
        assert_eq!(
            credential_scope_for_provider(&[], &result.provider),
            None,
            "a provider absent from the configured attempts has no credential scope"
        );
        assert_eq!(count_primary.load(Ordering::SeqCst), 3);
        assert_eq!(count_fallback.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn test_non_retriable_aborts_immediately() {
        let count_primary = Arc::new(AtomicU32::new(0));
        let primary = Arc::new(TestProvider {
            results: vec![Err(err_result(ErrorCategory::Authentication))],
            call_count: count_primary.clone(),
        });
        let count_fallback = Arc::new(AtomicU32::new(0));
        let fallback = Arc::new(TestProvider {
            results: vec![Ok(ok_result("should-not-be-called"))],
            call_count: count_fallback.clone(),
        });
        let registry = make_registry(primary, fallback);

        let err = run_attempts(
            &registry,
            &[
                make_attempt("openai", "gpt-4"),
                make_attempt("anthropic", "claude-3"),
            ],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap_err();

        assert!(
            matches!(&err, AiCallError::Provider { category: ErrorCategory::Authentication, provider, .. } if provider == "openai")
        );
        assert_eq!(count_primary.load(Ordering::SeqCst), 1);
        assert_eq!(count_fallback.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn test_all_exhausted_returns_last_error() {
        let count = Arc::new(AtomicU32::new(0));
        let primary = Arc::new(TestProvider {
            results: vec![
                Err(err_result(ErrorCategory::Unavailable)),
                Err(err_result(ErrorCategory::Unavailable)),
                Err(err_result(ErrorCategory::Unavailable)),
            ],
            call_count: count.clone(),
        });
        let registry = make_registry(
            primary,
            Arc::new(TestProvider {
                results: vec![
                    Err(err_result(ErrorCategory::RateLimited)),
                    Err(err_result(ErrorCategory::RateLimited)),
                    Err(err_result(ErrorCategory::RateLimited)),
                ],
                call_count: Arc::new(AtomicU32::new(0)),
            }),
        );

        let handle = tokio::spawn(async move {
            run_attempts(
                &registry,
                &[
                    make_attempt("openai", "gpt-4"),
                    make_attempt("anthropic", "claude-3"),
                ],
                None,
                vec![],
                vec![],
            )
            .await
        });
        tokio::time::advance(Duration::from_secs(10)).await;
        let err = handle.await.unwrap().unwrap_err();

        match err {
            AiCallError::Provider {
                category,
                provider,
                model,
            } => {
                assert_eq!(provider, "anthropic");
                assert_eq!(model, "claude-3");
                assert!(matches!(category, ErrorCategory::RateLimited));
            }
            _ => panic!("expected Provider error"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn test_single_attempt_success() {
        let count = Arc::new(AtomicU32::new(0));
        let provider = Arc::new(TestProvider {
            results: vec![Ok(ok_result("direct"))],
            call_count: count.clone(),
        });
        let registry = make_registry(
            provider,
            Arc::new(TestProvider {
                results: vec![],
                call_count: Arc::new(AtomicU32::new(0)),
            }),
        );

        let result = run_attempts(
            &registry,
            &[make_attempt("openai", "gpt-4")],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(result.content, "direct");
        assert_eq!(result.model, "test-model");
    }

    // -----------------------------------------------------------------------
    // Stream mock tests
    // -----------------------------------------------------------------------

    struct StreamingTestProvider {
        stream_events: Vec<Result<StreamEvent, ProviderError>>,
        complete_result: Result<ChatCompletion, ProviderError>,
    }

    #[async_trait::async_trait]
    impl ChatProvider for StreamingTestProvider {
        async fn complete(
            &self,
            _key: &SecretKey,
            _req: &ChatRequest,
        ) -> Result<ChatCompletion, ProviderError> {
            self.complete_result.clone()
        }

        async fn stream(
            &self,
            _key: &SecretKey,
            _req: &ChatRequest,
        ) -> Result<ChatStream, ProviderError> {
            Ok(Box::pin(futures::stream::iter(self.stream_events.clone())))
        }
    }

    #[tokio::test]
    async fn test_stream_deltas_accumulate() {
        use futures::StreamExt;

        let provider = Arc::new(StreamingTestProvider {
            stream_events: vec![
                Ok(StreamEvent::Delta("Hello ".into())),
                Ok(StreamEvent::Delta("World".into())),
                Ok(StreamEvent::Done {
                    usage: TokenUsage {
                        input: Some(5),
                        output: Some(2),
                        ..TokenUsage::default()
                    },
                    model: "gpt-4".into(),
                    finish: FinishReason::Stop,
                }),
            ],
            complete_result: Ok(ok_result("fallback")),
        });

        let registry = Registry::new(RegistryConfig::new()).with_override("openai", provider);
        let key = SecretKey::new("sk-test".into());
        let req = ChatRequest {
            system: None,
            messages: vec![],
            model: "gpt-4".into(),
            max_output_tokens: None,
            temperature: None,
            request_id: None,
            tools: vec![],
        };

        let resolved = registry.resolve("openai").unwrap();
        let mut stream = resolved.stream(&key, &req).await.unwrap();

        let mut deltas = Vec::new();
        let mut usage = None;
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                StreamEvent::Delta(text) => deltas.push(text),
                StreamEvent::Done { usage: u, .. } => usage = Some(u),
                StreamEvent::ToolCall(_) => {}
            }
        }

        assert_eq!(deltas, vec!["Hello ", "World"]);
        assert_eq!(usage.unwrap().input, Some(5));
    }

    #[tokio::test]
    async fn test_stream_error() {
        use futures::StreamExt;

        let provider = Arc::new(StreamingTestProvider {
            stream_events: vec![Err(ProviderError {
                category: ErrorCategory::Authentication,
                retriable: false,
                detail: "invalid key".into(),
            })],
            complete_result: Ok(ok_result("fallback")),
        });

        let registry = Registry::new(RegistryConfig::new()).with_override("openai", provider);
        let key = SecretKey::new("sk-test".into());
        let req = ChatRequest {
            system: None,
            messages: vec![],
            model: "gpt-4".into(),
            max_output_tokens: None,
            temperature: None,
            request_id: None,
            tools: vec![],
        };

        let resolved = registry.resolve("openai").unwrap();
        let mut stream = resolved.stream(&key, &req).await.unwrap();
        let event = stream.next().await.unwrap();

        assert!(matches!(
            event,
            Err(ProviderError {
                category: ErrorCategory::Authentication,
                ..
            })
        ));
    }
    // --- Circuit breaker behaviour through the retry/failover loop (MOH-40) ---

    fn unavailable_provider(
        results: Vec<Result<ChatCompletion, ProviderError>>,
    ) -> (Arc<TestProvider>, Arc<AtomicU32>) {
        let count = Arc::new(AtomicU32::new(0));
        (
            Arc::new(TestProvider {
                results,
                call_count: count.clone(),
            }),
            count,
        )
    }

    /// Two runs of three tries each reach the default threshold of five consecutive failures.
    async fn trip_openai(registry: &Registry) {
        for _ in 0..2 {
            let _ = run_attempts(
                registry,
                &[make_attempt("openai", "gpt-4")],
                None,
                vec![],
                vec![],
            )
            .await;
        }
        assert!(
            registry.circuit_open("openai"),
            "five failures open the circuit"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn open_circuit_stops_calling_the_provider_and_reports_it_unavailable() {
        let (openai, calls) = unavailable_provider(vec![]); // every call: Unavailable
        let (anthropic, _) = unavailable_provider(vec![]);
        let registry = make_registry(openai, anthropic);
        trip_openai(&registry).await;
        let calls_when_opened = calls.load(Ordering::SeqCst);
        assert_eq!(
            calls_when_opened, 5,
            "it opened on the fifth failure and not later"
        );

        let err = run_attempts(
            &registry,
            &[make_attempt("openai", "gpt-4")],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap_err();

        assert!(
            matches!(
                &err,
                AiCallError::Provider { category: ErrorCategory::Unavailable, provider, .. }
                    if provider == "openai"
            ),
            "the caller sees an unavailable provider, which is what triggers its fallback message \
             and escalation to a human: {err:?}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            calls_when_opened,
            "no call reached the provider"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn open_circuit_moves_straight_to_the_next_provider_in_the_chain() {
        let (openai, openai_calls) = unavailable_provider(vec![]);
        let (anthropic, anthropic_calls) =
            unavailable_provider(vec![Ok(ok_result("from anthropic"))]);
        let registry = make_registry(openai, anthropic);
        trip_openai(&registry).await;
        let opened_at = openai_calls.load(Ordering::SeqCst);

        let started = tokio::time::Instant::now();
        let result = run_attempts(
            &registry,
            &[
                make_attempt("openai", "gpt-4"),
                make_attempt("anthropic", "claude"),
            ],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap();

        assert_eq!(result.content, "from anthropic");
        assert_eq!(result.provider, "anthropic");
        assert_eq!(
            openai_calls.load(Ordering::SeqCst),
            opened_at,
            "openai was skipped"
        );
        assert_eq!(anthropic_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            started.elapsed(),
            std::time::Duration::ZERO,
            "no retry backoff was spent on it"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn circuit_recovers_through_half_open_once_the_provider_answers_again() {
        let mut script: Vec<Result<ChatCompletion, ProviderError>> = (0..5)
            .map(|_| Err(err_result(ErrorCategory::Unavailable)))
            .collect();
        script.push(Ok(ok_result("back")));
        let (openai, calls) = unavailable_provider(script);
        let (anthropic, _) = unavailable_provider(vec![]);
        let registry = make_registry(openai, anthropic);
        trip_openai(&registry).await;

        tokio::time::advance(std::time::Duration::from_secs(30)).await;
        assert!(!registry.circuit_open("openai"), "a probe is due");

        let result = run_attempts(
            &registry,
            &[make_attempt("openai", "gpt-4")],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(result.content, "back");
        assert_eq!(calls.load(Ordering::SeqCst), 6);
        assert!(!registry.circuit_open("openai"));
        let snap = registry
            .resilience()
            .snapshots()
            .into_iter()
            .find(|s| s.name == "ai:openai")
            .unwrap();
        assert_eq!(snap.state, resilience::State::Closed);
        assert_eq!(snap.trips_total, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tenants_bad_key_does_not_open_the_circuit_for_everyone() {
        let (openai, calls) = unavailable_provider(
            (0..20)
                .map(|_| Err(err_result(ErrorCategory::Authentication)))
                .collect(),
        );
        let (anthropic, _) = unavailable_provider(vec![]);
        let registry = make_registry(openai, anthropic);
        for _ in 0..20 {
            let _ = run_attempts(
                &registry,
                &[make_attempt("openai", "gpt-4")],
                None,
                vec![],
                vec![],
            )
            .await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 20);
        assert!(!registry.circuit_open("openai"));
    }
    #[tokio::test(start_paused = true)]
    async fn a_full_bulkhead_on_one_provider_moves_on_to_the_next() {
        let (openai, openai_calls) = unavailable_provider(vec![Ok(ok_result("from openai"))]);
        let (anthropic, anthropic_calls) =
            unavailable_provider(vec![Ok(ok_result("from anthropic"))]);
        let config = RegistryConfig {
            resilience_policy: resilience::Policy {
                max_concurrent: 1,
                acquire_timeout: std::time::Duration::from_millis(50),
                ..resilience::Policy::default()
            },
            ..RegistryConfig::new()
        };
        let registry = Registry::new(config)
            .with_override("openai", openai)
            .with_override("anthropic", anthropic);

        // Every slot to openai is busy (a slow call from another tenant, say).
        let busy = registry
            .resilience()
            .get("ai:openai")
            .unwrap()
            .acquire()
            .await
            .unwrap();

        let result = run_attempts(
            &registry,
            &[
                make_attempt("openai", "gpt-4"),
                make_attempt("anthropic", "claude"),
            ],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(result.content, "from anthropic");
        assert_eq!(
            openai_calls.load(Ordering::SeqCst),
            0,
            "openai was never called"
        );
        assert_eq!(anthropic_calls.load(Ordering::SeqCst), 1);

        // With nothing left to try, the caller sees an unavailable provider, as for an outage.
        let err = run_attempts(
            &registry,
            &[make_attempt("openai", "gpt-4")],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                err,
                AiCallError::Provider {
                    category: ErrorCategory::Unavailable,
                    ..
                }
            ),
            "{err:?}"
        );
        drop(busy);
    }

    #[tokio::test(start_paused = true)]
    async fn skipping_an_open_circuit_counts_as_a_rejected_call() {
        let (openai, _) = unavailable_provider(vec![]);
        let (anthropic, _) = unavailable_provider(vec![Ok(ok_result("ok"))]);
        let registry = make_registry(openai, anthropic);
        trip_openai(&registry).await;
        let before = registry
            .resilience()
            .get("ai:openai")
            .unwrap()
            .snapshot()
            .rejected_open_total;

        run_attempts(
            &registry,
            &[
                make_attempt("openai", "gpt-4"),
                make_attempt("anthropic", "claude"),
            ],
            None,
            vec![],
            vec![],
        )
        .await
        .unwrap();

        let after = registry
            .resilience()
            .get("ai:openai")
            .unwrap()
            .snapshot()
            .rejected_open_total;
        assert_eq!(after, before + 1);
    }
}
