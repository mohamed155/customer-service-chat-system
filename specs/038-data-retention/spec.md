# Feature Specification: Per-Tenant Data Retention

**Feature Branch**: `mohamedahmedramadan154/moh-142-per-tenant-data-retention`

**Created**: 2026-12-25

**Status**: Draft

**Input**: MOH-142 brief for per-tenant data retention; decisions supplied in the brief are treated as settled.

## Scope & Non-Goals

**In scope**:

- Tenant-configured retention for conversations and messages, attachments, AI logs, and inactive customers.
- Safe delayed activation/shortening, permission checks, and auditability of retention policy changes.
- A scheduled, bounded worker that expires eligible data across owning modules and object storage.
- Conversation/customer legal holds, deletion accounting, and analytics-preserving anonymization.

**Non-goals**:

- Deletion or expiry of `audit_logs` (policy and hold changes are written through the normal audit path).
- Changes to existing integration webhook/event or notification/email retention policies.
- Export/erasure API replacement, backup expiry, external provider copies, or tenant-wide deletion.
- Deleting open conversations or changing historical analytics definitions.
- Legal advice or automatic determination of regulatory retention obligations.

## Users & Roles

| Actor | Permission(s) required | What they can do |
|---|---|---|
| Tenant member | `settings.manage` | Read and change the tenant retention policy; enable/shorten schedules only after the safety delay. |
| Tenant member with conversation/customer management access | Existing applicable permissions | Set or clear a legal hold on a conversation/customer and inspect its retention state. |
| Retention worker | Internal service identity; tenant Unit of Work for tenant-owned work | Claim due work, ask owning modules to process bounded batches, and record outcomes. |
| Platform operator | Existing platform operational access | Observe worker health and aggregate run outcomes without tenant content. |

Authorization is permission-based. No role-name checks are permitted.

## User Scenarios & Testing

### User Story 1 - Configure a safe retention policy (Priority: P1)

A tenant administrator configures how long the tenant retains each supported category and can review when a change becomes effective.

**Why this priority**: No deletion is safe or tenant-specific without an explicit, reviewable policy.

**Independent Test**: Configure each category off and on, test 30/3650-day boundaries, verify unauthorized changes fail, and prove enable/shorten changes remain pending for at least 24 hours and can be undone before activation.

**Acceptance Scenarios**:

1. **Given** a new tenant, **when** its retention policy is read, **then** all categories are OFF and data is kept indefinitely by this feature.
2. **Given** a member without `settings.manage`, **when** they read or change policy, **then** the write is denied and no policy changes.
3. **Given** an authorized member enables a category or shortens its period, **when** the setting is saved, **then** the change is audited and scheduled no sooner than 24 hours later.
4. **Given** a pending change, **when** an authorized member restores the previous value before its effective time, **then** the pending change is cancelled and no deletion uses it.
5. **Given** an authorized member sets a period outside 30 through 3650 days, **when** they save, **then** the request is rejected with a field-level validation error.

### User Story 2 - Expire eligible customer data safely (Priority: P1)

The scheduled retention service processes expired records in bounded, retryable batches and reports what it did.

**Why this priority**: This delivers the data minimization outcome while preventing one tenant or large object from monopolizing the worker.

**Independent Test**: Seed expired and unexpired rows for each category and tenant, run one worker batch, and verify only eligible rows are deleted/anonymized and counts are durable.

**Acceptance Scenarios**:

1. **Given** a category is OFF, **when** a worker runs, **then** it leaves that category’s tenant data unchanged.
2. **Given** closed conversation/message content is beyond its effective retention age, **when** a batch runs, **then** content is anonymized while analytics-required conversation/message structure remains available.
3. **Given** an expired attachment, **when** storage deletion succeeds, **then** its database locator/row is removed; a missing object is treated as already deleted; a storage error leaves enough state to retry.
4. **Given** an expired AI log, **when** a batch runs, **then** content and correlation data are removed while usage counts and timestamps needed by analytics remain.
5. **Given** a customer has passed its configured inactivity period and has no `open`/`pending` or held conversation, **when** a batch runs, **then** the customer is anonymized and identifiers are erased without breaking retained conversation references.
6. **Given** the worker is interrupted or retries a completed batch, **when** it resumes, **then** completed work is not duplicated and the outcome record remains accurate.

### User Story 3 - Protect held records and preserve analytics (Priority: P1)

A tenant can put a conversation or customer on legal hold; held data is excluded from every applicable retention action.

