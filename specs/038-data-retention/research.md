# Research: Per-Tenant Data Retention

## Scope and sources reviewed

This is a docs-only specification/design revision. Reviewed the constitution, architecture, ADR-020 and privacy worker/customer/conversation owner functions, retention inventory, analytics and aggregate SQL, conversation status domain, migrations through 0118, and the live isolated `fix184b` test database catalog using read-only `pg_class` and `pg_constraint` queries from the named scratchpad environment.

## Decisions

### 1. Policy and exposure

Four categories are OFF by default and support whole-day periods 30–3650. Tightening (enable or shorten) takes effect after at least 24 hours and can be cancelled; disabling/lengthening applies immediately. API and UI expose a category only after its production worker path plus security and invariance tests ship. This keeps a setting from promising deletion that does not work yet.

### 2. Exact cutoffs and status handling

- Conversations/messages: `GREATEST(closed_at, last_activity_at) < cutoff`, status exactly `resolved` or `closed`, and `content_expired_at IS NULL`.
- Attachments: parent conversation `GREATEST(closed_at, last_activity_at) < cutoff`, status exactly `resolved` or `closed`; attachment rows have no separate category clock. Attachments under `open` and `pending` are protected.
- AI logs: each generation and usage row independently uses its own `created_at < cutoff` and its own null processed marker.
- Inactive customers: latest `messages.created_at` where `kind = 'customer'` is `< cutoff`, or `customers.created_at < cutoff` if no such message exists; exclude `erasure_pending_at`/`erased_at` customers and defer when any conversation is `open` or `pending`.

Current conversation values are `open`, `pending`, `resolved`, and `closed`. `open`/`pending` are active; `resolved`/`closed` are finished. Unknown stored values fail closed and are treated as active. All comparisons use UTC and strict `<`.

### 3. Holds, erasure, and lock order

Store holds directly on `customers` and `conversations`. Customer hold protects customer data and conversation descendants, attachments, and attributable AI logs. Conversation hold protects that conversation and blocks anonymizing its customer. `customers.erase` and queued MOH-101 workers refuse/defer held subjects with a clear 409/state. Other customer/conversation delete and anonymize paths use the same guard.

Lock order matches MOH-101: privacy request/claim row, customer row, conversation rows in ascending ID order, then child owner rows. Conversation-only work locks customer first when linked, then conversation. Never acquire a customer after a conversation. Hold updates lock the same subject row.

### 4. Storage deletion and the hold gap

Do not hold PostgreSQL row locks while calling object storage. Under customer-then-conversation locks, re-read policy/hold/status and persist a durable attachment delete intent; commit; delete the object with bounded timeout; then reacquire subject locks and recheck before deleting the row. A hold request while the intent is outstanding returns 409 and changes no hold state, then can be retried. This explicit conflict prevents a hold from becoming effective between its check and irreversible object deletion. Storage failure leaves the row and intent retryable; NotFound is success.

### 5. Processed rows and reopen behavior

Retained rows need processed markers so they do not occupy every later batch: `conversations.content_expired_at`, `customers.retention_anonymized_at`, and markers on AI generation/usage rows. Exclude markers in candidate SQL before `LIMIT`. A successful reopen clears the conversation marker and updates its age anchor (`updated_at`) atomically with the reopening message/state change. Previous redaction is irreversible and remains; newly added content is eligible only after a subsequent resolved/closed interval ages past its cutoff.

### 6. Audit and batch records

Policy, cancellation, activation and hold changes use the normal audit application path to write append-only `audit_logs`. Retention never deletes audit rows and creates no duplicate policy/hold ledger. Keep a separate retention batch outcome table for worker counts/status/retry evidence, without subject content or object keys.

### 7. Analytics preservation

Preserve structural inputs for analytics query families, escalation SLA aggregates, AI usage summary, billing usage, and platform aggregates. In particular retain conversation and escalation timestamps/status/associations, message kind/time, feedback rating/time/channel, AI usage numeric counts/status/model/provider/time, generation-to-usage links, and `sla_breaches` associations/kinds/timestamps. Scrub content and direct correlation fields only. Required readers are enumerated in [data-model.md](data-model.md).

### 8. Existing independent retention

Keep integrations’ 90-day `integration_retention_sweep` and notification/email retention unchanged. `billing_emails` and `notification_email_*` tables have no customer/conversation FK; delivery rows cascade from notifications and digest references set null. Customer erasure may still scrub attributable notification content using existing owner operations.

## Live FK and delete-path review

The read-only test DB `pg_class`/`pg_constraint` inspection confirmed: conversations reference customers with tenant-qualified NO ACTION; message, feedback, AI generation, escalation/SLA, tool-request and WhatsApp children reference conversations with NO ACTION; citations reference messages with CASCADE; attachments reference messages with NO ACTION; AI generations reference conversation/trigger message with RESTRICT and nullable response/usage links with SET NULL; privacy requests reference customers; widget sessions reference customers with SET NULL. Therefore retention preserves parent rows and invokes owner scrubbers in dependency order.

The same catalog query covered `billing_emails`, `notification_email_defaults`, `notification_email_deliveries`, `notification_email_digests`, `notification_email_preferences`, and `notification_email_suppressions`. They reference tenants/memberships; delivery-to-notification is CASCADE and delivery-to-digest is SET NULL. No email table has a customer or conversation FK.

Repository-wide search identified the MOH-101 privacy request API and worker as the production customer erasure flow, with `customers::customer_privacy` and other module privacy functions as owner scrubbers. Direct `DELETE FROM customers`/`conversations` matches outside owner attachment deletion are test cleanup. Implementation task T001 repeats this inventory and must update it if any new production delete path exists at implementation time. The same lock/hold guard is required at the public erasure boundary, every worker step, and every independently callable destructive owner operation.
