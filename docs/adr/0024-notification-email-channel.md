# ADR-024: Email as a second notification channel

- **Status:** Accepted
- **Date:** 2026-12-05
- **Deciders:** Platform Engineering
- **Related:** MOH-141, [spec 037](../../specs/037-email-notifications/spec.md), constitution Principles I, II and X

## Context

Notifications are in-app only, so an agent who is not looking at the dashboard misses escalations and
assignments. The platform already has an email port with SMTP and log senders, a transactional outbox and
workers that send other emails. It has no notion of per-person email preferences, no unsubscribe, no way to
tell a permanent mail failure from a temporary one, and no limit on how much mail one person receives.

## Decision

Add email as a channel of the `notifications` module, with no new infrastructure.

- **Intent in the notification transaction.** `fan_out` writes one email intent per recipient in the same
  tenant transaction as the notification, keyed by the notification. A worker later decides and sends, so
  SMTP never delays the in-app path and a crash cannot lose or repeat an intent.
- **Preference resolution order.** Member choice, else tenant default, else platform default. The platform
  default is email on and immediate for `escalation.new`, `conversation.assigned` and
  `tool.approval_required`, and off for `ai.response_failed`. Changing a tenant default never rewrites a
  member's choice.
- **Cap and digest.** At most a configured number of immediate emails per person per hour, counted from the
  delivery records under a per-member advisory lock. Over-cap items fold into one daily digest per person
  (unique per member and UTC day). Nothing is dropped.
- **Suppression.** A permanent SMTP rejection suppresses the address for that member in that tenant. The
  port is extended to report a permanent rejection. Asynchronous bounce reports are out of scope until an
  email provider is chosen; the suppression write is one function a later intake can call.
- **Unsubscribe.** A stateless HMAC-SHA256 token carries tenant, member, kind and expiry. Keys are listed by
  id so rotation overlaps. Only `POST` changes state, so a mail scanner that fetches links changes nothing.
  Every failure answers the same way.
- **Templates.** English, in a per-language catalog with an English fallback. All notification text is
  escaped, and links come from configuration only.

## Alternatives considered

- Send inline from the notification worker: couples in-app latency to SMTP and loses the retry state.
- A Redis counter for the cap: not exact across restarts and needs its own tenant namespacing.
- Stored random unsubscribe tokens: need a table, cleanup and a cross-tenant lookup for no gain.
- A bounce webhook now: there is no provider that sends one, so it would be untested code.
- A member language setting: there is no second UI language to choose from yet.

## Consequences

- Plain SMTP relays that accept every message and bounce later are invisible until a provider intake exists.
- The digest goes out at one UTC hour for everyone.
- A crash between SMTP acceptance and the status write can repeat one email at most once.
- New edges `notifications → email` and `notifications → identity` (a new directory function) are added to
  the module boundary file with reasons.
