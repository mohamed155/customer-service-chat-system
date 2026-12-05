# Notification email

## What the worker does

The notification email worker runs every five seconds, claims a bounded batch of tenant-scoped
delivery rows, checks the member's active status, current address, effective preference, suppression,
and hourly cap, then sends through the email port and records retry or terminal state. It creates due
daily digests, refreshes queue gauges every 30 seconds, and runs a terminal-row retention sweep
hourly. Digest tenant discovery runs at most once a minute; the worker's five-second tick throttles
the scan to 60 seconds.

## Configuration

| Variable | Default | Operational effect |
| -- | -- | -- |
| `SMTP_URL` | Unset | SMTP connection. If either it or `SMTP_FROM` is unset, delivery uses the non-delivering fallback. When set, configured unsubscribe keys are required. |
| `SMTP_FROM` | Unset | Sender address used with `SMTP_URL`; configure both to enable SMTP delivery. |
| `APP_EMAIL_UNSUBSCRIBE_KEYS` | Unset | Comma-separated `kid:secret` pairs; IDs are unique, each secret is at least 32 bytes, first key signs and all keys verify. Required when `SMTP_URL` is set. |
| `APP_EMAIL_HOURLY_CAP` | `20` | Maximum immediate sends per member per hour; accepted range 1–1000. Excess items are folded into a digest. |
| `APP_EMAIL_DIGEST_HOUR_UTC` | `8` | UTC hour (0–23) after which one digest per member/day may be formed. |
| `APP_EMAIL_DELIVERY_RETENTION_DAYS` | `90` | Age cutoff for terminal delivery and digest records; minimum 1 day. |
| `APP_EMAIL_UNSUBSCRIBE_TTL_DAYS` | `180` | Lifetime of unsubscribe links; minimum 1 day. |
| `PUBLIC_DASHBOARD_URL` | `https://dashboard.example.com` in production/staging; `http://localhost:4200` in development/test | Base URL for visible links and one-click unsubscribe headers. Must be HTTP or HTTPS. |

With SMTP disabled and no configured unsubscribe keys, the server creates one random process-local
key. Links work only while that process remains up; after a restart they stop working. Configure
stable keys before enabling email in a shared environment.

## Enable email in an environment

1. Set `SMTP_URL` and a valid `SMTP_FROM` address for the environment's relay.
2. Set `APP_EMAIL_UNSUBSCRIBE_KEYS` to at least one unique `kid:secret` pair, with every secret at
   least 32 bytes. Store secrets in the deployment secret manager, not in the repository.
3. Set `PUBLIC_DASHBOARD_URL` to the externally reachable dashboard origin; links are generated from
   this value, never request headers.
4. Deploy the API and worker with the same SMTP, key, and dashboard configuration.
5. In a local or staging environment, send a test notification and verify its message and unsubscribe
   link in Mailpit before enabling the relay for users.

## Rotate unsubscribe keys

1. Generate a new high-entropy secret and deploy the key list `[old, new]` to **every API and worker
   process**. The old key remains first and signs links; both keys verify links.
2. Wait until that rollout is complete, then deploy `[new, old]` to every API and worker process.
   The new key now signs links, while both keys continue to verify them.
3. Start the `APP_EMAIL_UNSUBSCRIBE_TTL_DAYS` retention period (default 180 days) only after the
   last process signing with the old key has stopped. After the full TTL, remove the old key and
   redeploy.

This order installs the new verifier everywhere before any worker signs with the new key. If a new
worker's link reaches an old API that does not know the new key, that API responds `204` without
changing the preference, so the recipient sees success but remains subscribed.

Removing an old key early makes every outstanding link signed with it fail verification, including
one-click unsubscribe requests, until the recipient gets a newer message.

## Suppression support

A suppression is a tenant-and-member-scoped record for an email address that the SMTP relay
permanently rejected. The worker stops sending to that address. The API checks suppression against
the member's current address, and the Preferences page shows the suppression notice and **Re-enable**
button only when that current address is suppressed. If the member changes to a new address, that
address is not blocked by the old address's suppression, so email can resume without the button.
If the member's current address is still the suppressed one, have them correct it through the
approved account flow; then the new address is no longer suppressed. To clear an open suppression
for an address that remains current, use **Re-enable** on the Preferences page; this lifts only the
member's own open suppression and writes an audit record.

To investigate, search the audit log for `notification_email.suppressed` and
`notification_email.reenabled`, scoped to the tenant and relevant time. Use the action and actor,
timestamp, and count to confirm what happened. Do not copy email addresses into support tickets;
the audit action is sufficient to locate the event. Ask the member to check or update their address
through the approved account flow.

## Queue metrics and alerting

The `/metrics` endpoint exposes bounded, tenant-free metrics:

| Metric | Meaning |
| -- | -- |
| `notification_email_queue_depth` | Due deliveries and digests, including expired sending leases. |
| `notification_email_oldest_due_age_seconds` | Age in seconds of the oldest due queue item. |
| `notification_email_claimed_last_batch` | Number claimed in the latest worker batch; an estimate, not total queue depth. |
| `notification_emails_sent_total`, `notification_email_digests_sent_total` | Successful email and digest sends. |
| `notification_emails_skipped_total` | Skipped sends, labeled by bounded reason. |
| `notification_emails_retried_total`, `notification_emails_failed_total` | Retry and terminal failure counts. |
| `notification_email_digests_created_total` | Digest rows created. |

Starting-point alert: page when `notification_email_queue_depth > 100` and
`notification_email_oldest_due_age_seconds > 600` for 10 minutes. This allows short bursts to drain
while flagging sustained backlog; tune from normal production volume and the team's send-time
objective. Check worker health, SMTP connectivity, repeated failure counters, and database readiness
before intervening. Metrics intentionally contain no address, body, tenant ID, or token.

## Stuck and exhausted rows

Rows left in `sending` are protected by a lease (normally five minutes, bounded by the claim
function). Once a lease expires, the worker can reclaim the row. If a row reaches five attempts, the
claim function marks it failed instead of claiming it again. The worker's retry policy uses bounded
backoff and jitter; inspect worker logs and SMTP/database health before considering manual repair.
Do not reset rows blindly: a message may already have been accepted by the relay before a database
update failed.

If SMTP accepts a message but its post-send status update keeps failing, the bounded attempt and
lease behavior permits at most five send attempts for that row; duplicates are possible in this
failure window. Reconcile with relay logs before taking action.

## Retention and known limits

The hourly sweep removes delivery rows in `sent`, `skipped`, or `failed` state and digest rows in
`sent` or `failed` state after `APP_EMAIL_DELIVERY_RETENTION_DAYS` (default 90). Preferences,
tenant defaults, and open suppressions remain. The audited cross-tenant function returns only the
number deleted.

The digest worker scans tenants for due members at most once a minute. Asynchronous bounce processing is not implemented; only
synchronous permanent SMTP rejections create suppressions.

See the [email notification quickstart](../../specs/037-email-notifications/quickstart.md) for a
walkthrough and [configuration reference](../configuration.md#optional-with-defaults) for all
runtime settings.
