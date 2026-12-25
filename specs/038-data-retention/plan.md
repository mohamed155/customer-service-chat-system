# Implementation Plan: Per-Tenant Data Retention

**Branch**: `mohamedahmedramadan154/moh-142-per-tenant-data-retention` | **Date**: 2026-12-25 | **Spec**: [spec.md](./spec.md)

## Summary

Add opt-in, per-tenant retention settings for conversations/messages, attachments, AI logs, and inactive customers. Changes that enable or shorten retention are audited and delayed at least 24 hours with cancellation; legal holds and open conversations override deletion. A bounded, fenced worker delegates operations to owning modules and preserves analytics inputs while removing personal content and attachment bytes.

## Technical Context

**Language/Version**: Rust workspace pinned by `backend/rust-toolchain.toml`.

**Primary Dependencies**: Existing Axum, SQLx/PostgreSQL, tenant Unit of Work, PostgreSQL queue/lease patterns, shared storage interface, cache, audit/logging primitives; no new external service.

**Storage**: Existing PostgreSQL and tenant-namespaced object storage. Add policy/outcome tables and additive hold/processed columns to existing owner tables; use module-owned tables and the normal `audit_logs` path.

**Testing**: Rust unit tests; real PostgreSQL/RLS integration tests; object-storage integration tests; API/OpenAPI permission contracts; cross-tenant negative tests; analytics invariance tests for every query family.

**Target Platform**: Existing backend server/worker deployment.

**Project Type**: Rust modular monolith with tenant-scoped modules.

**Performance Goals**: Each worker claim processes a bounded configured number of subjects; tenant work is fair and keyset-paginated; no single transaction spans a whole tenant or unbounded object operation. State limits are implementation-tunable but must be explicit and tested.

**Constraints**: Tenant rows are accessed through validated TenantContext and UoW; modules own their tables (ADR-017); `open`/`pending` conversations and their attachments stay intact; holds are columns on subjects and are transactionally authoritative; audit logs record policy and hold changes but are never deleted; existing integration/notification 90-day jobs remain unchanged.

**Scale/Scope**: Four categories delivered in dependency order, customers/conversations/attachments/AI owner operations, one retention worker/module, tenant API, migrations, and a dashboard settings page with hold controls and run history.

## Constitution Check

| Principle | Assessment | Status |
|---|---|---|
| I. Tenant isolation | Tenant UoW, RLS, composite FKs, tenant-qualified job claims and object prefixes. | PASS |
| II. Secure by default | `settings.manage` plus subject-specific hold permission, deny by default, RFC 9457 errors, non-sensitive outcomes. | PASS |
| III. AI constraints | No model behavior or provider changes. | PASS |
| IV. Module boundaries | Retention calls module public interfaces; no direct cross-module table SQL. | PASS |
| V. Spec-driven delivery | Four independently mergeable PR slices with contracts and tests. | PASS |
| VI. Tests | Category, tenant, permission, hold-race, retry, object-store and analytics invariance coverage required. | PASS |
| VII. Observability | Worker run IDs, safe counts, failures and bounded latency; no personal content in telemetry. | PASS |
| VIII. Contracts | OpenAPI routes, typed errors and generated contract coverage. | PASS |
| IX. Simplicity | Reuse PostgreSQL lease/Unit-of-Work and storage abstractions; no new broker/service. | PASS |
| X. Data integrity | Additive migrations, idempotent steps, lock/fence semantics, analytics-safe anonymization. | PASS |
| XI. Resilience | Bounded batches, retries, per-item failure isolation, storage idempotency. | PASS |
| XII. UX | Dashboard settings, hold controls and run history must have loading/empty/error/denied states, keyboard support, i18n, light/dark and RTL. | PASS |

## Architecture and boundaries