**Why this priority**: A hold must override automated cleanup, and data removal must not silently rewrite historical measurements.

**Independent Test**: Expire held and unheld records of all categories, process them, and compare analytics outputs before and after the run.

**Acceptance Scenarios**:

1. **Given** a conversation or its customer is on legal hold, **when** expiry or MOH-101 erasure is requested, **then** the API refuses with 409 or the worker defers with a clear held state and no covered row/object is deleted or anonymized.
2. **Given** a hold is added concurrently with a retention batch, **when** the worker reaches its delete transaction, **then** it rechecks the hold in that transaction and leaves the record intact.
3. **Given** a conversation is open, **when** its conversation/message retention period passes, **then** neither the conversation nor its messages are deleted or anonymized by that category.
4. **Given** analytics are queried before and after eligible content anonymization, **when** equivalent date/channel ranges are used, **then** conversation counts, response-time inputs, feedback aggregates, and AI token totals remain equal.
5. **Given** a batch finishes, **when** an authorized operator reviews its outcome, **then** the record includes tenant, category, time window, deleted/anonymized/skipped counts, and a non-sensitive failure summary.

### Edge Cases

- `open` and `pending` are active statuses; `resolved` and `closed` are finished statuses. Active conversations and their attachments remain; only eligible finished-conversation content is processed, subject to customer hold.
- A customer has no inbound message: inactivity age falls back to the customer creation timestamp.
- A customer has multiple conversations and any one is `open` or `pending`: customer anonymization is deferred until none remain active.
- A hold is placed or removed while a batch is queued: eligibility is determined again under the deleting transaction’s lock.
- An object-store delete times out or returns an error: retain its locator and retry; do not claim the attachment complete.
- A category setting is shortened or lengthened while a worker batch is running: every batch re-reads the effective policy and revalidates policy and hold under the subject lock before mutation.
- A redacted conversation reopens: the existing redacted content stays redacted; the owner clears `content_expired_at` and refreshes its retention age anchor, and newly added content is eligible only after a later resolved/closed interval passes the cutoff.
- A hold is requested during an attachment deletion intent: the hold write returns 409 and is not applied until the durable intent finishes; the caller can retry after run history no longer reports the in-flight intent.
- A tenant requests a longer period or disables a category: it applies immediately; this cannot make a currently running transaction restore already deleted data.
- Cascading/restricting foreign keys prevent deleting a parent row: keep the parent shell and use the owning module’s anonymization operation.

## Requirements

### Functional Requirements

