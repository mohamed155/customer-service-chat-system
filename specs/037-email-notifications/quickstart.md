# Quickstart: Email Notifications and Preferences

Validation scenarios that prove the feature end to end. Commands run from the repository root unless
noted. Contracts: [contracts/api.md](contracts/api.md). Tables: [data-model.md](data-model.md).

## Prerequisites

```bash
just up                      # PostgreSQL, Redis, MinIO, Mailpit
cp .env.example .env         # once; SMTP_URL points at Mailpit in .env.example
```

Mailpit shows sent mail at `http://localhost:8025`. Set `APP_EMAIL_UNSUBSCRIBE_KEYS=dev1:<random>` in
`.env` for the unsubscribe checks (any random string; never commit it).

## 1. Immediate email (US1)

1. Run the API and worker: `cd backend && cargo run -p server` (role `all`).
2. In the dashboard, sign in as an agent and trigger an escalation (or use the test helper in
   `backend/crates/server/tests/notifications_email.rs`).
3. Mailpit shows one email within a minute: subject names the kind, the body links to the conversation,
   and the in-app notification is also there.
4. Re-run the same event: still one email.

## 2. Preferences and defaults (US2)

1. Open Settings, Notification emails. Turn off `conversation.assigned`, choose digest for
   `ai.response_failed`, save.
2. Assign a conversation: no email, in-app notification present. Fail an AI response: no email now.
3. As an administrator, change a tenant default; a member who never chose gets that default, a member who
   chose keeps their choice.
4. As a member without `settings.manage`, the defaults section is absent and a direct `PUT` returns `403`.

## 3. Unsubscribe (US3)

1. Open the link from an email and confirm the action: the kind is off in the preferences page.
2. Open the same link again: same result, no error.
3. Fetch the link with plain `GET /api/v1/notification-emails/unsubscribe?token=...`: nothing changes.
4. Edit one character of the token and post it: `204`, nothing changes.

## 4. Cap, digest and suppression (US4)

1. Set `APP_EMAIL_HOURLY_CAP=3`, raise 10 notifications for one member: three emails now.
2. Set `APP_EMAIL_DIGEST_HOUR_UTC` to the current hour, tick the worker: one digest lists the other seven.
3. Point `SMTP_FROM`'s relay at a stand-in that answers `550 mailbox unavailable` for one address: that
   member's address is suppressed, the preferences page shows the banner, and no further mail is tried.
   Use Re-enable after fixing the address.

## 5. Notification list performance (US5)

```bash
cd backend
REQUIRE_DB_TESTS=1 cargo nextest run -p server --test notifications list_under_one_second_with_one_thousand_notifications
```

The test is no longer ignored; it also runs in the normal CI backend job.

## Checks to run before a pull request

```bash
cd backend && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings
cd backend && REQUIRE_DB_TESTS=1 cargo nextest run --workspace
cd backend && node tools/check-module-boundaries.mjs
cd frontend && pnpm lint && pnpm lint:i18n && pnpm format:check && pnpm exec ng build dashboard \
  && pnpm exec ng test dashboard --watch=false
npx markdownlint-cli2@0.24.0
```
