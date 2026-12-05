# `notifications` module

The notifications module delivers tenant-scoped in-app alerts and optional email notifications to
the members who need to act on them.

## Responsibility

- Owns the notification inbox, member email preferences, tenant defaults, delivery and digest state,
  and email suppressions.
- Resolves notification recipients and lifecycle, preferences, email cap and digest decisions.
- Does not own identity, conversations, escalation, tool-request, or SMTP transport data; it uses
  those modules' public interfaces and the `email` port.

## Layers

The existing inbox code remains at the crate root. Email-channel code follows the ADR-017 layers in
`src/email_channel/`:

- `domain`: kinds, preference resolution, delivery decisions, digest timing, and unsubscribe claims.
- `application`: preference use cases and ports.
- `infrastructure`: PostgreSQL adapters, templates, token signing, queue worker, metrics, and
  retention.
- `api`: preference, tenant-default, re-enable, and public unsubscribe handlers.

## Public interface

### HTTP endpoints

Paths are relative to `/api/v1`.

| Method | Path | Permission | Purpose |
| -- | -- | -- | -- |
| `GET` | `/tenant/notifications` | Active membership | List the caller's tenant notifications. |
| `GET` | `/tenant/notifications/unread-count` | Active membership | Return the caller's unread count. |
| `POST` | `/tenant/notifications/{id}/read` | Active membership | Mark the caller's notification read. |
| `POST` | `/tenant/notifications/read-all` | Active membership | Mark the caller's notifications read. |
| `GET`, `PUT` | `/notification-preferences` | Active membership; own data only | Read or change the caller's email choices. |
| `POST` | `/notification-preferences/email/reenable` | Active membership; own data only | Lift the caller's email suppression. |
| `GET` | `/tenant/notification-defaults` | Active membership | Read effective tenant defaults. |
| `PUT` | `/tenant/notification-defaults` | `settings.manage` | Change tenant defaults. |
| `POST` | `/notification-emails/unsubscribe` | None; public signed-token endpoint | Disable email for the token's kind. Rate limited; invalid and expired tokens receive the same `204` as valid tokens. There is no state-changing `GET`. |

The public unsubscribe endpoint has no session permission because email scanners and signed-out
recipients must be able to use it. A short-lived HMAC token scopes the operation to a tenant,
membership, kind, and expiry; source-address rate limiting and uniform responses limit abuse and
identity disclosure. Only `POST` changes the preference.

See the [API contract](../../../../specs/037-email-notifications/contracts/api.md) and
[OpenAPI document](../../../../docs/api/openapi.json) for request and response details.

### Rust API for other modules

| Item | Purpose |
| -- | -- |
| `emit::emit_requested_on_pool` / `emit_requested_in_tx` | Publish a notification request in or alongside the caller's transaction. |
| `emit::emit_resolved_on_pool` / `emit_resolved_in_tx` | Publish resolution of notifications for a subject. |
| `queries::fan_out` | Insert deduplicated notifications and their email intents in one tenant transaction. |
| `worker::process_notification_outbox_once` | Consume notification and supported producer events. |

## Owned tables

| Table | Tenant-scoped | Purpose |
| -- | -- | -- |
| `notifications` | Yes (`tenant_id`, RLS) | Per-member in-app inbox and lifecycle. |
| `notification_email_preferences` | Yes (`tenant_id`, RLS) | Member choice per notification kind. |
| `notification_email_defaults` | Yes (`tenant_id`, RLS) | Tenant defaults per kind. |
| `notification_email_deliveries` | Yes (`tenant_id`, RLS) | Email intent, delivery state, hourly-cap ledger, and digest queue. |
| `notification_email_digests` | Yes (`tenant_id`, RLS) | Daily digest state per member. |
| `notification_email_suppressions` | Yes (`tenant_id`, RLS) | Address suppression after a permanent SMTP rejection. |

