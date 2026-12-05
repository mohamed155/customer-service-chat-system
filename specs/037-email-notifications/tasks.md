# Tasks: Email Notifications and Preferences

Format: `- [ ] T### [P] [US#] Description with file path`. `[P]` means the task touches different files
from the other open tasks in its phase and can run in parallel. Tests come with the behaviour they
cover, in the same task. Check a box only when the work is merged.

Delivery (see [plan.md](plan.md)): PR 1 is Phase 1; PR 2 is Phases 2 and 3; PR 3 is Phases 4 to 7;
PR 4 is Phase 8. Phase 9 closes out in the last PR it applies to.

Paths: backend code is under `backend/crates/modules/notifications/src/email_channel/` (`domain/`,
`application/`, `infrastructure/`, `api/`, written `ec/` below); tests under `backend/crates/server/tests/`.

## Phase 1: Spec (PR 1)

- [x] T001 Spec, plan, research, data model, contracts, quickstart, tasks and ADR-024 in
  `specs/037-email-notifications/` and `docs/adr/0024-notification-email-channel.md`

## Phase 2: Foundational (PR 2, blocks every story)

- [x] T010 Email port: add extra headers to `EmailMessage`, send multipart text and HTML in
  `backend/crates/modules/email/src/smtp.rs`, and add `EmailDeliveryStatus::Rejected` for a permanent
  SMTP reply (`lettre` `is_permanent`); keep `Sent`/`Failed` callers working; unit tests in
  `backend/crates/modules/email/src/`
- [x] T011 [P] `identity::directory::contact_addresses(conn, user_ids)` returning the address of each live
  account, with a test, in `backend/crates/modules/identity/src/directory.rs`
- [x] T012 [P] Configuration with validation, `.env.example` and docs: `APP_EMAIL_UNSUBSCRIBE_KEYS`,
  `APP_EMAIL_HOURLY_CAP`, `APP_EMAIL_DIGEST_HOUR_UTC`, `APP_EMAIL_DELIVERY_RETENTION_DAYS`,
  `APP_EMAIL_UNSUBSCRIBE_TTL_DAYS`, in `backend/crates/shared/config/src/lib.rs` and
  `docs/configuration.md`
- [x] T013 Migration `backend/migrations/0116_notification_email.sql`: the five tables in
  [data-model.md](data-model.md) with composite FKs, RLS, indexes, the `xtenant` claim function and the
  `xtenant` retention function; add them to the tenant-isolation harness
  (`backend/crates/shared/db/tests/tenant_isolation.rs`) and the schema checks
- [x] T014 Domain in `ec/domain/`: kinds and modes, the platform defaults, preference resolution
  (member, tenant, platform), the send/digest/skip decision with the cap, digest-day arithmetic and the
  unsubscribe claims; unit and property tests (cap never exceeded, resolution order, expiry)
- [x] T015 [P] Module boundary edges `notifications → email` and `notifications → identity` with reasons
  in `backend/tools/module-boundaries.json`; refresh `docs/architecture/module-dependencies.md`

## Phase 3: US2 Choose what reaches my inbox (PR 2)

**Goal**: members and administrators can read and change preferences and defaults.
**Independent test**: change preferences and defaults through the API; stored choices resolve in the
documented order; another member or tenant cannot be read or written.

- [x] T020 [US2] Repositories in `ec/infrastructure/preferences.rs` through the tenant Unit of Work:
  read effective preferences, upsert member rows, read and upsert tenant defaults
- [x] T021 [US2] Routes in `ec/api/preferences.rs`: `GET`/`PUT /notification-preferences`,
  `GET`/`PUT /tenant/notification-defaults` with permissions per
  [contracts/api.md](contracts/api.md), audit `notification_defaults.updated`, utoipa schemas;
  integration tests in `backend/crates/server/tests/notification_email_preferences.rs` (resolution order,
  default change leaves member rows, `settings.manage` refusal, other member and wrong tenant, malformed
  kind or mode)
- [x] T022 [US2] OpenAPI snapshot and generated TypeScript client regenerated

## Phase 4: US1 Get an email when something needs me (PR 3)

**Goal**: a notification produces one correct email.
**Independent test**: create a notification for a member whose preferences allow email; exactly one
email reaches the capturing sender and the in-app notification still exists.

- [x] T030 [US1] Write the delivery intent inside `queries::fan_out`'s transaction, joined to its
  `RETURNING` rows, in `backend/crates/modules/notifications/src/queries.rs`; tests that a redelivered
  event creates no second intent and that the in-app insert is unchanged
- [x] T031 [P] [US1] Templates in `ec/infrastructure/templates.rs`: one per kind, text and HTML, English
  catalog with fallback, one escaping function, links from `PUBLIC_DASHBOARD_URL` only; tests for markup,
  header injection, long text, right-to-left text and another tenant's text never appearing
- [x] T032 [US1] Delivery worker in `ec/infrastructure/worker.rs`: claim through the `xtenant` function
  with a lease, per-row tenant Unit of Work, member active and address checks, preference decision,
  send, record `sent`/`retry`/`failed` with backoff and jitter and a bounded attempt count; started from
  `spawn_workers` in `backend/crates/server/src/main.rs`
- [x] T033 [US1] Integration tests in `backend/crates/server/tests/notification_email.rs`: one email per
  notification, retry safety (at most one repeat after a crash), removed member, no valid address, log
  sender, in-app path unchanged
