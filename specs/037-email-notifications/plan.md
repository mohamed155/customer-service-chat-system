# Implementation Plan: Email Notifications and Preferences

**Branch**: `mohamedahmedramadan154/moh-141-email-notifications-and` | **Date**: 2026-12-05 |
**Spec**: [spec.md](spec.md) | **ADR**: [ADR-024](../../docs/adr/0024-notification-email-channel.md) |
**Research**: [research.md](research.md) | **Data model**: [data-model.md](data-model.md) |
**Contracts**: [contracts/api.md](contracts/api.md) | **Quickstart**: [quickstart.md](quickstart.md)

## Summary

Add email as a second channel for the four existing notification kinds. The notification insert already
runs in one tenant transaction; that transaction also writes one email intent per recipient. A new email
worker claims intents, resolves the person's preferences, the hourly cap and suppression, and either
sends now, folds the item into a daily digest, or skips with a recorded reason. Unsubscribe uses a
stateless signed token and a POST-only public endpoint. A preferences page is added to the dashboard.
No new infrastructure: PostgreSQL, the existing outbox pattern and the existing `email` port.

## Technical Context

**Language/Version**: Rust (pinned in `rust-toolchain.toml`) for the backend; Angular 22 with strict
TypeScript for the dashboard.

**Primary Dependencies**: existing `email` crate (lettre, SMTP), `sqlx`, `axum`, `utoipa`, `hmac`/`sha2`
(already in the workspace), `audit-log`, `observability`, `shared/db` tenant Unit of Work.

**Storage**: PostgreSQL only. Five new tenant-scoped tables (see the data model). No Redis use: the hourly
cap is counted from delivery records so it stays exact and tenant-scoped.

**Testing**: `cargo nextest` with `REQUIRE_DB_TESTS=1` against real PostgreSQL; the tenant-isolation
harness; Angular unit specs; one Playwright journey.

**Target Platform**: the existing API and worker processes (`APP_ROLE` api, worker, all).

**Project Type**: web service plus single-page dashboard (existing).

**Performance Goals**: email within one minute of the notification (SC-001); notification list under one
second with 1,000 rows (SC-007).

**Constraints**: the in-app path gains one statement in its existing transaction and nothing else (SC-008);
no secret, address or body in logs; the SMTP call has a timeout and runs only in the worker.

**Scale/Scope**: a notification fans out to the members who can manage conversations, so tens of
recipients per event; the worker handles a batch per tick.

**Performance Budget** (Constitution XI): preference and defaults endpoints p95 < 300 ms; unsubscribe
endpoint p95 < 300 ms; the worker needs no request budget but exposes queue depth and age.

## Design

```text
notification.requested / ai.* events
  --> notifications worker --> fan_out (one tenant tx): INSERT notifications
                                                       + INSERT notification_email_deliveries (pending)
email worker --> claim due rows (xtenant function, SKIP LOCKED, lease)
             --> per row, in the tenant Unit of Work, under a per-member advisory lock:
                 member active? address valid? suppressed? effective preference? hourly cap?
                 --> skipped(reason) | digest_pending | sending
             --> send through the EmailSender --> sent | retry (backoff) | failed
                                              --> permanent rejection: suppress the address
digest tick (same worker) --> per member with digest_pending items and no digest today:
                 build one digest of the unresolved items --> send --> mark items sent
browser --> /unsubscribe page --> confirmation click
  --> POST /api/v1/notification-emails/unsubscribe (public, token)
browser --> preferences page --> /api/v1/notification-preferences and tenant defaults
```

- **Layers** (ADR-017): the new code is a layered sub-tree of the `notifications` crate:
  `email_channel/domain` (preference resolution, the send/digest/skip decision, cap arithmetic, token
  claims; no SQLx or HTTP), `application` (use cases, ports), `infrastructure` (SQL, templates, the
  unsubscribe token signer, the worker), `api` (routes, DTOs). The existing flat notifications files are
  untouched except `queries::fan_out`.
- **Hook point**: `queries::fan_out` already inserts notifications in one tenant transaction and returns
  the new `(notification_id, membership_id)` pairs. The intent insert joins that statement's result, so a
  redelivered event (empty `RETURNING`) creates no second intent, and a crash cannot leave a notification
  without its intent or an intent without its notification.
- **Idempotency**: `notification_email_deliveries` has a unique key on `notification_id`; a digest has a
  unique key on `(membership_id, digest_day)`. A stale `sending` lease is retried at most twice, so after a
  crash between SMTP acceptance and the status write a person can receive at most one repeat.
- **Cap and concurrency**: the decision runs under `pg_advisory_xact_lock` on the membership, so two
  workers cannot both pass the cap check. Over-cap items become `digest_pending`.
- **Preference resolution**: member row, else tenant default row, else the platform default constants in
  the domain layer (ADR-024). Changing a tenant default never writes member rows.
- **Suppression**: keyed by membership and address, so a changed address or another tenant is unaffected.
  One function, `suppress_address`, writes it; a later bounce intake can call it. A permanent failure is
  an SMTP 5xx the transport reports synchronously (research R6).
