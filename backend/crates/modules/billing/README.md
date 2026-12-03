# `billing` module

Provides plan management, tenant billing status, Paddle payments and dunning for AI customer service workspaces.

## Responsibility

Owns the platform plan catalog, tenant subscriptions, Paddle checkout bindings, normalized provider events, paid transaction records and reminder-email outbox. Usage comes from the existing read-model exception documented in `backend/tools/module-boundaries.json`.

- Owns plan and subscription lifecycle, provider event processing and billing reminders.
- Does not own usage records; it reads the named analytics read model in `backend/tools/module-boundaries.json`.

## Public interface

### HTTP endpoints

| Method | Path | Permission | Purpose |
| -- | -- | -- | -- |
| `GET` | `/api/v1/tenant/billing/overview` | `billing.view` | Show the current plan, usage and pause state. |
| `GET` | `/api/v1/tenant/billing/plans` | `billing.view` | List active Paddle-linked plans and the tenant's current and pending plan. |
| `POST` | `/api/v1/tenant/billing/checkout` | `billing.manage` | Create or reuse a tenant-mapped Paddle checkout. |
| `POST` | `/api/v1/tenant/billing/subscription/change/preview` | `billing.manage` | Preview an immediate plan change or next-period downgrade. |
| `POST` | `/api/v1/tenant/billing/subscription/change` | `billing.manage` | Request a Paddle-confirmed plan change. |
| `DELETE` | `/api/v1/tenant/billing/subscription/pending-change` | `billing.manage` | Undo a pending downgrade. |
| `POST` | `/api/v1/tenant/billing/subscription/cancel` | `billing.manage` | Cancel at renewal (immediately for an already-paused subscription). |
| `DELETE` | `/api/v1/tenant/billing/subscription/cancel` | `billing.manage` | Undo a scheduled cancellation. |
| `POST` | `/api/v1/tenant/billing/subscription/payment-method` | `billing.manage` | Issue a payment-method update link. |
| `GET` | `/api/v1/tenant/billing/invoices` | `billing.view` | List completed payments with keyset pagination. |
| `POST` | `/api/v1/tenant/billing/invoices/{id}/download` | `billing.manage` | Issue a Paddle invoice PDF link. |
| `GET` | `/api/v1/platform/billing/plans` | `platform.billing.view` | List plans. |
| `POST` | `/api/v1/platform/billing/plans` | `platform.billing.manage` | Create a plan. |
| `PATCH` | `/api/v1/platform/billing/plans/{plan_id}` | `platform.billing.manage` | Change plan status. |
| `GET` | `/api/v1/platform/billing/subscriptions` | `platform.billing.view` | List tenant subscriptions. |
| `PUT` | `/api/v1/platform/billing/tenants/{tenant_id}/subscription` | `platform.billing.manage` | Assign a plan manually. |
| `PUT` | `/api/v1/platform/billing/plans/{plan_id}/provider-price` | `platform.billing.manage` | Link a verified monthly Paddle price. |
| `GET` | `/api/v1/platform/billing/issues` | `platform.billing.view` | List provider issues. |
| `POST` | `/api/v1/platform/billing/events/{id}/retry` | `platform.billing.manage` | Retry a corrected provider issue. |
| `POST` | `/api/v1/hooks/billing/paddle` | Signed Paddle webhook | Validate and enqueue a normalized event. |

### Rust API for other modules

| Item | Purpose |
| -- | -- |
| `billing::enforcement::check` | Apply the tenant billing gate before an AI reply. |
| `billing::application::PaddleProvider` | Read prices/subscriptions; create checkouts; preview and change subscriptions; cancel immediately or schedule/undo a scheduled cancellation; and issue payment-method and invoice links. |
| `billing::infrastructure::events` | Process provider events and deliver billing reminders. |

## Layers

- `domain`: subscription status, event ordering, grace-period and webhook validation rules. No SQL,
  HTTP or vendor SDK dependencies.
- `application`: ports and provider-facing value types.
- `infrastructure`: SQL repositories/workers and the Paddle HTTP adapter built through
  `shared/outbound`, guarded by the shared circuit breaker.
- `api`: HTTP validation and mapping to public responses.

## Owned tables

| Table | Tenant-scoped | Purpose |
| -- | -- | -- |
| `billing_plans` | No | Platform billing plan catalog. |
| `tenant_subscriptions` | Yes (`tenant_id`) | Current manual or Paddle subscription state. |
| `billing_checkouts` | Yes (`tenant_id`) | Server-created transaction/subscription bindings. |
| `billing_transactions` | Yes (`tenant_id`) | Completed payments. |
| `billing_provider_events` | No (platform-global) | Normalized provider events and processing state. |
| `billing_emails` | Yes (`tenant_id`) | Dunning and subscription-notice outbox. |

Migrations: `0059_billing_foundation.sql`, `0107_paddle_billing_foundation.sql`,
`0108_validate_paddle_billing_foundation.sql`, `0109_paddle_event_resolution.sql`,
`0110_billing_workers.sql`, `0111_validate_billing_workers.sql`,
`0112_paddle_billing_safety_indexes.sql`, `0113_validate_paddle_status.sql`,
`0114_paddle_tenant_lifecycle.sql`, `0115_validate_paddle_tenant_lifecycle.sql`.

