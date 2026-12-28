//! AI application module — configuration, credential management, usage
//! tracking, agent configuration, prompt management, embedding, the outbox-
//! driven agent responder with RAG support, and the [`AiService`] entry point.
//!
//! # Purpose
//! High-level AI orchestration layer that sits above the vendor-agnostic
//! [`ai_providers`] adapters.  Handles per-tenant configuration and credential
//! resolution, retry/failover policy, usage recording, audited admin APIs,
//! platform-wide embedding via [`AiService::embed_platform`], the configurable
//! AI agent that responds to customer messages via an outbox worker, and RAG
//! retrieval/citation persistence.
//!
//! # Responsibilities
//! - Per-tenant config / credential resolution (tenant → platform fallback)
//! - AES-256-GCM credential encryption via [`crypto`]
//! - Retry/failover policy (exponential back-off with jitter, fallback models)
//! - Usage recording (provider token counts, credential scope, and immutable cost attribution)
//! - Audited admin API ([`routes`] with `authz` RBAC enforcement)
//! - Agent configuration ([`agent_config`], [`agent_routes`])
//! - Versioned prompt management ([`prompt_store`], [`prompt_validate`], [`prompt_routes`])
//! - Operator prompt composition ([`agent_prompt`]) and tagged untrusted content
//! - Escalation rule evaluation ([`agent_rules`])
//! - Outbox-driven agent responder ([`agent_responder`]) with RAG support
//! - Platform-wide embedding via [`AiService::embed_platform`]
//! - RAG retrieval step: embed query → [`knowledge::retrieval::search`] →
//!   put reference data in a tagged user message
//! - Citation persistence ([`conversations::queries::insert_citations_in_tx`])
//! - Events for other modules ([`outbox`]): `ai.tool_approval_requested` and `ai.response_failed`.
//!   `notifications` consumes them; `ai` does not call it (MOH-195, ADR-017)
//!
//! # Public Interfaces
//! - [`AiService`] — main entry point for consuming modules
//! - [`AiCallContext`], [`AiCallResult`], [`AiCallError`]
//! - [`AiInput`], [`AiStreamEvent`], [`AiResultStream`]
//! - [`routes`] — Axum router (mounted by the server)
//! - [`agent_routes`] — agent configuration endpoints
//! - [`prompt_routes`] — versioned prompt CRUD endpoints
//! - [`outbox`] — the AI events published for other modules
//! - [`prompt_store`] — prompt and version persistence
//! - [`prompt_validate`] — prompt content validation
//! - [`crypto`] — encrypt / decrypt / `MasterKey`
//! - [`model`] — row types, payloads, views
//!
//! # Dependencies
//! - [`ai_providers`] — vendor adapters (OpenAI, Anthropic, Gemini) and
//!   [`EmbeddingProvider`] trait for vector generation
//! - [`authz`] — RBAC middleware and policy checks
//! - [`tenancy`] — multi-tenant context and scope resolution
//! - [`kernel`] — shared error types and response envelope
//!
//! # Data Model
//! Migrations 0038–0045 create the supporting tables:
//! - `ai_configurations` — per-tenant or platform-wide AI config (including
//!   `embedding_model` column added in 0047)
//! - `ai_credentials` — encrypted API keys (AES-256-GCM)
//! - `ai_usage_records` — per-call token, credential-scope, and cost ledger
//! - `ai_model_prices` — append-only platform-global effective-dated price versions
//! - `agent_configurations` — per-tenant AI agent settings (system_prompt dropped in 0045)
//! - `agent_avatar_uploads` — uploaded avatar images
//! - `agent_prompts` — tenant-level prompt object (one per tenant, prompt_kind = 'system')
//! - `agent_prompt_versions` — append-only, immutable version snapshots
//!
//!  Migration 0047 also adds:
//! - `message_citations` — records which knowledge items were cited in an AI reply
//! - `ai_configurations.embedding_model` — nullable column identifying the
//!   embedding model used for RAG
//!
//! # Extension Points
//! - **KMS replacement**: swap `crypto.rs` for a cloud KMS while keeping
//!   the `MasterKey` / `seal` / `open` interface.
//! - **New provider**: add to [`ai_providers`] — this module picks it up
//!   automatically through the uniform trait.
//! - **New embedding provider**: implement [`EmbeddingProvider`] in
//!   [`ai_providers`] — [`AiService::embed_platform`] picks it up via
//!   the configured `embedding_model`.
//! - **Sidecar extraction**: the AI runtime (completions, streaming, retries)
//!   can be extracted into its own crate with no changes to the public API.
//! - **Multi-agent**: the schema is multi-agent-shaped; dropping the partial
//!   unique index on `(tenant_id)` is the entire unlock.

pub mod agent_audit;
pub mod agent_config;
pub mod agent_prompt;
pub mod agent_responder;
pub mod agent_routes;
pub mod agent_rules;
pub mod api;
mod application;
pub mod audit;
pub mod confidence;
pub mod crypto;
mod domain;
pub use domain::mask::Masker;
pub mod engine;
pub mod generation_record;
mod infrastructure;
pub mod model;
pub mod outbox;
pub mod ports;
pub mod prices;
pub mod prompt_routes;
pub mod prompt_store;
pub mod prompt_validate;
pub mod resolution;
pub mod retention;
pub mod routes;
pub mod service;
pub mod summary;
pub mod usage;
#[doc(hidden)]
pub use service::{run_attempts, Attempt};
pub use service::{
    AiCallContext, AiCallError, AiCallResult, AiInput, AiResultStream, AiService, AiStreamEvent,
};
// Re-export ai_providers types that appear in the public API so consuming
// crates never need a direct ai-providers dependency.
pub use ai_providers::{ErrorCategory, Message, Role, TokenUsage};

/// Customer data operations for the tenant privacy workflow.
pub mod customer_privacy;

pub use api::guardrails::{
    get_settings as get_guardrail_settings, put_settings as put_guardrail_settings,
};
pub use domain::abuse::{detect as detect_abuse, AbuseCategory};
pub use domain::guardrail_settings::{AbuseAction, GuardrailSettings, SettingMode};
pub async fn load_guardrail_settings(
    pool: &sqlx::PgPool,
    tenant_id: uuid::Uuid,
) -> sqlx::Result<GuardrailSettings> {
    infrastructure::guardrail_settings::load(pool, tenant_id).await
}
