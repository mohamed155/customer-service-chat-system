# Billing module

## Responsibility

Owns the platform plan catalog, tenant subscriptions, Paddle checkout bindings, normalized Paddle
events, paid transaction records, and the reminder-email outbox. Reads usage through the existing
read-model exception documented in `backend/tools/module-boundaries.json`.

## Public interfaces

- Tenant overview and the AI reply gate use the same domain pause policy.
- `api::webhook::receive` validates Paddle's raw-body signature and stores a normalized event.
- `application::PaddleProvider` exposes only price/subscription reads and immediate cancellation.
- Platform routes link immutable verified prices, list event issues, and retry an issue.
- `infrastructure::events` applies events, dispatches reminders and cancels Paddle subscriptions
  for deleted tenants.

## Layers

- `domain`: subscription status, event ordering, grace-period and webhook validation rules. No SQL,
  HTTP or vendor SDK dependencies.
- `application`: ports and provider-facing value types.
- `infrastructure`: SQL repositories/workers and the Paddle HTTP adapter built through
  `shared/outbound`, guarded by the shared circuit breaker.
- `api`: HTTP validation and mapping to public responses.

## Owned tables

`billing_plans`, `tenant_subscriptions`, `billing_checkouts`, `billing_transactions`,
`billing_provider_events` (platform-global) and `billing_emails`. Tenant-owned rows use the tenant
Unit of Work and RLS. Tenant mapping for provider events is only through server-created checkout
transaction and subscription bindings via the audited `xtenant` functions.

The local access state and Paddle's raw lifecycle status are stored separately. Paddle `paused`
maps to local `canceled` so AI replies stop, but the provider subscription remains live until
Paddle reports `canceled`. A later `active` event resumes access, and manual assignment is allowed
only after Paddle reports the terminal status.