Tenant-owned rows use the tenant Unit of Work and RLS. Tenant mapping for provider events is only
through server-created checkout transaction and subscription bindings via audited `xtenant`
functions. An `expired` checkout has timed out locally. A manual assignment after a Paddle
subscription detaches all tenant checkouts in `open`, `completed`, or `expired` state regardless of
whether they have a subscription binding, so late events are ignored.

## Events

### Published

| Event type | When | Payload |
| -- | -- | -- |
| None | This module does not publish domain events to `outbox_events`. | — |

### Consumed

| Event type | From | What this module does |
| -- | -- | -- |
| Paddle subscription and transaction notifications | Paddle webhook | Stores a normalized event for the billing worker; duplicates are ignored. |

## Permissions

| Permission | Allows | Default roles |
| -- | -- | -- |
| `billing.view` | Read tenant billing overview, plans and invoices. | Owner, Admin |
| `billing.manage` | Manage tenant checkouts, plan changes, cancellations, payment methods and invoice downloads. | Owner |
| `platform.billing.view` | Read platform plans, subscriptions and provider issues. | Super Admin, Finance |
| `platform.billing.manage` | Manage plans, assignments, price links and issue retries. | Super Admin, Finance |

Audit actions: `billing_plan.created`, `billing_plan.status_changed`,
`billing_plan.provider_price_changed`, `billing_subscription.changed`,
`billing_subscription.provider_changed`, `billing_subscription.deleted_tenant_canceled`,
`billing_transaction.completed`, `billing_provider_event.retried`,
`billing_checkout.requested`, `billing_checkout.opened`, `billing_checkout.intent_expired`,
`billing_plan.change_requested`,
`billing_plan.change_undo_requested`, `billing_plan.change_undone`, `billing_plan.change_undo_reconciled`,
`billing_plan.pending_change_applied`, `billing_plan.pending_change_unconfirmed`,
`billing_subscription.cancel_requested`, `billing_subscription.cancel_undo_requested`,
`billing_subscription.cancel_undone`, `billing_payment_method.link_issued`,
`billing_invoice.download_link_issued`.

Checkout actions are limited to 10 Paddle calls per tenant per 60 seconds. Expired open checkouts
are marked `expired` on the next checkout request for that tenant. A reused transaction that Paddle
reports missing or canceled is retired and replaced immediately; a paid or completed transaction
returns `409` and stays for the webhook to reconcile. Replacement rechecks for a live Paddle
subscription under the tenant advisory lock before retiring the old checkout. Open intents without a Paddle transaction are
abandoned after two minutes; provider failures and invalid checkout links expire their intents
immediately so the tenant can retry. The billing event worker applies confirmed downgrades at
their effective date. Until then, and while a confirmed due downgrade awaits application, the
tenant cannot reserve a replacement change. An immediate intent can be hidden from the overview
and plans after its effective time and still return `409` during its two-minute request reservation.
The sweep keeps unconfirmed intents for late webhook matching for up to 24 hours after their
effective date. An eligible replacement may reserve the row before that sweep deadline.

Pending downgrade undo reserves its own token outside the 30-minute renewal window. The sweep
keeps the downgrade on hold until undo is confirmed or the provider outcome is reconciled.
A definitive rejection of a first undo releases the reservation and preserves the downgrade.
A fresh webhook or a worker read of the current Paddle price resolves an ambiguous response.
The worker starts checking two minutes after the request and retries inconclusive reads after
one minute. The tenant can retry a recorded ambiguous request while the downgrade is eligible
for undo. Successful undo records a timestamp fence against older price snapshots.
Provider-issued checkout and payment-method links are returned only when their origin matches
the configured checkout origin. Invoice PDF links use Paddle's separate PDF host and are not covered
by that checkout-origin check.

An already-paid checkout that creates a second live subscription is recorded as a `conflict` provider
event; the original tenant subscription and plan remain in place. The event appears in Platform →
Billing → Provider issues and increments `billing_provider_event_issues`. Verify the second payment
and its subscription ID in Paddle; cancel that duplicate subscription there if it is still live, then
refund its payment. Do not change the original tenant subscription or local plan to reconcile the
duplicate payment.

Cancellation requests are stored separately from Paddle-confirmed `cancel_scheduled_at`. Only a
successful Paddle cancellation response or a newer webhook reporting a scheduled cancellation sets
the pause date. A webhook with an explicit `scheduled_change: null` clears it; a webhook that omits
the field leaves the last confirmed state unchanged. Failed cancel/undo calls clear only their
request marker, leaving entitlements aligned with the last confirmed Paddle state.
Plan changes and cancellation/undo calls remain in flight until the provider response settles;
completion and cleanup writes are conditional on the request token. Payment-method update links are
available only for automatically collected subscriptions whose raw Paddle status is `active` or
`past_due`.

## Configuration

See [configuration.md](../../../../docs/configuration.md) for Paddle credentials, process modes and HTTP timeouts.

## Tests

Billing domain and provider tests live in `backend/crates/modules/billing/`; HTTP integration tests
live in `backend/crates/server/tests/billing_platform.rs`. Run with the disposable PostgreSQL and
Redis stack and `REQUIRE_DB_TESTS=1`. `backend/crates/shared/db/tests/tenant_isolation.rs` covers
forced-RLS isolation for billing-owned tenant tables.

The local access state and Paddle's raw lifecycle status are stored separately. Paddle `paused`
maps to local `canceled` so AI replies stop, but the provider subscription remains live until
Paddle reports `canceled`. A later `active` event resumes access, and manual assignment is allowed
only after Paddle reports the terminal status.