- **Unsubscribe token**: HMAC-SHA256 over `{tenant, membership, kind, expiry}` with a keyed id, nothing
  stored. Keys come from `APP_EMAIL_UNSUBSCRIBE_KEYS` (`kid:secret`, first signs, all verify) so rotation
  has an overlap. Any failure returns the same response.
- **Email port changes** (`email` crate): `EmailMessage` gains extra headers; the SMTP sender sends a
  multipart text and HTML message instead of HTML only; a permanent SMTP failure becomes distinguishable
  (`EmailDeliveryStatus::Rejected`). Existing callers keep working: they only compare with `Sent` and
  treat the rest as failed.
- **Templates**: Rust string templates in a per-language catalog (English now) with HTML escaping done by
  one function; links use `PUBLIC_DASHBOARD_URL` only, never request headers.
- **Audit**: tenant defaults changed, address suppressed, address re-enabled, unsubscribe through a link.

## Configuration

| Variable | Meaning |
| --- | --- |
| `APP_EMAIL_UNSUBSCRIBE_KEYS` | `kid:secret` pairs, first signs, all verify (secret). Required when `SMTP_URL` is set. Without SMTP a random per-process key is used and a warning is logged |
| `APP_EMAIL_HOURLY_CAP` | Immediate emails per person per hour, default 20 |
| `APP_EMAIL_DIGEST_HOUR_UTC` | Hour (0 to 23) the daily digest is sent, default 8 |
| `APP_EMAIL_DELIVERY_RETENTION_DAYS` | Delivery record retention, default 90 |
| `APP_EMAIL_UNSUBSCRIBE_TTL_DAYS` | Link lifetime, default 180 |

Existing: `SMTP_URL`, `SMTP_FROM`, `PUBLIC_DASHBOARD_URL` (already used by other delivery workers).

## Delivery

One pull request each, in order. Each leaves `master` working with email unconfigured.

1. Spec, plan, tasks and ADR-024 (docs only).
2. Email port changes, the migration, the preference and tenant-default API with audit, platform
   defaults, and the OpenAPI and generated client.
3. Delivery path: intent insert, worker, templates, hourly cap, digest, suppression and re-enable,
   unsubscribe token and endpoint, metrics, retention sweep, T054 un-ignored, module README, runbook.
4. Dashboard: preferences page, tenant-defaults section, public unsubscribe page, i18n, specs and one
   end-to-end journey.

## Constitution Check

- ✅ **I. Tenant isolation**: five tables with `tenant_id`, composite foreign keys, RLS and harness
  entries; cap, suppression and digest keys include the tenant; the unsubscribe token carries and checks
  the tenant; the email worker claims through an audited `xtenant` function and then works in the tenant
  Unit of Work.
- ✅ **II. Secure by default**: every endpoint declares its permission (members act on themselves through
  their own membership only; defaults need `settings.manage`); the public endpoint is token-only, rate
  limited and uniform in its answers; signing keys are server-side secrets; notification text is escaped
  and treated as untrusted; audit records for the four sensitive actions.
- ✅ **III. AI constrained**: no model or tool touches email content or the new tables. N/A otherwise.
- ✅ **IV. Module boundaries**: new edge `notifications → email` (the port) and `notifications → identity`
  (a new `directory::contact_addresses`, owner-provided). Notifications keeps its tables and owns the new
  ones. The edges are added to `backend/tools/module-boundaries.json` with reasons in PR 2 and 3.
- ✅ **V. Spec-driven**: this folder; no placeholder provider in production code.
- ✅ **VI. Tests**: see the spec's test strategy; negative and isolation tests per table.
- ✅ **VII. Observability**: counters for sent, skipped by reason, failed, suppressed, capped and
  digests; gauges for queue depth and oldest age; no address, body or token in any field.
- ✅ **VIII. Contracts & types**: `/api/v1`, OpenAPI from code, generated client, RFC 9457 errors, typed
  errors, ID newtypes where the module already uses them.
- ✅ **IX. Simplicity**: no new infrastructure; ADR-024 records the decisions.
- ✅ **X. Data integrity**: one additive migration; idempotency keys; the intent is written in the
  notification transaction; the cap is exact under an advisory lock.
- ✅ **XI. Resilience & scale**: SMTP timeout, bounded retries with backoff and jitter, work only in the
  worker, per-person cap, keyset lists where lists exist.
- ✅ **XII. UX**: states, i18n, RTL and accessibility in the spec; the page is a lazy chunk.

## Risks

- A permanent-failure signal from plain SMTP is only as good as the relay's replies. Some relays accept
  everything and bounce later; those bounces are invisible until a provider intake exists (non-goal).
- The digest hour is global UTC; people far from UTC get it at an odd hour. Per-person time zones are a
  non-goal.
- Sending a repeat after a crash is possible but bounded to one (see Design).
- A tight dashboard bundle budget: the preferences page and the unsubscribe page load in lazy chunks.
- `users.email` has no verified flag: an address typo at invitation time bounces and is then suppressed.
