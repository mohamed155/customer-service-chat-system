# Feature Specification: Email Notifications and Preferences

**Feature Branch**: `mohamedahmedramadan154/moh-141-email-notifications-and`

**Created**: 2026-12-05

**Status**: Draft

**Input**: User description: "MOH-141 Email notifications and preferences. Notifications are in-app only
today. An agent who is not looking at the dashboard misses escalations and assignments. Add email as a
second channel with a template per notification type, per-user preferences (which types, immediate or
digest, tenant defaults), an unsubscribe link and suppression on bounce, per-user rate limiting, and run
the spec 027 T054 performance test in CI."

## Scope & Non-Goals *(mandatory)*

**In scope**:

- Email as a second delivery channel for the in-app notifications spec 027 creates (the four kinds
  `escalation.new`, `conversation.assigned`, `ai.response_failed`, `tool.approval_required`), sent through
  the existing email sender and the transactional outbox.
- One email template per notification kind, with plain-text and HTML parts. Templates are English today
  (the dashboard and the platform have no other language yet) and live in a per-language catalog so a
  language can be added without code changes.
- Per-user preferences: for each notification kind, email on or off, and immediate or daily digest.
- Tenant defaults for those preferences, set by a tenant administrator and used until a person changes
  their own.
- A signed unsubscribe link and a one-click unsubscribe header in every notification email, usable without
  signing in.
- Suppression of an address after a permanent delivery failure that the mail server reports while the
  email is being sent (decided with the product owner on 2026-12-05: send-time failures only).
- A per-user cap on immediate emails; the overflow is folded into the next digest, not dropped.
- A notification-preferences page in the dashboard (settings area) and a tenant-defaults section for
  administrators.
- Spec 027 T054: the 1,000-notification list test runs in CI (no longer ignored) and passes in under one
  second.

**Non-goals** (explicitly out of scope for this spec):

- Push, SMS and chat-app (Slack, Teams) channels. The channel model must not prevent adding them later.
- New notification kinds. SLA-breach notifications do not exist in spec 027, so there is nothing to email;
  when such a kind is added it gets a template through the same mechanism.
