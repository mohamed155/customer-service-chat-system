# Research: Email Notifications and Preferences

Each entry is Decision, Rationale and Alternatives considered. Facts about the current code were read on
2026-12-05 from `master` at `3af8ef6c`.

## R1. Where the email intent is written

- **Decision**: in `queries::fan_out`, in the same tenant transaction as the notification insert, joined to
  its `RETURNING` rows.
- **Rationale**: that insert already runs in one Unit of Work and is idempotent through
  `ON CONFLICT (recipient_membership_id, dedupe_key) DO NOTHING`. Joining to the returned rows means a
  redelivered event creates no second intent, and a crash cannot separate the notification from its
  intent. It costs one extra statement on the in-app path (SC-008).
- **Alternatives**: a second outbox event after the insert (a crash between the two loses emails; needs a
  second claim); deciding preferences in the fan-out (adds reads to the in-app path).

## R2. Where the send decision runs

- **Decision**: in a new email worker that claims intent rows, not in the fan-out.
- **Rationale**: sending is slow and fallible and must not delay the in-app notification (Constitution
  XI). Preferences are read at send time, so a change made a minute earlier applies.
- **Alternatives**: sending inline in the notification worker (couples in-app latency to SMTP).

## R3. Claiming across tenants

- **Decision**: an audited `xtenant` SECURITY DEFINER claim function, as the billing worker does, then the
  tenant Unit of Work per row.
- **Rationale**: the worker has no tenant until it claims a row; RLS forbids a plain cross-tenant scan.
- **Alternatives**: one worker per tenant (does not scale); disabling RLS for the worker role (rejected by
  the tenant Unit of Work rules).

## R4. The hourly cap

- **Decision**: count the member's `sent` immediate rows in the last hour from `notification_email_deliveries`
  under a per-member advisory transaction lock; an over-cap item becomes `digest_pending`.
- **Rationale**: exact, tenant-scoped, survives restarts and needs no Redis key design. The lock makes the
  check and the status write one critical section.
- **Alternatives**: a Redis counter (loses exactness on restart and needs tenant-namespaced keys); a token
  bucket in memory (not shared between workers).

## R5. Digest scheduling

- **Decision**: the same worker ticks, and once per UTC day after `APP_EMAIL_DIGEST_HOUR_UTC` sends one
  digest per member that has `digest_pending` items, guarded by a unique `(membership_id, digest_day)` row.
- **Rationale**: simple, idempotent across restarts and workers, no scheduler dependency.
- **Alternatives**: a cron container (new infrastructure); per-person time zones (no time zone data).

## R6. Telling permanent from temporary failures

- **Decision**: extend the email port so a permanent SMTP rejection (5xx reply) is distinct from other
  failures; only the permanent kind suppresses.
- **Rationale**: `lettre`'s SMTP error exposes whether the server's reply was permanent. Today
  `EmailDeliveryStatus::Failed(String)` hides it, and no other module needs it.
- **Alternatives**: parse the error message text (fragile); suppress on any failure (a relay outage would
  suppress everyone).

## R7. Unsubscribe token

- **Decision**: stateless HMAC-SHA256 token carrying tenant, membership, kind and expiry, signed with the
  first key of `APP_EMAIL_UNSUBSCRIBE_KEYS` and verified against all of them.
- **Rationale**: nothing to store or leak, idempotent by nature (turning a preference off twice is the
  same state), and rotation works by listing the old key second.
- **Alternatives**: random tokens stored hashed (needs a table, cleanup and a cross-tenant lookup);
  reusing the session signing key (mixes purposes).

## R8. POST-only unsubscribe

- **Decision**: only `POST` changes state. The email link opens a dashboard page that asks for a
  confirmation click before posting the token; the one-click header posts to the same endpoint.
- **Rationale**: mail scanners fetch links with GET; a GET that unsubscribed would unsubscribe people who
  never clicked. RFC 8058 one-click already uses POST.
- **Alternatives**: GET with a confirmation button (an extra step for every unsubscribe).

## R9. Language

- **Decision**: English templates in a per-language catalog with English fallback; no language setting.
- **Rationale**: the dashboard ships `en` only (`availableLangs: [DEFAULT_LOCALE]`), and neither members
  nor tenants have a stored language. Inventing one would be a separate feature.
- **Alternatives**: a member language column (no UI language to choose from yet).

## R10. Recipient address and status

- **Decision**: take the address from `users.email` through a new `identity::directory` function, and the
  active state from `tenant_memberships.status` and `deleted_at`.
- **Rationale**: `identity` owns `users`; `tenancy::directory::member_profiles` already shows the pattern
  for names. There is no verified flag, so none is checked.
- **Alternatives**: a direct read of `users` from notifications (breaks table ownership).

## R11. Member and tenant data removal

- **Decision**: no cascade. Memberships are soft-deleted; the worker skips non-active members and delivery
  records expire by retention.
- **Rationale**: the foreign keys to `tenant_memberships` and `users` are `ON DELETE RESTRICT`. The privacy
  module covers customers only. Adding cascades would change that contract.
- **Alternatives**: extending the privacy module to team members (a separate feature).

## R12. Public API origin for the one-click header

- **Decision**: build the header URL from `PUBLIC_DASHBOARD_URL` plus `/api/v1/...`, as the dashboard
  and API share one origin behind the proxy. The implementation task confirms this against the proxy
  configuration and adds an explicit `APP_PUBLIC_API_URL` only if they differ.
- **Rationale**: avoids a new setting unless needed.
- **Alternatives**: a separate setting now (unneeded configuration if the origin is shared).

## R13. T054

- **Decision**: remove `#[ignore]` from `list_under_one_second_with_one_thousand_notifications` and update
  spec 027's task note and quickstart. If it is not stable in CI at one second, fix the seeding or the
  query, not the threshold.
- **Rationale**: the issue requires the test to run in CI and pass under one second.
- **Alternatives**: keep it ignored with a documented command (what T054 did; the issue rejects it).