- Add a layered `retention` module owning configuration, policy changes, holds, work claims/outcomes, and scheduler/application orchestration.
- Expose narrow public application operations in customers, conversations, AI, widgets, escalations, feedback, notifications, integrations, tools, and shared outbox only where their owned data requires coordinated handling.
- Reuse ADR-020’s owner scrubbers for identifiers, customer anonymization, widget sessions, attachments, and content. Add a legal-hold guard to the MOH-101 erasure request path and worker, and audit every other customer/conversation delete or anonymization path found by repository search. A held erasure request returns a clear 409 before work is queued; a hold found by the worker defers/fails the request with an explicit state and no further mutation.
- Lock order matches MOH-101: lock the privacy request/claim row first when present, then the customer row `FOR UPDATE`, then that customer’s conversations in ascending ID order, then child-owner rows in their existing deterministic order. Conversation-only work locks customer first (if present), then conversation, then children. All code paths that acquire both subject types follow customer-before-conversation. Never acquire customer after conversation.
- For attachments, check hold/policy and persist a durable delete intent under those locks, commit, delete the object without row locks, then reacquire customer/conversation and recheck hold/policy/intent before deleting the locator. A hold write during an outstanding intent returns 409 and is not effective until the operation completes; retrying the hold request is required. This makes the gap explicit without holding row locks across storage calls.
- Keep the existing integrations and notification email sweeps independent and unchanged.

## Data and API design

The schema and all reviewed tables/FK effects are in [data-model.md](./data-model.md). The HTTP contract is in [contracts/tenant-retention-api.md](./contracts/tenant-retention-api.md); worker contract is in [contracts/retention-worker.md](./contracts/retention-worker.md).

## PR slices

1. **Holds and erasure guard**: subject hold columns/API, normal audit writes, customer-before-conversation lock helpers, MOH-101 request and worker guard, and regression tests for direct and queued erasure plus other delete paths. No retention category is exposed.
2. **Policy API, running worker, conversations and attachments**: effective policy and delayed tightening, bounded worker, conversation/message and attachment deletion, `content_expired_at`, durable storage intent protocol, run history, and invariance tests for analytics that read these records. Expose only `conversations_messages` and `attachments` after their operations and tests pass.
3. **AI logs and inactive customers**: AI content expiry markers, customer anonymization marker, hold/erasure coordination, reused scrubbers, and aggregate invariance tests. Expose `ai_logs` and `inactive_customers` only with their working deleters and tests.
4. **Dashboard**: settings page, category controls only for backend-exposed categories, customer/conversation hold controls, and paginated run history with permission/loading/empty/error states and e2e coverage.

Each slice has a runnable migration and targeted verification. Categories remain absent from API/UI until their deletion operation and invariance/security tests ship in the same slice.

## Risks and mitigations

- **Hold race with object deletion**: durable delete intents make an intervening hold request return 409 until storage and locator cleanup settle; test both hold-before-intent and hold-during-intent outcomes.
- **Analytics drift**: verify current SQL dependencies and assert outputs before/after anonymization rather than assuming preserved columns are sufficient.
- **FK constraints**: retain parent shells; owner modules scrub owned children in dependency-safe order.
- **Unattributed personal copies**: do not promise erasure of unlinked editorial/configuration data; maintain the inventory and defer provenance-based scrubbing to MOH-103 policy.
- **Worker starvation**: bounded per-tenant claims, keyset scans, explicit leases and per-item failure isolation.

## Complexity Tracking

No constitution deviation is proposed. Policy and hold changes use the normal append-only `audit_logs` application path; retention never deletes audit rows. No duplicate policy/hold audit ledger is introduced and no module-boundary exception is needed.

## Project Structure

```text
backend/crates/modules/retention/
  src/{api,application,domain,infrastructure}/
backend/crates/modules/{customers,conversations,ai,widgets,escalations,feedback,notifications,integrations,tools}/
backend/migrations/<next>_tenant_data_retention.sql
backend/crates/server/tests/retention*.rs
specs/038-data-retention/{spec.md,research.md,data-model.md,contracts/,plan.md,tasks.md}
```

**Structure Decision**: Layered module per ADR-017. The module owns orchestration and policy data; existing modules retain ownership of their tables and expose public tenant-scoped operations.