- Marketing or product emails, and any email to customers (end users of a tenant's support channels).
- Changing who receives a notification or the in-app experience. In-app notifications stay exactly as they
  are, and email never replaces them.
- Per-conversation or per-team notification rules, quiet hours and time-zone-aware digests.
- A language setting for members or tenants. None exists today; email is English until one does.
- Billing reminder emails; they belong to the billing module (MOH-140) and use their own mail path.
- A public endpoint that receives asynchronous bounce or complaint reports from an email provider. The
  transport is SMTP only today, so late bounces after the server accepted the message are not seen.
  When an email provider is chosen, a follow-up spec adds that intake and feeds the same suppression.

## Users & Roles *(mandatory)*

| Actor | Permission(s) required | What they can do |
|-------|------------------------|------------------|
| Tenant member (any role) | None beyond being an active member of the tenant | See and change their own email preferences; receive notification emails; unsubscribe |
| Tenant administrator | `settings.manage` | Set the tenant's default email preferences and the default digest setting for people who have not chosen |
| Email recipient, signed out | Possession of a valid signed unsubscribe link | Turn off email for one notification kind without signing in |
| Notification worker | System | Decide, per notification and recipient, whether to send now, add to a digest or skip, and send |
| Digest job | System | Send each person's pending digest once per day |
| Platform operator | Platform privilege (audited) | Read delivery and suppression counts for support; no access to email content |

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Get an email when something needs me (Priority: P1)

An agent is not looking at the dashboard. A conversation escalates, is assigned to them, or an AI tool
needs approval. They receive an email that says what happened, names the conversation, and links to it in
the dashboard.

**Why this priority**: this is the whole reason for the feature. Without it nothing else matters.

**Independent Test**: create a notification for a member whose preferences allow email; check that exactly
one email with the right template, language and link is handed to the email sender, and that the in-app
notification still exists.

**Acceptance Scenarios**:

1. **Given** a member with email on for `escalation.new` and immediate delivery, **When** a conversation
   escalates and they are a recipient, **Then** one email is sent within one minute, its subject and body
   name the conversation, it links to it, and the in-app notification is also created.
2. **Given** the same member, **When** the same notification event is processed twice (retry), **Then**
   only one email is sent.
3. **Given** a member who has not changed any preference, **When** a notification arrives, **Then** the
   tenant's default decides whether an email is sent.
4. **Given** customer message text appears in the notification body, **When** the email is built, **Then**
   it is shown as plain quoted text, never as markup, and cannot add links or hide the real link.
5. **Given** a notification for tenant A, **When** the email is built, **Then** it contains nothing from
   tenant B and links only to tenant A's dashboard address.

---

### User Story 2 - Choose what reaches my inbox (Priority: P1)

A member opens notification preferences and sees each notification kind with an email switch and an
immediate or digest choice. They change some and save. A tenant administrator can set the defaults new and
unchanged members get.

**Why this priority**: email without control becomes noise that people filter away, which defeats the
feature. It is required for the first release.

**Independent Test**: change one member's preferences and the tenant defaults through the API and the
page; check that sending follows the stored choice, that a member can never read or write another member's
choice, and that the page shows loading, empty, error and permission-denied states.

**Acceptance Scenarios**:

1. **Given** a member turns email off for `conversation.assigned`, **When** an assignment notification
   arrives, **Then** no email is sent and the in-app notification is still created.
2. **Given** a member chooses digest for `ai.response_failed`, **When** such notifications arrive during a
   day, **Then** none is sent at once and the next digest lists them all, once each.
3. **Given** an administrator sets the tenant default for `escalation.new` to email on, **When** a member
   who never chose gets an escalation, **Then** they receive an email; a member who chose off does not.
4. **Given** a member without `settings.manage`, **When** they try to change the tenant defaults, **Then**
   the request is refused and nothing changes.
5. **Given** member A, **When** they request or change member B's preferences by guessing an identifier,
   **Then** the request is refused and nothing about B is revealed.

---

### User Story 3 - Stop the emails without logging in (Priority: P2)

A recipient finds a notification email unwanted. They use the unsubscribe link in the email, or their mail
app's one-click unsubscribe, and the emails for that kind stop. They did not need to sign in.

**Why this priority**: required for trust and for mail providers' bulk-sender rules, but the feature works
without it for a first internal try.

**Independent Test**: take the link from a sent email, open it signed out, confirm the preference is off;
then try a tampered, expired and reused link.

**Acceptance Scenarios**:

1. **Given** an email with an unsubscribe link, **When** the recipient opens the page and confirms,
   **Then** email for that notification kind is turned off for that person only, and they see a
   confirmation with a link to the full preferences page. Merely fetching the link or opening the page
   without confirming changes nothing.
2. **Given** a mail app that sends the one-click unsubscribe request, **When** it arrives, **Then** the
   same change is made without any page being shown.
3. **Given** a link whose signature was altered or that names another person or tenant, **When** it is
   used, **Then** nothing changes and the response does not say whether the person exists.
4. **Given** a link used twice, **When** it is used the second time, **Then** the result is the same
   state, with no error and no duplicate effect.

---

### User Story 4 - Protect the inbox and the sender reputation (Priority: P2)

A burst of notifications must not flood one person, and an address that bounces must stop receiving mail.

**Why this priority**: it protects people and the sending domain. A flood or repeated bounces would damage
both, but the feature is useful in a small test before these protections.

**Independent Test**: raise more immediate notifications for one person than the cap allows and check the
overflow lands in the next digest; report a permanent failure for an address and check no further email is
attempted to it.

**Acceptance Scenarios**:

1. **Given** a per-person cap of immediate emails per hour, **When** more notifications than the cap
   arrive in the hour, **Then** the cap is sent immediately and the rest appear in that person's next
   digest, none are lost, and the in-app list is complete.
2. **Given** the mail server reports a permanent failure for an address, **When** it is recorded,
   **Then** that address is suppressed and no further notification email is attempted to it.
3. **Given** a suppressed address, **When** the person opens their preferences, **Then** they see that
   email is paused for their address and why, and they can ask for it to be re-enabled after they fix it.
4. **Given** a temporary failure (mailbox full, server busy), **When** it happens, **Then** the email is
   retried with backoff for a limited time and the address is not suppressed.

---

### User Story 5 - Notification list stays fast (Priority: P3)

Operators know the notification list still opens in under one second with a thousand notifications,
because that check now runs on every change.

**Why this priority**: it closes spec 027 T054 but changes no user-visible behaviour.

**Independent Test**: the existing test with 1,000 seeded notifications runs in the normal CI run, is not
skipped, and passes.

**Acceptance Scenarios**:

1. **Given** a member with 1,000 notifications, **When** their first page is listed, **Then** it is
   returned in under one second in CI.
2. **Given** the CI configuration, **When** the backend tests run, **Then** this test is included, and a
   regression fails the build.

---

### Edge Cases

- A recipient's account is deleted or its address is not a valid email address: no email is attempted,
  the in-app notification is unaffected, and nothing is logged with the address.
- The email transport is not configured (development and tests): the log-only sender records that an email
  would have been sent and the notification is treated as delivered for that channel.
- A member is removed or disabled from the tenant after the notification is created but before the email
  is sent: no email is sent.
- A member belongs to two tenants: preferences, caps, digests and suppression for one tenant never affect
  the other, and each email links only to its own tenant.
- A notification is resolved (for example the escalation is handled) before the digest is sent: the digest
  omits resolved items and marks nothing as lost.
- A very long title or body, right-to-left languages, and characters that are special in email headers:
  subjects stay valid, are truncated safely, and cannot inject headers.
- The same person gets a digest and immediate emails for different kinds on the same day: each kind is
  sent once, by the path its preference names.
- The unsubscribe signing key rotates: links issued before rotation keep working for the documented
  overlap period, then fail safely.
- A member is removed from a tenant (memberships are soft-deleted): pending emails and digest items for
  them are skipped, never sent. Their stored preferences stay unused. The customer privacy module covers
  customers, not team members, so it does not change.
- The worker crashes between sending and recording: the recipient may get a retried email at most once more
  and never an unbounded repeat, because each send has a stable idempotency key.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: For each notification created for a recipient, the system MUST decide independently for the
  email channel whether to send immediately, add to the next digest, or skip, from that recipient's
  effective preferences. The in-app notification MUST NOT be changed or delayed by that decision.
- **FR-002**: Email delivery MUST go through the existing email sender and be driven by the transactional
  outbox, so that a notification and its email decision are never lost or duplicated by a crash or retry.
- **FR-003**: Each email send MUST be idempotent: one notification and recipient yields at most one
  immediate email, and a retried event does not send twice.
- **FR-004**: The system MUST provide one template per notification kind with a plain-text part and an HTML
  part. Templates MUST be looked up by language with English as the fallback, so that adding a language
  later is a catalog change only.
- **FR-005**: Email content MUST treat all notification text as untrusted: HTML-escaped in the HTML part,
  never rendered as markup, links limited to the platform's own dashboard address for the notification's
  tenant, and subjects and headers safe against injection.
- **FR-006**: Each member MUST be able to set, for each notification kind, whether it is emailed and
  whether it is sent immediately or in a daily digest. The defaults for an unset kind come from the tenant
  defaults, and the tenant defaults come from a platform default.
- **FR-007**: A tenant administrator with `settings.manage` MUST be able to read and change the tenant
  defaults. Changing a default MUST NOT overwrite a member's own saved choice.
- **FR-008**: A member MUST only be able to read and change their own preferences. Requests for another
  member's preferences, or for another tenant's, MUST be refused without revealing existence.
- **FR-009**: Every notification email MUST contain an unsubscribe link and the standard one-click
  unsubscribe headers. The link MUST be signed, scoped to one person, one tenant and one notification kind,
  and work without signing in.
- **FR-010**: Using an unsubscribe link MUST turn email off for that kind for that person only. Repeating a
  link while that preference is already off MUST change nothing; after the person explicitly turns it back
  on, the same still-valid link MUST turn it off again. Tampered, expired or mismatched links MUST change
  nothing and MUST NOT reveal whether the person exists.
- **FR-011**: The system MUST suppress an email address after the mail server reports a permanent failure
  for it while sending (for example, the mailbox does not exist), and MUST NOT attempt further notification
  email to it while suppressed. A temporary failure MUST be retried with backoff for a bounded time and
  MUST NOT suppress the address. The suppression record MUST be written by one function that a later
  bounce intake can call.
- **FR-012**: A person MUST be able to see that their address is suppressed and request re-enabling it.
  Re-enabling MUST be recorded, and a repeat permanent failure suppresses it again.
- **FR-013**: The system MUST cap the number of immediate emails per person per hour. Notifications over the
  cap MUST move to that person's next digest and MUST NOT be dropped.
- **FR-014**: The system MUST send at most one digest email per person per day, listing the pending items
  that are still unresolved, grouped by kind, and sending nothing when there are none.
- **FR-015**: The system MUST NOT send email to a person who is no longer an active member of the tenant,
  whose account is deleted, whose address is suppressed, or whose address is not a valid email address.
- **FR-016**: Preferences, suppression records and delivery records MUST be tenant-scoped, covered by
  row-level security and the tenant isolation harness. Delivery records are removed after a configurable
  retention period; preferences and suppressions stay with the membership.
- **FR-017**: Sensitive changes MUST be audited: changing tenant defaults, suppressing and re-enabling an
  address, and unsubscribing through a link. A member changing their own preferences MUST be recorded in
  the delivery log, not the admin audit trail.
- **FR-018**: The dashboard MUST provide a notification-preferences page with loading, empty, error and
  permission-denied states, keyboard operation, light and dark themes, right-to-left support and all text
  externalized for translation.
- **FR-019**: The system MUST emit structured logs, metrics and traces for the email path (sent, skipped by
  reason, failed, suppressed, capped, digest sent, queue depth and age) without logging addresses, email
  bodies or tokens.
- **FR-020**: The 1,000-notification list test from spec 027 (T054) MUST run in the normal CI test run, not
  be marked ignored, and pass in under one second.

### Key Entities

- **Email preference**: a member's choice, per notification kind, of email on or off and immediate or
  digest, for one tenant. Belongs to a membership.
- **Tenant default preference**: the same choice set at tenant level, used until a member chooses.
- **Email delivery record**: one attempt to email one person about one notification or one digest: status,
  reason when skipped or failed, attempt count, an idempotency key. Holds no email body.
- **Email suppression**: an address that must not receive notification email, with the reason, the time
  and who or what lifted it.
- **Digest batch**: the set of pending notification items waiting for a person's next digest.
- **Unsubscribe token**: a signed, time-limited statement that one person in one tenant may turn off one
  kind. Not stored as a bearer secret in the database beyond what is needed to detect reuse.

## Security & Tenancy Impact *(mandatory)*

- **Tenant-owned data touched**: new tables for preferences, tenant defaults, delivery records, suppression
  and digest items, each with a non-null `tenant_id`, composite foreign keys to memberships, row-level
  security keyed on the transaction's tenant, and access only through the tenant unit of work. Existing
  notification tables are read, not changed.
- **Cross-tenant risks**: a person in several tenants; guessed membership identifiers on the preferences
  API; an unsubscribe link reused against another tenant; shared rate-limit or cache keys; one tenant's
  text in another tenant's email. Mitigation: tenant-scoped keys everywhere, the tenant derived from the
  validated context (never from the request), and the token carrying and checking the tenant.
- **Untrusted input boundaries**: notification titles and bodies (they can contain customer message text),
  the unsubscribe request, the mail server's failure responses, and preference payloads. All are validated
  and escaped at the boundary.
- **Secrets**: a signing key for unsubscribe tokens, stored server-side like the other platform secrets,
  with rotation and an overlap window, never in source control or logs. Email transport credentials are the
  existing SMTP settings.
- **Audit events**: tenant defaults changed; address suppressed; address re-enabled; unsubscribe through a
  link.
- **AI/tool impact** (Constitution III): none. The `ai.response_failed` and `tool.approval_required`
  notifications are only emailed, and no model or tool sees email content.

## Data Changes *(mandatory)*

- New tenant-scoped tables for member preferences, tenant default preferences, delivery records,
  suppressions and digest items; one migration, expand-only (no existing table is altered or dropped).
- New indexes for the per-person hourly cap, the daily digest scan and the idempotency key.
- Retention: delivery records are kept for a configurable period (default 90 days) and then removed;
  suppressions are kept until lifted.
- Every new table references the membership with a composite foreign key. Memberships are soft-deleted,
  so rows are not removed with a member; delivery records expire by retention. The customer privacy
  module is unchanged.
- Spec 027 T054: remove the ignore marker from the existing test and update `specs/027-notifications`
  tasks and quickstart to say it now runs in CI.

## API Contracts *(mandatory if any API changes)*

- `GET /api/v1/notification-preferences` and `PUT /api/v1/notification-preferences`: the signed-in
  member's own preferences. Permission: active tenant membership only, scoped to the caller.
- `GET /api/v1/tenant/notification-defaults` and `PUT /api/v1/tenant/notification-defaults`: tenant
  defaults. Permission `settings.manage` for writing; reading allowed to any active member so the page can
  show the inherited value.
- `POST /api/v1/notification-preferences/email/reenable`: ask to lift the caller's own suppression.
- `POST /api/v1/notification-emails/unsubscribe`: public, token-authenticated, rate limited, no session.
  It serves both the one-click header and the dashboard page, which asks for a confirmation click before
  posting. No `GET` ever changes a preference, so mail scanners that open links cannot unsubscribe anyone.
- Errors use RFC 9457 Problem Details with no internals. The unsubscribe endpoints return the same
  response for an unknown person and a bad token.
- The OpenAPI document and the generated client are updated.

## UX States *(mandatory if UI changes)*

- **Loading**: the preferences page shows a skeleton for the table of kinds.
- **Empty**: when every email kind is disabled, the page keeps the controls visible and explains that
  no email will be sent while in-app notifications continue to arrive.
- **Error**: a failed load or save shows an error with a retry and keeps the unsaved choices.
- **Permission denied**: the tenant-defaults section is hidden for people without `settings.manage`; the
  personal section is always available to members.
- **Suppressed address**: a banner explains that email is paused for the address and offers the re-enable
  action.
- **Accessibility / theming**: WCAG 2.2 AA, every switch labelled, changes announced, keyboard operable,
  light and dark themes, right-to-left, all text in the translation catalog; email templates come from a
  per-language catalog (English now), with plain-text parts readable without images.

## Test Strategy *(mandatory)*

- **Unit**: preference resolution (member, tenant, platform default), the rate-cap and digest-fold
  decision, template rendering and escaping, token signing and verification (including expiry and key
  rotation).
- **Integration** (real PostgreSQL and Redis): the worker decision and send path with the log sender and a
  capturing sender, idempotent retry, the hourly cap, the daily digest, suppression and its lifting,
  removed-member and no-address cases, and migrations with row-level security.
- **Contract**: every new endpoint against the OpenAPI document.
- **Component / E2E**: the preferences page states and the tenant-defaults section; one end-to-end journey
  from notification to email to unsubscribe.
- **Negative / security**: another member's preferences, another tenant's data, a member without
  `settings.manage` writing defaults, a tampered, expired and cross-tenant unsubscribe token, header and
  markup injection through titles and bodies, and a tenant-isolation harness entry for each new table.
- **AI evaluation**: not applicable.
- **Performance**: T054 test without the ignore marker; a test that the email decision adds no extra
  queries to the in-app notification path.

## Success Criteria / Acceptance Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: A member who has email on for a notification kind receives the email within one minute of
  the notification in at least 99% of cases when the mail server is healthy.
- **SC-002**: No notification produces more than one immediate email per recipient, including under
  retries and worker restarts (verified by an automated test).
- **SC-003**: With a cap of N immediate emails per hour, a burst of 5N notifications to one person sends
  N immediate emails and the other 4N appear in the next digest with none lost.
- **SC-004**: After using an unsubscribe link, no further email of that kind is sent to that person, and
  the same link changes nothing the second time.
- **SC-005**: After a permanent failure for an address, zero further notification emails are attempted to
  it until it is re-enabled.
- **SC-006**: A member's preferences are never readable or writable by another member or another tenant
  (verified by automated cross-tenant and cross-member tests, and the tenant isolation harness).
- **SC-007**: The notification list with 1,000 notifications returns in under one second, and the test runs
  in every CI backend run.
- **SC-008**: The email path adds no measurable delay to creating the in-app notification (the in-app
  notification is visible as quickly as before this feature).

## Assumptions

- The recipient's address is the one on their account. The platform stores no "verified" flag, so every
  valid address on a live account is eligible until it is suppressed.
- The default for a platform-wide unset kind is email on, immediate, for `escalation.new`,
  `conversation.assigned` and `tool.approval_required`, and email off for `ai.response_failed`. These
  platform defaults are documented and can change without a data migration.
- The default immediate cap is 20 emails per person per hour; the digest is sent once per day at a fixed
  hour in UTC. Both are operator-configurable settings, not per-tenant or per-person options in this spec.
- The unsubscribe link turns off email for the one kind named in that email; the confirmation page links
  to the full preferences page for anything broader.
- The existing email sender, outbox and notification worker are reused; no new message broker or email
  vendor is introduced, so no ADR for new infrastructure is needed. A short ADR records the preference
  resolution order and the unsubscribe token design.
- Email is English; templates are looked up by language with English as the fallback, ready for a language
  setting when the product gets one.
- The dashboard address used in links comes from existing configuration, not from request headers.
