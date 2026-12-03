# Tasks: Paddle Billing

Each phase is one pull request. Tests come with the behaviour they cover. Check a box only when
the work is merged.

## Phase 1: Spec

- [x] T001 Spec, plan, tasks, research notes and ADR-021

## Phase 2: Provider, webhooks and grace (US1, US2)

- [x] T010 Configuration with all-or-nothing validation, `.env.example` and configuration docs
- [x] T011 Migrations: plan price link, subscription columns, checkouts, provider events,
  transactions, billing emails, manual-change rule; schema, RLS harness and privacy inventory
- [x] T012 Domain: status mapping, event ordering, one pause rule used by gate and overview
- [x] T013 Provider port and Paddle adapter (price and subscription reads) with stand-in tests
- [x] T014 Webhook endpoint: signature, tolerance, body limit, idempotent storage; negative tests
- [x] T015 Event worker: mapping, binding, conflicts, backoff, retention, audit
- [x] T016 Reminder emails and their outbox
- [x] T017 Deleted tenants: cancel the Paddle subscription
- [x] T018 Platform price link, issues list and event retry, with their dashboard UI
- [x] T019 Tenant overview: grace date and source; externalised English text ready for translation, with RTL layout
- [x] T020 Metrics, alerts, runbook, module README, OpenAPI inventory

## Phase 3: Purchase, changes and invoices (US3, US4)

- [x] T030 Checkout and open-checkout reuse, with origin check and rate limits
- [x] T031 Upgrade preview and change, pending downgrade and undo, pending-plan switch
- [x] T032 Cancel, undo and payment-method link

### MOH-140 PR #166 review follow-ups

- [x] F1 Keep pending downgrade intent separate from the undo reservation and clear both on
      confirmed undo. G2 defines how to resolve ambiguous provider outcomes.
- [x] F2 Recheck live Paddle subscription state under the tenant advisory lock before replacing a
      canceled or missing checkout.
- [x] F3 Lock and revalidate the subscription renewal date when reserving a plan change.
- [x] F5 Synchronize provider race tests with received-request signals and database lock barriers.
- [x] F6 Document paid/completed checkout conflicts and immediate duplicate-subscription cancellation.
- [x] F7 Hide overdue unconfirmed intents from overview and plans while retaining confirmed intents.
- [x] F8 Keep billing README, runbook and spec tasks aligned with lifecycle behavior.
- [x] G1 Exclude reserved undos from the sweep and check ownership when undo completes.
- [x] G2 Keep ambiguous undos reserved and resolve them by retry, webhook, or a worker price read.
- [x] G3 Fence older price snapshots after a completed undo.
- [x] G4 Enforce the renewal window under the subscription lock before undoing a downgrade.
- [x] G5 Keep confirmed due downgrades reserved until applied.
- [x] G6 Document visibility, replacement eligibility, and the separate sweep deadline.
- [x] G7 Arm the renewal boundary only after the Paddle preview request is held.
- [x] G8 Verify the definitive HTTP rejection and test that old cleanup cannot clear a newer intent.
- [x] T033 Invoice list and download link
- [ ] T034 Tenant billing UI with every state, permission handling and mock API
- [ ] T035 Checkout origin: page, proxy block, policy, deployment docs and tests
- [ ] T036 End-to-end tests

## Phase 4: AI overage (US5)

- [ ] T040 Migrations: rate, settings, entries, charges
- [ ] T041 Accrual in the usage transaction and the gate's overage rules
- [ ] T042 Month-close and cancellation charges, reconciliation and review
- [ ] T043 Tenant and platform overage UI
- [ ] T044 Concurrency, crash and duplicate-delivery tests; metrics and runbook

## Before go-live (needs a Paddle account)

- [ ] T050 Confirm payouts to an Egyptian business with Paddle
- [ ] T051 Run the [sandbox checklist](research.md#sandbox-checklist) and fix any difference
