# Data Model: Email Notifications and Preferences

One migration, expand-only. All five tables are owned by the `notifications` module, carry a non-null
`tenant_id`, use UUIDv7 primary keys, enable row-level security keyed on `app.tenant_id`, and reference
`tenant_memberships` with a composite `(tenant_id, membership_id)` foreign key. Each gets an entry in the
tenant-isolation harness and, where it is read cross-tenant by the worker, an audited `xtenant` function.

Notification kinds are the existing text values: `escalation.new`, `conversation.assigned`,
`ai.response_failed`, `tool.approval_required`. Each table checks `kind` against that list.

## notification_email_preferences

A member's own choice for one kind.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | primary key |
| `tenant_id` | uuid | not null |
| `membership_id` | uuid | composite FK to `tenant_memberships` |
| `kind` | text | checked against the kind list |
| `enabled` | boolean | not null |
| `mode` | text | `immediate` or `digest`, not null |
| `updated_at` | timestamptz | not null |

Unique `(tenant_id, membership_id, kind)`. Written only by that member (and by the unsubscribe token for
`enabled = false`).

## notification_email_defaults

The tenant's default for one kind.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | primary key |
| `tenant_id` | uuid | not null |
| `kind` | text | checked |
| `enabled` | boolean | not null |
| `mode` | text | `immediate` or `digest` |
| `updated_by_membership_id` | uuid | composite FK |
| `updated_at` | timestamptz | not null |

Unique `(tenant_id, kind)`. Written only with `settings.manage`.

Resolution order for a member and kind: preference row, else defaults row, else the platform default in
the domain layer (see ADR-024).

## notification_email_deliveries

One intent per notification and recipient; also the cap ledger and the digest queue.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | primary key |
| `tenant_id` | uuid | not null |
| `notification_id` | uuid | composite FK to `notifications`; unique |
| `membership_id` | uuid | composite FK |
| `kind` | text | copied for filtering |
| `status` | text | see states below |
| `skip_reason` | text null | set when `skipped` |
| `attempts` | int | not null, default 0 |
| `available_at` | timestamptz | next claim time (backoff) |
| `claimed_until` | timestamptz null | lease |
| `sent_at` | timestamptz null | set when `sent`; indexes the cap query |
| `digest_id` | uuid null | composite FK to `notification_email_digests`, set when folded into one |
| `created_at` | timestamptz | not null |

Unique `(notification_id)`. Indexes: `(available_at) WHERE status IN ('pending','retry')` for the claim;
`(tenant_id, membership_id, sent_at) WHERE sent_at IS NOT NULL` for the cap; `(tenant_id, membership_id)
WHERE status = 'digest_pending'` for the digest scan. No address and no body is stored.

States: `pending` to one of `skipped`, `digest_pending`, `sending`; `sending` to `sent`, `retry` (temporary
failure, backoff, at most 5 attempts) or `failed` (attempts exhausted or a permanent rejection);
`digest_pending` to `sent` when its digest is sent, or `skipped` when the item is resolved first. Skip
reasons: `preference_off`, `member_inactive`, `address_invalid`, `address_suppressed`, `item_resolved`.

## notification_email_digests

One digest per member per day.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | primary key |
| `tenant_id` | uuid | not null |
| `membership_id` | uuid | composite FK |
| `digest_day` | date | UTC day |
| `status` | text | `sending`, `sent`, `retry`, `failed` |
| `item_count` | int | not null |
| `attempts`, `available_at`, `claimed_until`, `sent_at` | | as for deliveries |

Unique `(tenant_id, membership_id, digest_day)`.

## notification_email_suppressions

An address that must not receive notification email, for one member in one tenant.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | primary key |
| `tenant_id` | uuid | not null |
| `membership_id` | uuid | composite FK |
| `address` | citext | the address that was rejected |
| `reason` | text | `permanent_failure` (the only value today) |
| `created_at` | timestamptz | not null |
| `lifted_at` | timestamptz null | set by re-enable |
| `lifted_by_membership_id` | uuid null | the member who re-enabled |

Partial unique `(tenant_id, membership_id, address) WHERE lifted_at IS NULL`. The address is personal
data the platform already holds in `users`; it is stored here so the suppression still matches after a
later address change only when the address is the same one.

## Not changed

`notifications` and the outbox tables are read, not altered. The `users` and `tenant_memberships` tables
belong to `identity` and `tenancy`; the worker reads them only through their public directory functions
(`tenancy::directory`, and a new `identity::directory::contact_addresses`).

## Retention

A sweep in the email worker deletes `sent`, `skipped` and `failed` delivery rows and their digests older
than `APP_EMAIL_DELIVERY_RETENTION_DAYS` (default 90). Preferences, defaults and open suppressions are kept.