- [x] T034 [US1] Metrics (sent, skipped by reason, failed, queue depth, oldest age) in
  `ec/infrastructure/metrics.rs`, with no address, body or token in any field

## Phase 5: US4 Protect the inbox and sender reputation (PR 3)

**Goal**: floods are capped into a digest and bad addresses stop receiving mail.
**Independent test**: a burst over the cap sends the cap now and the rest in one digest; a permanent
rejection suppresses the address.

- [x] T040 [US4] Hourly cap under a per-member advisory lock in the worker's decision; over-cap items
  become `digest_pending`; tests with concurrent workers never exceed the cap
- [x] T041 [US4] Daily digest in `ec/infrastructure/digest.rs`: once per member and UTC day, unresolved
  items only, grouped by kind, nothing sent when empty, unique per `(membership, day)`; tests including
  an item resolved before the digest
- [x] T042 [US4] Suppression: `suppress_address` on a permanent rejection, skip while suppressed, a
  temporary failure never suppresses; `POST /notification-preferences/email/reenable` with audit
  `notification_email.suppressed` and `.reenabled`; tests including another tenant unaffected
- [x] T043 [US4] Retention sweep in the worker using the `xtenant` retention function; test that old rows
  go and preferences and open suppressions stay

## Phase 6: US3 Stop the emails without logging in (PR 3)

**Goal**: a signed link and the one-click header turn a kind off without a session.
**Independent test**: use the link from a sent email signed out; the kind is off; tampered, expired and
cross-tenant links change nothing. A repeated valid link is idempotent while off and turns the kind off
again if the member explicitly re-enables it first.

- [x] T050 [US3] Token signer and verifier in `ec/infrastructure/unsubscribe_token.rs` (HMAC-SHA256, key
  ids, rotation overlap, expiry) with unit tests including a rotated key and a changed byte
- [x] T051 [US3] `POST /notification-emails/unsubscribe` in `ec/api/unsubscribe.rs`: public route, rate
  limited, uniform `204`, audit `notification_email.unsubscribed`, no `GET` handler; integration tests in
  `backend/crates/server/tests/notification_email_unsubscribe.rs` (valid, reused, tampered, expired,
  wrong tenant, removed member, `GET` changes nothing, rate limit)
- [x] T052 [US3] Add `List-Unsubscribe` and `List-Unsubscribe-Post` headers and the visible link to every
  template; test that every kind carries them

## Phase 7: US5 Notification list stays fast (PR 3)

- [x] T060 [US5] Remove `#[ignore]` from `list_under_one_second_with_one_thousand_notifications` in
  `backend/crates/server/tests/notifications.rs`, make it stable under one second in CI, and update
  `specs/027-notifications/tasks.md` (T054) and its quickstart

## Phase 8: Dashboard (PR 4)

**Goal**: people can see and change their preferences, administrators the defaults, and an unsubscribed
recipient lands on a working page.

- [x] T070 [US2] Preferences store and page in
  `frontend/apps/dashboard/src/app/features/tenant/settings/notification-preferences/` with loading,
  empty (all email kinds disabled), error and permission-denied states, the suppression banner and
  re-enable, keyboard and right-to-left support; specs for each state
- [x] T071 [US2] Tenant-defaults section shown only with `settings.manage`, inheriting values displayed;
  specs including the hidden state
- [x] T072 [US3] Public unsubscribe page `/unsubscribe` in
  `frontend/apps/dashboard/src/app/features/auth/unsubscribe/`: asks for one click, then posts the
  token, shows the result, links to preferences; no referrer leak; specs
- [x] T073 [P] i18n catalog keys for all new text and `pnpm lint:i18n` clean; route and navigation entry in
  `frontend/apps/dashboard/src/app/core/router/app-paths.ts`
- [x] T074 End-to-end journey in `frontend/e2e/`: mocked captured email `List-Unsubscribe` link,
  unsubscribe confirmation and POST, then the changed preference read as off; the real-backend
  Mailpit walk is T082.

## Phase 9: Polish and cross-cutting

- [x] T080 [P] Module README for `notifications` (template: `docs/architecture/module-readme-template.md`)
  with endpoints, tables, events and permissions; ADR-024 status check
- [x] T081 [P] Runbook `docs/runbooks/notification-email.md`: configuration, key rotation, suppression
  support steps, queue depth alert
- [ ] T082 Full verification: `cargo fmt --check`, `clippy -D warnings`, `REQUIRE_DB_TESTS=1 cargo nextest
  run --workspace`, module boundaries, frontend lint, i18n, format, build, tests, markdownlint; walk
  [quickstart.md](quickstart.md)

## Dependencies

- Phase 2 blocks everything. T013 blocks T020 and every later data task; T014 blocks T020, T032, T040.
- US2 (Phase 3) and US1 (Phase 4) are independent after Phase 2; US1 needs T031 before T032.
- US4 needs the worker from T032. US3 needs T031 for the template links (T052).
- Phase 8 needs the generated client from T022 and the endpoints from T021, T042 and T051.

## MVP

Phases 1 to 4 deliver an email for each notification, controlled by preferences. Phases 5 and 6 are
required before real use (cap, suppression, unsubscribe). Do not enable email in production before
Phase 6 merges.
