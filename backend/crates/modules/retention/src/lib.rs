//! Tenant retention policy, batch leases and outcome history.
//!
//! The first shipped category is conversation and message content. Conversation and attachment
//! rows remain owned by their modules; this crate coordinates policy and bounded worker batches.
//!
//! ## Layers
//! `domain` contains category and period rules, `application` applies tenant policy changes,
//! `infrastructure` owns PostgreSQL policy/outcome persistence and the worker lease, and `api`
//! exposes only categories with a shipped owner operation.
//!
//! ## Owned data and public surface
//! Owns `tenant_retention_policies` and `retention_batch_outcomes`. The `api` module provides
//! policy and run-history routes; `run` starts the bounded worker. Conversation content scrubbing
//! is invoked through `conversations::retention`.

pub mod api;
pub mod application;
pub mod domain;
pub mod infrastructure;

pub use infrastructure::worker::run;
