# Tasks: Per-Tenant Data Retention

**Input**: Design documents in `specs/038-data-retention/`

**Prerequisites**: [plan.md](./plan.md), [spec.md](./spec.md), [research.md](./research.md), [data-model.md](./data-model.md), and [contracts](./contracts/)

**PR strategy**: Four slices in dependency order. A category is absent from API/UI until its production deleter and its security/analytics tests are included in the same slice. Default is OFF.

## PR 1 — Holds and erasure guard

**Goal**: Make customer/conversation holds authoritative and prevent MOH-101 and all other discovered delete/anonymize paths from mutating held subjects.

**Independent verification**: Real PostgreSQL tests prove hold writes are tenant scoped and audited; MOH-101 request returns 409 for a held subject; a queued worker that encounters a hold records a clear deferred/held state without further mutation; customer-before-conversation locking is consistent.

- [x] T001 Inspect and enumerate every customer/conversation erase, delete, anonymize, and attachment-delete entry point found by `rg` across backend code and migrations; record owners and guard location in `data-model.md`.
- [x] T002 Add nullable hold columns to `customers` and `conversations`, RLS-compatible indexes as needed, and bounded reason validation in an additive migration; do not create `retention_holds` or hold-event tables.
- [x] T003 Add owner APIs to read/write hold state under subject `FOR UPDATE`; write each set/clear through the existing audit application path in the same transaction.
- [x] T004 Guard MOH-101 erasure submission before queuing with 409 for a held customer or any held linked conversation; guard each worker step again under the customer lock and persist explicit held/deferred request state.
- [x] T005 Guard every other discovered direct deletion/anonymization path, including module privacy scrubbers used by erasure, against held subjects or restrict those APIs to a caller that has already acquired and validated the common subject locks.
- [x] T006 Establish lock order and shared helpers: privacy request/claim row, customer row, conversations in ascending ID order, then owner child rows. Conversation-only operations lock customer first when present, then conversation. Never reverse this order.
- [x] T007 Add regression tests for hold-before-request, hold-after-queue/before-worker, conversation hold blocking customer erasure, customer hold covering descendants, wrong tenant, unauthorized set/clear, audit emission, and each guarded delete path.
- [x] T008 Run targeted privacy/owner integration tests, migration/RLS tests, boundary checks, format and clippy; capture exact verification results.

## PR 2 — Policy API, worker and conversation content

**Goal**: Ship working policy controls and retention of conversation/message content. This slice exposes only `conversations_messages`; attachment deletion intents and the `attachments` category remain in T014 for a later slice. Attachment metadata and object locators stay intact until that owner operation ships.

**Independent verification**: Default OFF; enable/shorten delay and undo work; bounded live worker removes only eligible content/objects, preserves analytic outputs and handles retries/races.

- [x] T009 Add tenant policy schema, effective/pending policy application, validated period bounds, default OFF, delayed enable/shorten, immediate disable/lengthen, cancellation, and normal audit writes.
- [x] T010 Implement policy API routes with permission/OpenAPI contract tests; return only categories whose deleter has shipped and passed this PR’s checks.
- [x] T011 Add `conversations.closed_at` (set by trigger when status becomes `resolved` or `closed`, cleared on reopen, backfilled from `updated_at`) and `conversations.content_expired_at`; define and implement the marker reset/age-anchor behavior for conversation reopen. Attachment deletion-intent/retry state is deferred to T014.
- [x] T012 Add batch scanner that re-reads effective policy every batch and excludes held, `open`/`pending`, and processed rows before applying `LIMIT`; use strict `GREATEST(closed_at, last_activity_at) < cutoff` for eligible `resolved`/`closed` conversations.
- [x] T013 Add conversation owner operation to scrub eligible messages, citations, feedback and attributable child content while preserving structural rows and analytics-required timestamps/status/channel/associations.
- [ ] T014 Add attachment owner operation using the parent conversation age anchor; persist intent under customer then conversation lock, commit, delete object without row locks, then reacquire locks and recheck before locator deletion. A hold request during intent returns 409 without taking effect.
- [x] T015 Add bounded lease/fencing, per-item outcome counts and run-history reads. Attachment storage retry and NotFound handling are deferred with T014.
- [x] T016 Add real PostgreSQL conversation-slice tests for category boundaries, open/pending/closed/resolved status handling, held and preprocessed rows, content scrubbing, repeat-batch idempotence, reopen markers, tenant isolation and attachment metadata preservation. Attachment storage and deletion-intent race tests are deferred with T014.
- [x] T017 Add before/after invariance tests for `analytics::{conversation_counts,avg_first_response_seconds,avg_response_seconds,satisfaction,token_totals,channel_breakdown,token_totals_for_channel,daily_series}`, escalation SLA rates, and billing conversation/token usage.
- [x] T018 Verify boundaries, targeted tests, format, clippy and migration/RLS checks; expose only `conversations_messages` after the checks pass.