- **FR-001**: The system MUST provide per-tenant settings for conversations/messages, attachments, AI logs, and inactive customers; each category defaults OFF, meaning keep forever.
- **FR-002**: Enabled retention periods MUST be integer days from 30 through 3650 inclusive; invalid values MUST be rejected at the boundary and enforced in persisted state.
- **FR-003**: Every policy read/write MUST be tenant-scoped and require `settings.manage`; cross-tenant identifiers supplied by a client MUST NOT select a tenant.
- **FR-004**: Enabling a category or shortening its period MUST create an immutable policy-change audit record and become effective no earlier than 24 hours after request. The pending change MUST be reversible until effective. Disabling or lengthening MAY take effect immediately.
- **FR-005**: The worker MUST select work only from effective enabled tenant policies and process bounded, tenant-scoped batches through each table-owning module’s public interface.
- **FR-006**: The worker MUST durably record run/batch outcomes, including category, tenant, selected time boundary, deleted/anonymized/skipped counts, timestamps, retry/failure state, and non-sensitive error codes. Outcomes MUST NOT include customer content or object credentials.
- **FR-007**: Conversation/message retention MUST preserve `open` and `pending` conversations and their messages. Only `resolved` and `closed` conversations whose age anchor, `GREATEST(closed_at, last_activity_at)`, is before the cutoff and no processed marker are eligible. The worker MUST scrub personal content while retaining structural facts; it MUST NOT physically delete conversation rows.
- **FR-008**: Attachment retention MUST delete object bytes before removing the owning row/locator. A missing object is success; other storage failures MUST retain retryable locator state.
- **FR-009**: AI-log retention MUST clear captured prompt/response content and direct correlation identifiers from generation/usage rows older than the tenant cutoff, including rows without reliable subject attribution, while preserving numeric usage, status, model/provider, timestamps, and other fields required for aggregate analytics. A reliably linked `open`/`pending` conversation or legal hold protects its rows.
- **FR-010**: Inactive-customer retention MUST use the most recent customer-authored message timestamp, falling back to customer creation time, and MUST defer anonymization while any conversation is `open` or `pending` or any linked conversation is held. It MUST retain referential tombstones required by existing foreign keys and analytics.
- **FR-011**: A legal hold MUST be available on a conversation and customer, tenant-scoped, and must win over all applicable retention categories. Hold state MUST be checked under the same deleting transaction/lock as the mutation.
- **FR-012**: Retention processing MUST be idempotent, lease/fence concurrent workers, isolate failures by batch/item, and permit later retry without repeating successful object or database work.
- **FR-013**: Tenant isolation tests MUST prove that retention, hold, settings, and outcome operations cannot access another tenant’s rows or object keys.
- **FR-014**: Existing 90-day integration payload/event retention and notification/email retention behavior MUST remain unchanged. Policy and hold changes MUST use the normal audit path to write `audit_logs`; retention MUST never delete or expire audit rows and MUST NOT create duplicate audit-ledger tables.
- **FR-015**: Aggregate analytics MUST remain valid after expiry. Analytics outputs for conversation volume/status/escalation, response timing, satisfaction, channel, and token totals MUST be invariant under anonymization of eligible content.
- **FR-016**: Hold state MUST be stored directly on `customers` and `conversations`, with processed markers on retained rows. Customer holds protect their conversations, attachments, and attributable AI logs; conversation holds block anonymizing the linked customer. MOH-101 erasure and every other customer/conversation delete path MUST refuse or defer held subjects.
- **FR-017**: Candidate scans MUST exclude held, active, and processed subjects before applying the batch limit. Every batch MUST re-read effective policy and use the exact cutoffs/statuses in the worker contract.
- **FR-018**: Attachment processing MUST persist a deletion intent under subject locks, commit, call storage without PostgreSQL row locks, then reacquire locks and recheck before deleting the locator. A hold write while the intent is outstanding returns 409 and is not applied.
- **FR-019**: A dashboard MUST provide retention settings, hold controls, and paginated run history with permission/loading/empty/error states and e2e coverage. A category MUST NOT be exposed in the API or dashboard until its worker operation and required invariance/security tests ship.
- **FR-020**: A customer legal hold MUST preserve the customer's display name, email, phone, metadata, and existing channel-identifier set. A customer PATCH that would change or remove any of those values MUST return RFC 9457 `409 legal_hold_active`; a normalized no-op MUST succeed. Other customer-field writers MUST refuse changes while held, while inbound channels may still attach a new identifier (a customer PATCH may not change the set). The worker MUST write an audit record containing the privacy request ID and customer ID in the same transaction that transitions an erasure request to `held`.

### Key Entities

- **Tenant retention policy**: Per-category OFF or a validated period, with pending/current versions and effective time.
- **Tenant retention policy**: Active values plus one pending change ID/version and requested/effective time; every change/cancellation/activation is recorded through the normal audit path, with no duplicate ledger table.
- **Legal hold**: Nullable hold columns directly on a conversation or customer, including state, actor and time; audited through the normal path.
- **Retention batch outcome**: Tenant/category/run window, counts, completion state, and safe failure code.
- **Conversation/customer subject**: Existing tenant-owned data protected by holds and processed according to effective policy.

## Security & Tenancy Impact

- **Tenant-owned data touched**: New retention policy/change/outcome and legal-hold records; `customers`, `customer_channel_identifiers`, `conversations`, `messages`, `message_citations`, `message_attachments`, `conversation_feedback`, `ai_generations`, and `ai_usage_records`; related object storage keys. Full table/FK review is in [data-model.md](data-model.md).
- **Tenant enforcement**: Tenant context and tenant Unit of Work for tenant queries/writes; RLS and composite tenant FKs; module public interfaces; tenant prefix validation for object keys. Any cross-tenant scheduler claim is a narrow audited function returning only tenant/job IDs.
- **Cross-tenant risks**: Guessed customer/conversation IDs, wrong-tenant policy IDs, mixed-tenant batches, and object-key confusion. Tests MUST cover each.
- **Untrusted input**: Period values, category names, subject IDs, hold reasons, and cancellation IDs are validated. Hold reasons are length-limited and treated as untrusted data.
- **Secrets**: No new secret. Object storage credentials remain in existing server configuration.
- **Audit events**: Policy and hold changes use the normal append-only `audit_logs` path. Retention never deletes audit rows and does not create a duplicate ledger. No customer text is copied into audit details.
- **AI/tool impact**: None; AI log rows are a retention category only.

## Data Changes

