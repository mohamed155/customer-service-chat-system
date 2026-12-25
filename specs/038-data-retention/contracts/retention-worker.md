# Retention Worker Contract

## Work item and policy refresh

One work item is `(tenant_id, category, effective_policy_version, lease_token, bounded subject IDs)`. The claim returns only enough metadata to start a tenant-scoped Unit of Work. At the start of every batch, reload the currently effective policy and recompute the cutoff; discard the claim if the category is disabled or no longer available. Before every item mutation, reload/revalidate effective policy and subject state under lock. A stale policy snapshot never authorizes deletion.

All cutoffs are UTC and strict `<`. The batch limit is applied only after excluded subjects are removed from the candidate relation, so held, active, and processed records cannot fill a batch.

## Exact category selection

| Category | Cutoff and candidate predicate | Protected data / mutation |
|---|---|---|
| `conversations_messages` | `GREATEST(closed_at, last_activity_at) < cutoff`; status is exactly `resolved` or `closed`; `content_expired_at IS NULL`; neither conversation nor customer held. | `open` and `pending` rows and children are ineligible. Scrub personal message bodies, citations, feedback comments, and attributable child content through owning modules; retain analytics fields and parent rows. Stamp `content_expired_at` only after successful completion. |
| `attachments` | Parent conversation status exactly `resolved` or `closed`, `GREATEST(closed_at, last_activity_at) < cutoff`, and attachment row still exists; neither conversation nor customer held. Attachment itself has no independent age policy. | Attachments of `open`/`pending` conversations are protected. Delete object and then locator through the no-row-lock protocol below. |
| `ai_logs` | Each `ai_generations.created_at < cutoff` or `ai_usage_records.created_at < cutoff`; that row’s content-expiry marker is null. | For attributable rows, a held customer/conversation or linked `open`/`pending` conversation protects the row. Unattributed rows are eligible by age. Clear captured content/correlation and stamp marker; retain numeric usage, status, model/provider, timestamps and analytic links. |
| `inactive_customers` | Latest `messages.created_at` where `kind = 'customer'` across the customer’s conversations, or `customers.created_at` if none, is `< cutoff`; `retention_anonymized_at IS NULL`, `erasure_pending_at IS NULL`, and `erased_at IS NULL`. | Exclude a held customer, any customer with an `open`/`pending` conversation, or any customer with a held conversation. Anonymize identifiers via owner scrubbers, preserve customer tombstone and stamp marker. |

`resolved` and `closed` are the only finished conversation states in the current model. `open` and `pending` are active. Unknown stored status values must be treated as active and excluded.

## Locking and erasure coordination

Lock order matches MOH-101 and is mandatory for all paths that touch both subject levels:

1. Lock the privacy request/claim row when the operation has one.
2. Lock the customer row `FOR UPDATE`.
3. Lock that customer’s conversation rows in ascending ID order `FOR UPDATE`.
4. Lock or mutate child-owner rows in deterministic owner order.

Conversation-only work locks the linked customer first (if present), then the conversation. Never acquire a customer lock after a conversation lock. Hold writes use the same row and therefore serialize with subject mutations. All database operations run through each owning module’s tenant Unit of Work.

MOH-101 erasure checks customer and all conversation holds before queueing (409), and repeats the check in each worker step under these locks. If a hold appears after queueing but before a step, the worker records held/deferred and stops before mutating that step or any later step. Other direct delete/anonymize entry points use the same guard; lower-level scrubbers are not callable as unguarded end-user operations.

## Attachment object deletion (no row locks across storage)

1. Start tenant UoW; lock customer then conversation; re-read effective policy, status, and both hold columns.
2. Persist a durable intent for this attachment and commit the transaction. The intent makes the object operation explicit and retryable.
3. Call object storage with a bounded timeout and tenant-prefix/key validation, holding no PostgreSQL row locks. NotFound is successful deletion; other errors retain intent and locator for retry.
4. Start a fresh tenant UoW; reacquire customer then conversation; re-read policy, status, hold, and intent. Remove the locator row only when the intent is still valid and the object delete succeeded (or returned NotFound), then complete the intent and commit.

A hold write that arrives while the durable intent exists returns 409 and does not change hold columns. The caller retries once the intent settles. This is the explicit outcome for a hold request in the gap: it cannot become effective after the check while the irreversible object delete proceeds. If the database step after object deletion fails, retry sees NotFound and removes the locator safely. No SQL row lock is held during a storage call.

## Batch execution and processed markers

- Claim bounded tenant/category work with lease and fencing token; isolate failures by item.
- Exclude held, active, or processed subjects in SQL before `LIMIT` and keyset cursor advancement.
- Re-read effective policy at each batch and under the subject lock immediately before mutation.
- Retained rows receive processed markers (`conversations.content_expired_at`, customer anonymization marker, and AI content-expiry markers). Completed rows are not selected on later sweeps.
- If a redacted conversation reopens, its owner clears `content_expired_at` and refreshes its retention age anchor in the same transaction as the reopening message/state change. Existing redactions stay redacted; new content becomes eligible after a later finished interval passes the cutoff.
- Fence late workers by lease token. One item failure does not abort unrelated items. Counts are not incremented as completed until durable owner mutation succeeds.
- Store batch outcomes with safe error codes and counts only. Logs/metrics carry tenant scope and run IDs, never PII, prompt text, or object keys.

## Required invariants and tests

- OFF categories enqueue no destructive work; unavailable categories are not accepted or returned by the API.
- Customer hold protects customer, conversations, attachments and attributable AI logs. Conversation hold protects its records and blocks customer anonymization.
- Every customer/conversation erase or delete path checks hold state; MOH-101 returns a clear 409 or worker held/deferred state.
- Selection excludes held, active and processed rows before batch limit; tests prove these rows cannot starve eligible work.
- Policy change between claim and execution is observed before mutation.
- Analytics invariance covers every reader in `data-model.md`, including `escalations::sla::breach_rate_periods`.
- Cross-tenant IDs and keys have no effect outside the claim’s validated tenant.
