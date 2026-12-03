# Feature Specification: Paddle Billing

**Feature Branch**: `mohamedahmedramadan154/moh-140-payment-processing-checkout`

**Created**: 2026-12-01

**Status**: Approved

**Input**: MOH-140, "Payment processing: checkout, invoices, and dunning", with the product owner's
decisions of 2026-11-30 and 2026-12-01. Provider decision:
[ADR-021](../../docs/adr/0021-paddle-billing.md). Provider facts:
[research.md](research.md).

## Scope & Non-Goals

**In scope**:

- Self-serve purchase, upgrade, downgrade and cancellation of monthly USD plans through Paddle.
- Subscription status driven by verified Paddle webhooks.
- A 7-day grace period, reminder emails, and enforcement through the existing billing gate.
- Invoices for tenant Owners.
- Optional AI overage with a monthly spending limit.
- Platform controls: link a plan to a Paddle price, set the overage markup, see billing problems.

**Non-goals**:

- Annual plans, trials, coupons, seats, pause, refunds and other currencies. Refunds are made in
  Paddle's dashboard.
- Conversation overage. Overage covers AI usage only.
- Paddle's customer portal and Paddle Retain.
- A scheduled comparison of all subscriptions with Paddle.
- Billing changes when a tenant is suspended.

## Users & Roles

| Actor | Permission(s) required | What they can do |
| --- | --- | --- |
| Tenant Owner | `billing.view`, `billing.manage` | Buy and change plans, cancel, update the payment method, download invoices, set overage |
| Tenant Admin | `billing.view` | See plan, status, usage, overage and the invoice list |
| Platform finance and admins | `platform.billing.view`, `platform.billing.manage` | Link prices, set markup, assign manual subscriptions, resolve billing problems |
| Paddle | Webhook signature | Report subscription and transaction changes |
| Billing worker | System | Apply events, switch pending plans, send reminders, charge overage |

## User Scenarios & Testing

### User Story 1 - Paid status follows Paddle (Priority: P1)

A subscription bought through Paddle changes in our system when Paddle says so, and the AI gate
follows it.

**Independent Test**: deliver signed webhook fixtures and read the overview and the AI gate.

**Acceptance Scenarios**:

1. **Given** a checkout the server opened, **When** a signed `subscription.created` or
   `transaction.completed` for it arrives, **Then** the tenant is bound to the subscription and
   gets the plan of the paid price.
2. **Given** a bad, missing or expired signature, **When** the webhook is called, **Then** nothing
   is stored and the response reveals nothing.
3. **Given** an event already stored, **When** it is delivered again, **Then** it is acknowledged
   and nothing changes.
4. **Given** a newer event was applied, **When** an older one arrives, **Then** it changes nothing.
5. **Given** an event that matches no server-created mapping, **When** it has waited 3 days,
   **Then** it is marked unmatched, counted and shown to platform staff.
6. **Given** a tenant with a live Paddle subscription, **When** staff try to assign one by hand,
   **Then** the request is refused with an explanation.

### User Story 2 - Failed payments: reminders, grace, pause (Priority: P1)

**Independent Test**: move a subscription to `past_due` with a controlled clock.

**Acceptance Scenarios**:

1. **Given** a subscription became `past_due` less than 7 days ago, **Then** AI replies continue
   within the plan's allowances, and the billing page shows the date they will pause.
2. **Given** 7 days have passed, **Then** AI replies pause and human agents keep working.
3. **Given** `past_due`, **Then** Owners receive one email at the start, on day 3, on day 6 and
   when replies pause, and never the same one twice.
4. **Given** payment recovers, **Then** the status is `active`, replies resume and no further
   reminder is sent.
5. **Given** the subscription is `canceled`, **Then** replies pause at once and Owners are emailed.

### User Story 3 - Buy and change a plan (Priority: P1)

**Independent Test**: against a local Paddle stand-in, start a checkout, deliver its webhooks,
then upgrade, downgrade, cancel and undo.

**Acceptance Scenarios**:

1. **Given** an Owner without a live Paddle subscription, **When** they choose a purchasable plan,
   **Then** they are sent to the checkout page, and the plan applies only after the webhook.
2. **Given** a live subscription, **When** the Owner chooses a plan with a higher or equal price,
   **Then** they see the amount due now, confirm, and the plan applies once Paddle confirms. A
   failed payment leaves the old plan.
3. **Given** they choose a cheaper plan, **Then** the current allowances stay until the next
   billing date, the page shows the pending change, and they can keep the current plan until then.