Migrations: `0054_notifications.sql`, `0116_notification_email.sql`, and
`0117_notification_email_claim_fixes.sql`.

All tenant reads and writes use the tenant Unit of Work. The audited `xtenant` functions are bounded
cross-tenant entry points for worker operations: `notification_email_claim` returns due row IDs,
tenant IDs, kind, row type, and attempt number (never recipient address or body); it applies the
current tenant setting when one is present and otherwise claims across tenants. The retention
function deletes only aged terminal delivery and digest rows and returns a count. Queue stats return
only a global count and oldest due timestamp, with no row or tenant details. Each function writes a
bounded audit record. Open suppressions and preferences are not removed by retention.

## Events

### Published

| Event type | When | Payload |
| -- | -- | -- |
| `notification.requested` | A producer asks the module to create an inbox notification. | Tenant, kind, subject, actor/target memberships, dedupe key, title, optional body. |
| `notification.resolved` | A producer resolves notifications for a subject. | Tenant, subject, optional resolving membership. |
| SSE `NotificationCreated`, `NotificationCleared` | Inbox rows are created or resolved. | Membership, optional notification ID, unread count; broadcast within the tenant. |

### Consumed

| Event type | From | What this module does |
| -- | -- | -- |
| `notification.requested`, `notification.resolved` | Notifications producers | Create or resolve inbox rows and update live badges. |
| `ai.tool_approval_requested`, `ai.response_failed` | `ai` | Build and fan out the corresponding notification. |

Email delivery consumes persisted notification intents through its queue; it does not consume a
separate outbox event.

## Permissions

| Permission | Allows | Default tenant roles |
| -- | -- | -- |
| Active membership | Read and update only the caller's inbox and email preferences; read tenant defaults. | Any active member; endpoints verify membership and scope. |
| `settings.manage` | Update tenant email defaults. | Owner, Admin. |
| None (signed token) | Public unsubscribe for the token's tenant, member, and kind. | Public; token required. |

Audit actions: `notification_defaults.updated`, `notification_email.suppressed`,
`notification_email.reenabled`, `notification_email.unsubscribed`, and the bounded queue-function
actions `xtenant.notification_email_claim`, `xtenant.notification_email_retention`, and
`xtenant.notification_email_queue_stats` (the exact action strings stored by `xtenant._audit`).

## Configuration

The email channel uses `SMTP_URL`, `SMTP_FROM`, `PUBLIC_DASHBOARD_URL`, and `APP_EMAIL_*` settings.
See the [configuration reference](../../../../docs/configuration.md#optional-with-defaults) for
defaults and validation. When SMTP is unset the server uses a non-delivering fallback and a
process-local unsubscribe key; links signed by that key stop working after restart.

## Module dependencies

- `email`: SMTP sender port for delivery.
- `identity`: contact-address directory for current recipient addresses.
- `tenancy`: active membership and tenant-scoped unit-of-work context.
- `conversations`: validate notification subjects and read resolved state.
- `escalations`: notification recipient resolution and live presence broadcasts.
- `tools`: validate tool-request notification subjects.
- `authz`: enforce `settings.manage` on tenant-default updates.

## Tests

Pure preference, decision, digest, template, and token tests are beside their implementation under
`src/email_channel/`. Run the following commands from `backend/`. PostgreSQL API and worker tests are
in `crates/server/tests/`; cross-tenant coverage is in `crates/shared/db/tests/tenant_isolation.rs`
and `notification_email_xtenant.rs`. With the isolated PostgreSQL and Redis services up, run
`REQUIRE_DB_TESTS=1 cargo nextest run -p server --test notification_email` and the related
preference, unsubscribe, and `notifications` integration tests. Run the cross-tenant tests with
`REQUIRE_DB_TESTS=1 cargo nextest run -p db --test tenant_isolation --test notification_email_xtenant`.
Run DB tests with `REQUIRE_DB_TESTS=1` so unavailable services cannot be mistaken for a passing run.
