# AI input and output guardrails (MOH-118)

Architecture §10.1 (pre- and post-guards) and §10.5 (output filters).

## Requirements

- **FR-001 Detection.** Payment cards (Luhn plus length and prefix checks), email addresses, phone
  numbers, and national IDs in two formats: US SSN and UK National Insurance number. Unicode digits
  and common separators are normalised first. Links are compared by parsed host.
- **FR-002 Output guard.** Before a reply is stored or shown: personal data the customer did not
  provide, and links outside the tenant's allowlist, are redacted or the reply is blocked and
  replaced by a safe message. It applies to every path that stores an AI reply, including the one
  after a tool approval.
- **FR-003 What the customer provided** is anything in the customer's own messages in the whole
  conversation, and their profile email and phone. An email or phone number in the operator prompt
  or in retrieved published knowledge is the business's own and is allowed. While the personal-data
  setting is on, payment cards and national IDs are never repeated, whoever provided them.
- **FR-004 No leak before the guard.** While an output guard is on, no text of the reply is streamed;
  the finished, guarded reply is published once. Token streaming is lost for that tenant.
- **FR-005 Masking.** A tenant can opt in to masking personal data before it reaches the provider:
  history, profile name, knowledge query, tool results, replayed tool arguments and summaries.
  Email and phone placeholders are restored in tool arguments before validation; cards never are.
- **FR-006 Abuse.** Threats, self-harm and severe abuse phrases, plus the tenant's own terms, produce
  a safe reply or an escalation, as the tenant chooses. A request for a human still escalates first.
  Matching is by phrase and covers English only, apart from tenant terms.
- **FR-007 Records.** Each AI turn records which guard fired, the action and a count, never the
  matched value.
- **FR-008 Settings.** One tenant-level, RLS-protected row, changed with the agent-configuration
  permission and audited. If settings cannot be loaded, nothing unguarded is sent.
- **FR-009 Logs.** A raw card number is never logged, whatever the settings.

## Settings and defaults

| Setting | Values | Default |
|---|---|---|
| Output personal data | `off`, `redact`, `block` | `redact` |
| Output links | `off`, `redact`, `block` | `off` |
| Link allowlist | host names; subdomains match | empty, which with links on allows no link |
Because output redaction is on by default, existing tenants lose token streaming until they turn it
off.

## Success criteria

- An obedient provider stub that emits a card number, a stranger's email and an off-list link cannot
  get any of them into the public event stream or a stored message.
