# API Contract: Notification Email

All paths are under `/api/v1`. The OpenAPI document generated from code is the full contract; this file
fixes the shape and the rules. Errors are RFC 9457 Problem Details with no internals.

`kind` is one of `escalation.new`, `conversation.assigned`, `ai.response_failed`, `tool.approval_required`.
`mode` is `immediate` or `digest`.

## Member preferences

Permission: an active membership in the tenant of the request. The member is always the caller; there is
no membership identifier in the path or body, so another member's data cannot be named.

### GET /notification-preferences

Returns, for every kind, the effective choice and where it comes from.

```json
{
  "data": {
    "preferences": [
      { "kind": "escalation.new", "enabled": true, "mode": "immediate", "source": "default" }
    ],
    "emailStatus": { "suppressed": false }
  }
}
```

`source` is `member`, `tenant` or `platform`. `emailStatus.suppressed` is true while the caller's current
address is suppressed.

### PUT /notification-preferences

Body: `{ "preferences": [ { "kind", "enabled", "mode" } ] }`. Replaces the listed kinds only; unlisted
kinds are unchanged. Unknown kinds or modes: `422`. Returns the same body as `GET`.

### POST /notification-preferences/email/reenable

No body. Lifts the caller's own open suppression and records who lifted it. `204` whether or not one was
open. Audited.

## Tenant defaults

### GET /tenant/notification-defaults

Permission: an active membership. Returns `{ "data": { "defaults": [ { "kind", "enabled", "mode",
"source": "tenant" | "platform" } ] } }`.

### PUT /tenant/notification-defaults

Permission: `settings.manage`. Body: `{ "defaults": [ { "kind", "enabled", "mode" } ] }`. Replaces the
listed kinds only. Never writes member rows. Audited (`notification_defaults.updated`). Without the
permission: `403`.

## Unsubscribe (public)

### POST /notification-emails/unsubscribe

No session. Authenticated only by the token. Rate limited per source address. Accepts either
`?token=...` (the one-click header) or a JSON body `{ "token": "..." }` (the dashboard page).

- Valid token: sets `enabled = false` for that member and kind and returns `204`. Repeating is `204`.
  Audited (`notification_email.unsubscribed`).
- Any other case (malformed, wrong signature, expired, unknown member, member of another tenant, removed
  member): the same `204` with no change, so the response never says whether a person exists.
- Rate limit exceeded: `429`.

No `GET` on this path changes anything.

## Email headers

Every notification email carries `List-Unsubscribe: <https://{dashboard}/api/v1/notification-emails/unsubscribe?token=...>`
and `List-Unsubscribe-Post: List-Unsubscribe=One-Click`. The visible link in the body opens the dashboard
page `/unsubscribe?token=...`, which asks for a confirmation click before posting the token.

## Permissions summary

| Endpoint | Permission |
| --- | --- |
| `GET`, `PUT /notification-preferences`, `POST .../email/reenable` | Active membership (own data only) |
| `GET /tenant/notification-defaults` | Active membership |
| `PUT /tenant/notification-defaults` | `settings.manage` |
| `POST /notification-emails/unsubscribe` | None (signed token, public route, rate limited) |