4. **Given** a pending downgrade, **Then** no other plan change is accepted until it is undone or
   applied.
5. **Given** they cancel, **Then** the subscription ends at the next billing date, the page says AI
   replies stop that day, and they can undo it before then.
6. **Given** `past_due`, or less than 30 minutes before renewal, **Then** plan changes are refused
   with a reason, and updating the payment method is offered.
7. **Given** an Admin, **Then** no purchase control is shown and the API refuses them.
8. **Given** Paddle is not configured, **Then** the page offers no purchase and the endpoints
   answer with a clear error.

### User Story 4 - Invoices (Priority: P2)

**Acceptance Scenarios**:

1. **Given** completed payments, **Then** the billing page lists them newest first with date,
   amount, tax and currency.
2. **Given** an Owner asks for an invoice, **Then** they get Paddle's short-lived link to the PDF,
   which serves as invoice and receipt.
3. **Given** another tenant's invoice identifier, **Then** the answer is "not found".
4. **Given** a zero-value payment, **Then** no download is offered.

### User Story 5 - AI overage (Priority: P3)

**Acceptance Scenarios**:

1. **Given** overage is off (the default), **Then** AI pauses at the token allowance, as today.
2. **Given** an active Paddle subscription in USD and a platform markup, **When** an Owner enables
   overage with a monthly limit, **Then** AI continues past the allowance.
3. **Given** the call that crosses the allowance, **Then** it is not charged; later platform-key
   calls are charged cost plus markup.
4. **Given** the limit is reached, **Then** AI pauses with the reason "overage limit", and the
   month's charge never exceeds what the limits in force allowed.
5. **Given** the tenant's reply would use its own provider key, **Then** overage does not extend
   the allowance.
6. **Given** a month ends with overage, **Then** it is charged once and appears on the first
   Paddle invoice issued after the charge.
7. **Given** the Owner cancels, **Then** overage turns off and the accrued amount is charged at
   once. While the subscription is `past_due` the charge waits for payment to recover; if the
   subscription ends first, it is recorded as uncollected. Cancellation is never blocked.
8. **Given** Paddle's answer to a charge is unknown, **Then** it is checked with Paddle, never
   resent automatically, and shown to staff if unconfirmed.

### Edge Cases

- Two checkouts for one tenant are both paid: the first binds; the second is flagged for staff,
  who refund it in Paddle. It never replaces the first.
- An `expired` checkout has timed out locally. A manual assignment after a Paddle subscription
  detaches every `open`, `completed`, and `expired` checkout for that tenant, whether bound or
  unbound; late events for them are ignored.
- A webhook arrives before the checkout's mapping is usable: it waits and retries; it does not
  block other events.
- A price the system does not know: the plan is left unchanged and the event is flagged.
- A tenant is deleted: billing cancels its Paddle subscription at once and stops accruing.
- Unbilled overage on a subscription Paddle already canceled is recorded as uncollected.
- A plan is retired: current subscribers keep it; nobody new can buy it.

## Requirements

### Functional Requirements

#### Provider and webhooks

- **FR-001**: The system MUST use Paddle through a provider port owned by the billing module, with
  explicit timeouts on every call.
- **FR-002**: A process MUST get all the Paddle settings that what it serves needs, or none; a
  partial configuration stops startup.
- **FR-003**: The webhook MUST verify the signature over the raw body, accept any of several
  signatures, enforce the timestamp tolerance, limit the body to 256 KB, store the event once by
  `event_id`, and answer before processing. A storage failure MUST answer with a server error.
- **FR-004**: Events MUST be applied by a worker with backoff. A waiting or failing event MUST NOT
  delay other events.
- **FR-005**: A tenant MUST be resolved only from a server-created checkout mapping or a binding
  derived from it.
- **FR-006**: Provider statuses map as: `active` and `trialing` to `active`; `past_due` to
  `past_due`; `paused` and `canceled` to `canceled`. The provider status is kept as well. A
  subscription is **live** until Paddle reports `canceled`: a paused one still blocks a new
  checkout and a manual assignment, resumes when Paddle reports it active again, and can only be
  canceled at once.
- **FR-007**: An event MUST apply only if newer than the last one applied to that record.
- **FR-008**: Every applied state change MUST write an audit record that names the event. Audit
  records for events are never suppressed as duplicates.
- **FR-009**: Applied events MUST be deleted after 90 days.

#### Enforcement and dunning

- **FR-010**: One function MUST decide whether AI replies are paused; the gate and the overview
  MUST both use it.
