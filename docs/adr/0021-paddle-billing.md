# ADR-021: Paddle Billing for self-serve payments

- **Status:** Accepted
- **Date:** 2026-12-01
- **Deciders:** Mohamed Ramadan (product owner)
- **Related:** MOH-140, MOH-119, [spec 036](../../specs/036-paddle-billing/spec.md),
  [Paddle research notes](../../specs/036-paddle-billing/research.md),
  [spec 031](../../specs/031-billing-foundation/spec.md),
  [ADR-004](0004-multi-tenancy-rls-cells.md), [ADR-006](0006-authorization-model.md),
  [ADR-007](0007-postgres-queue-transactional-outbox.md),
  [ADR-017](0017-module-layering-and-ci-checked-boundaries.md)

## Context

The billing foundation (spec 031) records plans, subscriptions and usage and charges nothing.
Today:

- `billing_plans` holds a display price and allowances; `tenant_subscriptions` holds one row per
  tenant with the status `active`, `past_due` or `canceled`
  (`backend/migrations/0059_billing_foundation.sql`).
- Platform staff set a subscription's plan and status by hand
  (`PUT /platform/billing/tenants/{tenant_id}/subscription`).
- AI replies pause at once on `past_due` or `canceled`. The rule is written twice: in
  `billing::enforcement::check` and again in `get_billing_overview`
  (`backend/crates/modules/billing/src/routes.rs`).
- Every AI call stores its cost and the credential scope that paid for it (MOH-119,
  `backend/crates/modules/ai/src/usage.rs`).
- Tenant Owners hold `billing.manage`; Admins hold `billing.view` only
  (`backend/crates/modules/authz/src/matrix.rs`).
- The dashboard is served with `script-src 'self'` and Trusted Types (`infra/Caddyfile`).

We need self-serve purchase, plan changes, invoices, dunning and usage-based charges, without
card data on our servers. The business is based in Egypt, and selling software internationally
brings sales tax and VAT duties. No Paddle sandbox account exists while this is built.

## Decision

### 1. Paddle Billing is the payment provider

Paddle is the merchant of record: it sells to our customer, collects and remits tax, issues
invoices and takes the card details. We do not handle card data.

Paddle's
[unsupported-seller list](https://www.paddle.com/help/start/intro-to-paddle/which-countries-are-supported-by-paddle)
did not include Egypt when checked on 2026-11-30. **Payouts to an Egyptian business are not
confirmed; confirm with Paddle before go-live.**

The billing module reaches Paddle through its own provider port, so domain code does not depend
on Paddle types.

### 2. Webhooks are the source of truth for paid subscriptions

1. The webhook endpoint verifies `Paddle-Signature` (HMAC-SHA256 of `ts:raw_body`), accepts any
   one of several `h1` values, rejects timestamps outside a configurable tolerance (default
   300 s), stores the event under its unique `event_id`, and answers. A worker applies it later.
2. Only the fields processing needs are stored. Raw payloads, names, emails and addresses are not.
3. An event changes a row only if its `occurred_at` is newer than the last one applied to it.
4. The tenant comes only from a mapping the server created: the Paddle transaction it opened for a
   checkout. `custom_data` is never used, because a browser can set it.
5. A subscription's plan follows the Paddle price it pays for, not what a browser asked for,
   except while a pending downgrade to that price is in effect (section 5 and spec 036, FR-028).
6. A subscription managed by Paddle cannot be changed by hand until Paddle reports it canceled. A
   paused subscription counts as not canceled.

### 3. Checkout runs on its own origin

Paddle's checkout needs Paddle.js on a page of an approved domain. That page is a small static
page on a **separate hostname** with its own Content Security Policy. It holds no session, calls no
API of ours, and its origin is not in the API's CORS allowlist. The dashboard's policy does not
change, and no third-party script runs on the dashboard's origin.

### 4. No Paddle customer portal

Paddle keeps one customer per email address and reuses it at checkout, and a portal session is
created per customer. Anyone who types another buyer's email at checkout would share their
customer record, so a portal link could show one tenant's transaction history to another. We list
invoices from our own tenant-scoped records and ask Paddle for one transaction's invoice link
after checking that the tenant owns it. Payment methods are updated through the transaction Paddle
returns for that tenant's own subscription.

### 5. Business rules

| Rule | Decision |
| --- | --- |
| Pricing | Flat monthly plans in USD, plus optional AI overage |
| Grace | `past_due` keeps AI replying for 7 days, then pauses; `canceled` pauses at once. This replaces the spec 031 rule |
| Retries | Paddle retries failed payments; we send reminder emails |
| Upgrade | Applied at once, prorated difference charged now |
| Downgrade | Sent to Paddle at once without charge or credit; the old plan's allowances stay until the next billing date |
| Overage | Off until the Owner enables it with a monthly limit |
| Overage price | Recorded provider cost plus a platform-wide markup |
| Crossing call | The call that crosses the allowance is free |
| Period | Allowances and overage use the UTC calendar month; a month's overage goes on the first Paddle invoice issued after it is charged |

### 6. Money movements are recorded before they are requested

We found no idempotency key in the Paddle documentation pages we read (see the research
notes). Every overage charge is written as an intent before the call. A call with an unknown
result is checked against Paddle; if it cannot be confirmed, a person reviews it. It is never
sent again automatically.

## Alternatives considered

| Option | Why not |
| --- | --- |
| Stripe | [Egypt is not in Stripe's supported countries](https://stripe.com/global) (checked 2026-12-01), and we would be the merchant of record |
| A local card gateway | We would be the merchant of record: tax registration, invoicing and dunning become our work |
| Manual invoicing | No self-serve purchase, which the issue requires |
| Paddle.js on the dashboard origin | A third-party script could call our API with the user's cookies, and the dashboard policy would have to be loosened |
| Paddle customer portal for invoices | Cross-tenant exposure through shared customer records (section 4) |
| Metering overage in Paddle | Cost lives in our records; Paddle receives one amount per charge |

## Consequences

**Positive**

- Tax, invoices, card handling and payment retries are Paddle's work.
- One pause rule serves both the AI gate and the billing page.
- The dashboard's security policy is unchanged.

**Negative / costs**

- Paddle's fees apply to every charge.
- A second public hostname must be set up, with its own certificate and Paddle approval.
- Without a sandbox, behaviour is built from Paddle's documentation and tested against a local
  stand-in. The [sandbox checklist](../../specs/036-paddle-billing/research.md#sandbox-checklist)
  must pass before self-serve purchase is considered done or enabled.
- An overage charge with an unknown result needs a person.

**Follow-ups**

- Confirm payouts to Egypt with Paddle, create a sandbox account and run the checklist.
- MOH-141 may later carry the billing reminder emails in its notification framework.
