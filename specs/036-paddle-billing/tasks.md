# Tasks: Paddle Billing

Each phase is one pull request. Tests come with the behaviour they cover. Check a box only when
the work is merged.

## Phase 1: Spec

- [x] T001 Spec, plan, tasks, research notes and ADR-021

## Phase 2: Provider, webhooks and grace (US1, US2)

- [ ] T010 Configuration with all-or-nothing validation, `.env.example` and configuration docs
- [ ] T011 Migrations: plan price link, subscription columns, checkouts, provider events,
  transactions, billing emails, manual-change rule; schema, RLS harness and privacy inventory
- [ ] T012 Domain: status mapping, event ordering, one pause rule used by gate and overview
- [ ] T013 Provider port and Paddle adapter (price and subscription reads) with stand-in tests
- [ ] T014 Webhook endpoint: signature, tolerance, body limit, idempotent storage; negative tests
- [ ] T015 Event worker: mapping, binding, conflicts, backoff, retention, audit
- [ ] T016 Reminder emails and their outbox
- [ ] T017 Deleted tenants: cancel the Paddle subscription
- [ ] T018 Platform price link, issues list and event retry, with their dashboard UI
- [ ] T019 Tenant overview: grace date and source; dashboard text in English and Arabic
- [ ] T020 Metrics, alerts, runbook, module README, OpenAPI inventory

## Phase 3: Purchase, changes and invoices (US3, US4)

- [ ] T030 Checkout and open-checkout reuse, with origin check and rate limits
- [ ] T031 Upgrade preview and change, pending downgrade and undo, pending-plan switch
- [ ] T032 Cancel, undo and payment-method link
- [ ] T033 Invoice list and download link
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