- **FR-011**: `past_due` MUST pause replies 7 days after the status first applied; `canceled` MUST
  pause at once. This applies to manual and Paddle subscriptions.
- **FR-012**: Reminder emails MUST go to members holding `billing.manage`, through an outbox with
  retries, once per kind per `past_due` period. They carry no card or invoice data.

#### Purchase and changes

- **FR-013**: A plan is purchasable when it is active and linked to a Paddle price. Linking MUST
  verify the price is monthly, in USD and equal to the plan's price, compared as whole cents. A
  link cannot be changed.
- **FR-014**: A checkout MUST be refused when the tenant has a live Paddle subscription. An open
  checkout for the same plan younger than 24 hours is returned again.
- **FR-015**: A checkout link MUST be accepted from Paddle only if its origin is the configured
  checkout origin.
- **FR-016**: Entitlements MUST follow applied webhooks; the one exception is a pending downgrade
  (FR-028). A browser redirect changes nothing.
- **FR-017**: The intent to change a plan MUST be stored before Paddle is called.
- **FR-028**: A downgrade MUST be sent to Paddle when requested, with `do_not_bill`, so the next
  renewal bills the lower price. The old plan's allowances stay until the next billing date
  recorded at the request. While Paddle reports the price of that pending downgrade, the plan does
  not change. It switches on that date only if Paddle confirmed the new price (response or
  webhook); otherwise the intent is dropped and the plan follows Paddle. Undo is a second
  `do_not_bill` change back to the old price. Any other reported price applies at once and drops
  the pending change.
- **FR-018**: Tenant billing actions that call Paddle MUST be rate limited per tenant.

#### Overage

- **FR-019**: Overage MUST be off by default and require `billing.manage`, a positive monthly
  limit in cents, an `active` Paddle subscription in USD and a configured markup.
- **FR-020**: Allowance counting is unchanged: all calls in the UTC month count.
- **FR-021**: A call is chargeable only if, when recorded: overage is on, the subscription is
  `active`, earlier calls in the month already reached the token allowance, the call used a
  platform key, and it has a cost. Its amount is cost × (1 + markup), rounded down, cut to what is
  left of the limit.
- **FR-022**: Unpriced platform calls past the allowance MUST be recorded and not charged. After
  20 of them in 24 hours, overage pauses until the count falls.
- **FR-023**: Each chargeable usage record MUST be accrued at most once and charged at most once.
- **FR-024**: A closed month's accrual MUST be charged from 01:00 UTC on the 1st, in whole cents
  rounded down; less than one cent is not charged. It goes on the first invoice issued after the
  charge, so a subscription that renews before that time pays it at the following renewal. With a
  cancellation scheduled, accrual is charged at once. A charge Paddle refuses because the
  subscription is `past_due` MUST wait for recovery, and becomes uncollected if the subscription
  is canceled first.
- **FR-025**: A charge intent MUST be stored before the call. Unknown results are reconciled after
  15 minutes and, if unconfirmed, wait for a person.

#### Visibility

- **FR-026**: Tenants MUST see the amount they will be charged and their limit, and MUST NOT see
  provider cost, price lists or the markup.
- **FR-027**: Platform staff MUST be able to list failed, unmatched and conflicting events and
  charges needing review, retry an event, and record the outcome of a reviewed charge.

### Key Entities

- **Plan**: gains its Paddle price.
- **Subscription**: gains its source (manual or Paddle), Paddle identifiers, `past_due` start,
  next billing date, scheduled cancellation and pending plan.
- **Checkout**: the server-created mapping from a Paddle transaction to a tenant and plan.
- **Provider event**: a stored, normalised webhook with its processing state.
- **Transaction**: a tenant's completed payment, used for the invoice list.
- **Overage setting**: append-only history of on/off and limit.
- **Overage rate**: append-only platform markup.
- **Overage entry**: one usage record's chargeable or unpriced amount.
- **Overage charge**: one request to Paddle and its outcome.
- **Billing email**: a queued reminder.

## Security & Tenancy Impact

- **Tenant-owned data touched**: checkouts, transactions, overage settings, entries, charges and
  emails carry `tenant_id`, with forced Row-Level Security and the isolation harness.
- **Cross-tenant risks**: provider events arrive without a tenant. Resolution goes through audited
  security-definer functions. Shared Paddle customers are handled by not using the portal.
  Invoice identifiers are looked up inside the tenant only. Metric labels carry no tenant data.
- **Untrusted input boundaries**: webhook bodies, Paddle API responses and request bodies.
- **Secrets**: the Paddle API key and webhook secret come from the environment and are never
  logged. The client-side token is public by design.
