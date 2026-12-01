# Implementation Plan: Paddle Billing

**Spec**: [spec.md](spec.md) | **ADR**: [ADR-021](../../docs/adr/0021-paddle-billing.md) |
**Research**: [research.md](research.md)

## Design

```text
browser --> API --> billing --> provider port --> Paddle adapter --> Paddle API
browser --> checkout origin (static page + Paddle.js) --> Paddle
Paddle  --> POST /api/v1/hooks/billing/paddle (gateway) --> billing_provider_events
billing worker --> apply events / switch pending plans / reminders / overage charges
ai::usage::insert --> billing::overage::record (same transaction)
enforcement::check and overview --> billing::policy (one pause rule)
```

- **Layers** (ADR-017): new billing code splits into domain (status mapping, pause rule, overage
  arithmetic, no SQLx or HTTP), application (use cases and the provider port), infrastructure
  (SQL and the Paddle adapter) and API.
- **Provider adapter**: HTTP client built by `shared/outbound` as the `paddle` integration, with
  `APP_HTTP_PADDLE_*` timeouts and a circuit breaker. The base URL is configurable so tests can
  point it at a stand-in; no stand-in ships in production code.
- **Webhook**: part of the gateway's hook routes (ADR-010), outside tenant authentication. It
  writes the event and returns. `billing_provider_events` is platform-global.
- **Worker**: started from `spawn_workers`. It claims only due events, ordered by
  `(available_at, id)`, reclaims stale claims, releases on every error path and takes a per
  subscription lock while applying. Tenant resolution uses an audited `xtenant` function; changes
  then run in the tenant Unit of Work.
- **Pause rule**: `billing::policy` takes the subscription, usage, overage state and the time, and
  returns allowed, reason and the date replies will pause. New reasons: `overage_limit`,
  `overage_unpriced`.
- **Overage**: `ai` passes each recorded call to `billing` inside the usage transaction. Before a
  reply, it tells the gate which credential scope that reply will use. Billing takes the tenant's advisory lock before
  it reads earlier usage. `ai` depends on `billing`, never the reverse.
- **Charges**: `pending → sending → sent`, or `failed` (definite refusal, retried when it can
  succeed), `unknown` (reconciled), `needs_review`, `uncollected`. A stale `sending` row is
  `unknown`. Each charge owns the entries it covers, so one entry is never charged twice. The
  charge reference goes in the non-catalog price.
- **Checkout page**: static HTML and script without a framework, served by the proxy on
  `APP_CHECKOUT_DOMAIN`. It receives `_ptxn`, initialises Paddle.js with the public client token
  and environment from a served config file, and returns to the dashboard billing page. Its
  policy allows only itself and the Paddle origins confirmed by the sandbox checklist.

## Configuration

| Variable | Meaning |
| --- | --- |
| `APP_PADDLE_API_KEY` | Server API key (secret) |
| `APP_PADDLE_WEBHOOK_SECRET` | Notification destination secret (secret) |
| `APP_PADDLE_API_BASE_URL` | Default `https://api.paddle.com` |
| `APP_PADDLE_WEBHOOK_TOLERANCE_SECS` | Default 300 |
| `APP_CHECKOUT_BASE_URL` | Origin checkout links must have |
| `APP_CHECKOUT_DOMAIN` | Proxy hostname of the checkout page |
| `PADDLE_CLIENT_TOKEN`, `PADDLE_ENVIRONMENT` | Public values for the checkout page |

What each process needs:

- `gateway`: the webhook secret only. It never holds the API key. Without the secret the webhook
  is not mounted.
- `api` and `worker`: the API key and `APP_CHECKOUT_BASE_URL`, together or not at all. Without
  them self-serve endpoints answer `409` with a stable problem code.
- `all`: the three together or none.

A split deployment must configure both sides; the deployment runbook says so.

## Delivery

One pull request each, in order. Each leaves `master` working with Paddle unconfigured.

1. Spec and ADR.
2. Provider port, webhooks, subscription sync, grace period, reminders, manual-change rule,
   platform price link and issues.
3. Checkout, plan changes, cancellation, payment method, invoices, tenant UI, checkout page.
4. Overage: markup, settings, accrual, enforcement, charges and their UI.

## Constitution Check

- ✅ **I. Tenant isolation**: tenant tables with RLS and harness; webhook tenant from server
  mappings only; no portal.
- ✅ **II. Secure by default**: permission per endpoint, signed webhook with replay protection,
  audit records, no card data.
- ✅ **III. AI constrained**: only the existing gate changes.
- ✅ **IV. Module boundaries**: `ai → billing` as today; billing keeps its tables; its existing
  usage reads do not grow.
- ✅ **V. Spec-driven**: this folder; no stubbed provider in production.
- ✅ **VI. Tests**: see the spec's test strategy.
- ✅ **VII. Observability**: counters for events and charges by outcome, queue age, alerts and
  runbook entries; no tenant labels.
- ✅ **VIII. Contracts & types**: `/api/v1`, OpenAPI, generated client, typed errors.
- ✅ **IX. Simplicity**: no new infrastructure; ADR-021 records the provider and the second origin.
- ✅ **X. Data integrity**: additive migrations, unique event and entry keys, intent before call.
- ✅ **XI. Resilience & scale**: timeouts, breaker, backoff, per-tenant rate limits, keyset lists.
- ✅ **XII. UX**: states, i18n, RTL and accessibility in the spec.

## Risks

- Behaviour is untested against Paddle until the sandbox checklist runs.
- The checkout policy may need more Paddle origins; the page must fail visibly, not silently.
- Initial dashboard bundle budgets are tight; billing UI stays in lazy chunks.