## PR 3 — AI logs and inactive customers

**Goal**: Ship working `ai_logs` and `inactive_customers` deletion/anonymization with hold/erasure coordination and analytics invariance.

**Independent verification**: Only rows strictly older than exact cutoffs are processed, current effective policy is re-read, processed rows are not selected again, and aggregate values remain unchanged.

- [ ] T019 Add AI generation/usage processed markers and owner operation that clears captured content/correlation while preserving numeric usage, status/model/provider/timestamps and generation-to-usage links.
- [ ] T020 Define AI cutoff per row as its own `created_at < cutoff`; protect attributed rows under customer or conversation hold and when the linked conversation is `open`/`pending`; allow unattributed rows by age.
- [ ] T021 Add `customers.retention_anonymized_at`; compute customer inactivity from latest customer-authored message `created_at`, falling back to customer `created_at`; exclude held customers, any customer with an `open`/`pending` conversation, and customers with any held conversation before batch limit.
- [ ] T022 Reuse the existing customer erasure scrubbers for identifiers and sessions (not AI content, which follows only the `ai_logs` policy; a profile update or identifier attach re-arms an anonymized customer), while using hold-aware owner APIs and the established customer-before-conversation lock order.
- [ ] T023 Add real PostgreSQL tests for AI processed markers and every preserved aggregate field; customer cutoff boundary/no-message fallback; all hold/open protections; wrong-tenant access; repeated batches; and erasure-vs-retention serialization.
- [ ] T024 Add invariance tests for AI and inactive-customer processing against AI usage, billing, platform and SLA aggregate readers listed in `data-model.md`.
- [ ] T025 Expose `ai_logs` and `inactive_customers` in policy/API only after their deleters and tests pass; run targeted tests, boundaries, format, clippy and migration/RLS checks.

## PR 4 — Dashboard

**Goal**: Provide the tenant-facing settings page, hold controls and safe run history.

**Independent verification**: Dashboard displays only backend-exposed categories, enforces permission states, supports keyboard/light/dark/RTL/i18n, and e2e covers policy, holds and history.

- [ ] T026 Add dashboard retention settings page with OFF/period controls, pending activation/effective time, cancellation, validation and audit explanation; hide categories not returned as available by the backend.
- [ ] T027 Add customer and conversation hold controls with set/clear state, reason validation, pending-deletion 409 handling and permission-denied/error states.
- [ ] T028 Add keyset-paginated run history with safe counts/status/cutoff and no customer data, storage keys or internal error text.
- [ ] T029 Add component/unit and Playwright e2e coverage for category availability, authorization, policy delay/cancel, hold set/clear/conflict, pagination and loading/empty/error states.
- [ ] T030 Run frontend lint, format, contract, builds, unit and e2e checks; verify accessibility/i18n/theme/RTL and backend boundary contracts.

## Acceptance map

| Acceptance | Tasks |
|---|---|
| Holds and MOH-101/all-delete-path guard | T001–T008 |
| Policy rules and conversation/attachment processing | T009–T018 |
| Analytics invariance for all identified aggregate readers | T017, T024 |
| AI logs and inactive customers | T019–T025 |
| Settings, hold controls and run history UI | T026–T030 |

## Notes

- Each task adds or updates the lowest-level tests needed for its behavior.
- Candidate predicates exclude held, active, and processed rows before `LIMIT`; a skipped ineligible row cannot occupy a batch slot.
- Never hold PostgreSQL row locks while calling object storage. A durable intent fences hold writes with 409 until the operation settles.
- Do not switch branches, commit, or push as part of these tasks.
