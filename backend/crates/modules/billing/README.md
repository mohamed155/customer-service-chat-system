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
| `billing::application::PaddleProvider` | Read prices/subscriptions and cancel provider subscriptions. |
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
`0112_paddle_billing_safety_indexes.sql`, `0113_validate_paddle_status.sql`.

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
| `billing.view` | Read tenant billing overview. | Owner, Admin, Manager, Agent, Viewer |
| `platform.billing.view` | Read platform plans, subscriptions and provider issues. | Super Admin, Finance |
| `platform.billing.manage` | Manage plans, assignments, price links and issue retries. | Super Admin, Finance |

Audit actions: `billing_plan.created`, `billing_plan.status_changed`,
`billing_plan.provider_price_changed`, `billing_subscription.changed`,
`billing_subscription.provider_changed`, `billing_subscription.deleted_tenant_canceled`,
`billing_transaction.completed`, `billing_provider_event.retried`.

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