- **Audit events**: checkout opened; plan change, undo and cancel requested; payment-method and
  invoice links issued; overage changed; markup changed; price linked; every applied event; every
  charge outcome and manual resolution.
- **AI/tool impact**: the AI gate's pause rule changes; no tool or prompt change.

## Data Changes

Additive migrations from `0107`: new columns on `billing_plans` and `tenant_subscriptions`
(existing rows become `manual`), new billing tables, and a replaced subscription-assignment
function. Existing `past_due` rows get a grace start of `updated_at` or seven days before the
migration, whichever is earlier, so a tenant paused today stays paused. Constraints on populated tables
are added `NOT VALID` and validated in a later migration. New identifiers default to `uuidv7()`.
No names, emails or card data are stored; Paddle identifiers are added to the personal-data
inventory.

## API Contracts

All under `/api/v1`, with RFC 9457 errors; lists use keyset pagination.

| Method and path | Permission |
| --- | --- |
| `GET /tenant/billing/overview` (extended) | `billing.view` |
| `GET /tenant/billing/plans` | `billing.view` |
| `GET /tenant/billing/invoices` | `billing.view` |
| `POST /tenant/billing/invoices/{id}/download` | `billing.manage` |
| `POST /tenant/billing/checkout` | `billing.manage` |
| `POST /tenant/billing/subscription/change/preview` | `billing.manage` |
| `POST /tenant/billing/subscription/change` | `billing.manage` |
| `DELETE /tenant/billing/subscription/pending-change` | `billing.manage` |
| `POST /tenant/billing/subscription/cancel` | `billing.manage` |
| `DELETE /tenant/billing/subscription/cancel` | `billing.manage` |
| `POST /tenant/billing/subscription/payment-method` | `billing.manage` |
| `PUT /tenant/billing/overage` | `billing.manage` |
| `PUT /platform/billing/plans/{plan_id}/provider-price` | `platform.billing.manage` |
| `GET /platform/billing/overage-rate` | `platform.billing.view` |
| `POST /platform/billing/overage-rate` | `platform.billing.manage` |
| `GET /platform/billing/issues` | `platform.billing.view` |
| `POST /platform/billing/events/{id}/retry` | `platform.billing.manage` |
| `POST /platform/billing/overage-charges/{id}/resolve` | `platform.billing.manage` |
| `POST /hooks/billing/paddle` (gateway) | Paddle signature |

## UX States

- **Loading**: skeletons; after returning from checkout, "waiting for payment confirmation" until
  the webhook applies, then a way to refresh if it takes long.
- **Empty**: no invoices yet; no purchasable plans.
- **Error**: provider unavailable keeps the page readable and offers retry.
- **Permission denied**: Admins see read-only billing; other roles see none.
- **Accessibility / theming**: Helix components, WCAG 2.2 AA, keyboard, light/dark, RTL, and
  externalised English text, ready for translation, with RTL layout. Confirm dialogs state amounts and dates.

## Test Strategy

- **Unit**: signature check, status mapping, pause rule, proration choice, overage arithmetic.
- **Integration** (real PostgreSQL and Redis): webhook intake and worker, ordering, mapping,
  grace, reminders, charge states, migrations, Row-Level Security.
- **Contract**: Paddle requests and responses against a local stand-in used only by tests; OpenAPI
  snapshot.
- **Component / E2E**: billing page states, purchase and change flows with a mocked API, checkout
  page with Paddle.js intercepted, Content Security Policy.
- **Negative / security**: wrong tenant, Admin on manage endpoints, forged and replayed webhooks,
  `custom_data` naming another tenant, unknown price, foreign checkout origin.
- **AI evaluation**: N/A.

## Success Criteria / Acceptance Criteria

- **SC-001**: A paid checkout's plan is visible within a minute of its webhook.
- **SC-002**: The webhook answers within 1 second at the 95th percentile.
- **SC-003**: Replaying or reordering any set of events yields the same subscription state.
- **SC-004**: No test sequence of retries, crashes or timeouts produces two charges for one usage
  record.
- **SC-005**: No endpoint accepts or stores card data.
- **SC-006**: Self-serve purchase is accepted only after the
  [sandbox checklist](research.md#sandbox-checklist) passes.

## Assumptions

- Paddle retries failed payments and cancels after its recovery window (account setting).
- Plan prices are created in Paddle's dashboard and linked here.
- The checkout hostname is approved in Paddle and set as the default payment link.
- Existing manual subscriptions continue to work without Paddle.