- Add retention-owned policy and batch-outcome tables; add hold and processed columns to owner tables using expand-first migrations, tenant IDs, RLS, and composite tenant FKs.
- Store holds on `customers` and `conversations`; do not add a `retention_holds` table or duplicate audit ledger. Write policy/hold changes through the normal audit path and never delete audit rows.
- Preserve existing 90-day integration/notification sweeps. Extend MOH-101 erasure with hold checks and clear 409/deferred behavior.
- See [data-model.md](data-model.md) for current schema, personal-data table coverage, FK behavior, and analytics dependencies.

## API Contracts

- `GET /api/v1/tenant/retention`: requires `settings.manage`; returns currently shipped category values and pending effective changes. A category is listed only after its deleter and tests ship.
- `PUT /api/v1/tenant/retention`: requires `settings.manage` and a fresh MFA step-up; replaces settings for currently shipped categories atomically and returns effective/pending state. Invalid range/unavailable category returns RFC 9457 422; missing permission returns 403; stale or missing step-up returns 401.
- `PUT /api/v1/tenant/conversations/{id}/legal-hold` and `PUT /api/v1/tenant/customers/{id}/legal-hold`: require the existing conversation/customer management permission plus `settings.manage`; accept `{held, reason?}`; unknown/wrong-tenant ID returns 404.
- `GET /api/v1/tenant/retention/runs`: requires `settings.manage`; paginated newest-first batch outcomes, without content or object keys.

## Test Strategy

- **Unit**: Bounds, policy-change classification, effective-time and cancellation rules, cutoff calculation, and batch counters.
- **Integration (real PostgreSQL/Redis/storage)**: Migration/RLS, tenant policy, queue leases, each category, object deletion retry, hold race, idempotency, and outcome persistence.
- **Contract**: OpenAPI request/response/error schemas and permission coverage for each route.
- **Negative/security**: Unauthorized, wrong tenant, malformed bounds/category/IDs, hold bypass race, tenant-prefixed object key violations, and policy-change cancellation after activation.
- **Analytics invariance**: Before/after assertions for every aggregate reader listed in data-model.md, including `escalations::sla::breach_rate_periods`.
- **Erasure/deletion guard**: Requests and workers refuse/defer held customers or conversations; tests cover MOH-101 and every repository-discovered delete/anonymize entry point.
- **Batch selection**: Verify held, `open`/`pending`, and processed rows are excluded before `LIMIT`; verify effective policy is re-read for every batch.
- **Storage concurrency**: Verify no row lock spans storage calls and hold writes during a durable deletion intent return 409.
- **AI evaluation**: N/A; no model behavior changes.

## Success Criteria / Acceptance Criteria

- **SC-001**: All four categories start OFF for every tenant and retain data indefinitely until explicitly enabled.
- **SC-002**: 100% of invalid retention periods outside 30–3650 days are rejected; valid boundary values are accepted.
- **SC-003**: Every enable/shorten action is auditable, has at least 24 hours of undo time, and cannot be applied by a caller lacking `settings.manage`.
- **SC-004**: A held subject or `open`/`pending` conversation and its children are never mutated by retention, including under a concurrent hold race.
- **SC-005**: Each enabled category has integration coverage proving expired data is processed, unexpired data is retained, and retry is safe.
- **SC-006**: Analytics outputs before and after anonymization are equal for the same range and filters.
- **SC-007**: Every worker run reports counts and failures without exposing message content, customer identifiers in logs, or storage credentials.

## Assumptions

- The settled limits apply to category values; OFF is represented distinctly from an enabled 3650-day period.
- Cutoffs use UTC and strict `<`: conversations/messages and their attachments use the parent conversation age anchor `GREATEST(closed_at, last_activity_at)` (never `updated_at`, which retention's own writes would reset); AI generations and usage rows each use their own `created_at`; inactive customers use latest `messages.created_at` where `kind = 'customer'`, or `customers.created_at` when none exists. Already pending/complete MOH-101 erasures are excluded.
- `open` and `pending` conversations and their attachments are protected. Only `resolved` and `closed` conversations can be selected. Any `open`/`pending` conversation defers customer anonymization.
- Reopening clears the conversation processed marker and resets its retention age anchor; prior redaction remains, and newly added content waits for a subsequent finished interval.
- Existing retention inventory, live test database FK catalog, and aggregate SQL are authoritative. Unknown future tables require inventory/FK review before joining a category.
- `settings.manage` is the existing permission for tenant-wide retention administration; legal-hold route permissions must also enforce the existing subject-specific permission.
