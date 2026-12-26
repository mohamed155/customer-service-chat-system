# Tenant Retention API Contract

All routes are under `/api/v1`, use validated tenant context, and return RFC 9457 Problem Details. Tenant IDs are never accepted from request bodies as scope. A category is returned/accepted only after its worker deletion operation and required security/analytics tests have shipped. The response includes `availableCategories` so clients can hide unavailable slices; unknown or unavailable categories return 422.

## Read and replace tenant policy

### `GET /api/v1/tenant/retention`

Permission: `settings.manage`.

Returns the shipped categories (`conversations_messages`, `attachments`, `ai_logs`, and `inactive_customers`). Each category is `{enabled, periodDays, effectiveAt, pendingChange}`. OFF is `{enabled:false, periodDays:null}`. New tenants default OFF.

### `PUT /api/v1/tenant/retention`

Permission: `settings.manage` and a fresh MFA step-up, matching customer erasure. A missing or stale step-up returns 401 `mfa_step_up_required`.

Request replaces the complete policy for the currently available categories only. `periodDays` is required when enabled and must be an integer from 30 through 3650. Enabling or shortening becomes effective no sooner than 24 hours after request and may be cancelled until activation. Disabling or lengthening applies immediately. The write and its audit record use the normal audit application path in one transaction. Policy storage failures return 503 without internal details.

### `DELETE /api/v1/tenant/retention/pending/{changeId}`

Permission: `settings.manage`. Cancels a pending change before its effective time. An activated, missing, or wrong-tenant change returns 404 or 409 without changing active policy. Cancellation is written through the normal audit path.

## Legal holds

Holds are stored on `customers` and `conversations` rows, not in retention-owned tables. Hold state is read while locking the subject row and every successful set/clear is audited through the normal audit path.

### `PUT /api/v1/tenant/conversations/{conversationId}/legal-hold`

Permission: `conversations.manage` plus `settings.manage`.

### `PUT /api/v1/tenant/customers/{customerId}/legal-hold`

Permission: `customers.manage` plus `settings.manage`.

Request: `{ "held": true|false, "reason": "optional bounded text" }`. Response returns subject type/ID, held state, and the request transaction time as `changedAt`. Customer hold protects customer data, conversations, attachments, and attributable AI logs. Conversation hold protects that conversation and blocks anonymizing its customer.

If an attachment has a durable storage deletion intent in progress, the hold write returns 409 `attachment_deletion_in_progress`, leaves hold state unchanged, and may be retried after that intent settles. This avoids a hold becoming effective after object bytes have irreversibly been removed.

Reopening a conversation before an attachment intent is leased cancels that intent. A reopen while a leased object deletion is in progress is rejected by the database fence so bytes cannot be removed from a conversation that has just become active.

## MOH-101 erasure

`POST /api/v1/tenant/customers/{id}/erase` returns 409 with state `legal_hold_active` when the customer or any linked conversation is held. A hold discovered after a request is queued causes the worker to stop before the next mutation and persist a held/deferred state. Clearing a hold does not automatically resume that request. An authorized caller must submit the erase request again; the existing held request is requeued, its failure and lease state are cleared, and the resubmission is audited.

While a customer hold is active, `PATCH /api/v1/tenant/customers/{id}` returns RFC 9457 409 with code `legal_hold_active` if the normalized request would change the display name, email, phone, metadata, or existing channel-identifier set. A normalized no-op succeeds. Other customer contact-field writers are guarded by the same customer row lock and leave held values unchanged. Adding a new channel identifier remains allowed. When the worker defers a queued erasure because it finds a hold, the same transaction writes a `customer.erase_held` audit record with the privacy request ID in details and the customer ID as the resource.

## Batch outcomes

### `GET /api/v1/tenant/retention/runs?cursor=...&limit=...`

Permission: `settings.manage`. Keyset pagination newest-first. Response includes run ID, available category, cutoff, status, start/end times, scanned/deleted/anonymized/skipped/failed counts and safe error code. It omits message content, customer names/contact details, object keys and storage credentials.

## Error cases

| Status | Condition |
|---|---|
| 400 | Malformed JSON, invalid UUID, unsupported cursor or malformed input |
| 403 | Required permission absent |
| 404 | Subject or change does not exist in validated tenant |
| 409 | Active legal hold on erasure or customer data change; attachment deletion intent blocks hold change; pending change is active/cancelled; conflicting transition |
| 422 | Unavailable/unknown category, missing enabled period, or period outside 30–3650 days |
| 503 | Policy storage unavailable; response contains no internal detail |
