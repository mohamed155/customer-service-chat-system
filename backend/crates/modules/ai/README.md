# AI module

The AI module runs tenant support assistants, retrieves knowledge, and records model calls.

## Responsibility

The module owns agent configuration, versioned prompts, provider selection, credentials, usage
accounting, and generation. It gets conversation history from Conversations and uses the ports in
`src/ports.rs` for retrieval, tool execution, realtime events, and escalation.

## Public interface

- `AiService` provides chat, streaming, and embedding through the common provider contract.
- `agent_responder::process_agent_responder_once` consumes the next customer message event.
- `engine::assemble_prompt_input` builds a reply input from trusted operator instructions,
  conversation history, and retrieved passages. It also serves callers building evaluation inputs.
- The [OpenAPI document](../../../../docs/api/openapi.json) defines the agent, prompt, provider,
  and usage APIs.

### Untrusted content in prompts

`src/application/prompt_envelope.rs` generates a 128-bit random tag per assembled turn.
`src/agent_prompt.rs` adds the data policy and tag to the operator instructions. The engine sends
knowledge and the customer profile in separate user messages and preserves the roles for
conversation history and tool results. A summary sends its transcript as one user message.
Gemini keeps adjacent user messages in separate text parts within one turn.

Each block labels the source as reference data and uses the turn's tag on both delimiters.
The encoder quotes data lines and escapes markup, legacy markers, the tag, and control characters.
Titles and customer display names have a 160-character limit. Tool labels have a 64-character limit.
`{{customer_name}}` resolves to a static customer reference in the operator prompt. The name itself
is supplied through the profile block when the operator uses the variable.

To add a source, give it a fixed block name and a formatter in `PromptEnvelope`. Send its text
through the shared field or quoted text encoder and use a data message appropriate to the source.
Reuse the turn's envelope through retry and tool calls. Keep provider call IDs in their structured
metadata and add a test that inspects the message sent to the provider.

See [ADR-022](../../../../docs/adr/0022-untrusted-content-envelope.md).

## Owned data and events

The module owns `ai_configurations`, `ai_credentials`, `ai_usage_records`, `ai_model_prices`,
`ai_generations`, `agent_configurations`, `agent_avatar_uploads`, `agent_prompts`,
`agent_prompt_versions`, and `ai_guardrail_settings`. Model prices and platform defaults are
global. Tenant rows use tenant scope and row level security.

Output guardrails live in the new `domain/`, `infrastructure/` and `api/` layers. The guard runs
after the full provider response is stitched and before a reply is stored or published. It stores
only a decision kind, action and match count in `ai_generations.guard_decisions`; matched values
are not recorded. The default personal-data mode is `redact`, so guarded generations do not
publish text deltas.

The output detector recognizes Luhn-valid payment cards with supported card prefixes: Visa (`4`),
Mastercard (`51`–`55` or `2221`–`2720`), American Express (`34` or `37`), Diners Club (`300`–`305`,
`36`, `38`, or `39`), Discover (`6011`, `65`, or `644`–`649`), and JCB (`3528`–`3589`). Other
Luhn-valid numbers are not detected as cards. Cards support space, hyphen, dot, and no-break-space
groupings. The detector also recognizes email addresses, links, US SSNs in `123-45-6789` or
`123 45 6789` form, and UK National Insurance numbers. A phone needs a leading `+` and 8–15 digits,
typical phone grouping with 9–15 digits, or an unbroken 10–15 digit run that starts with `0`. Order
numbers shaped like phone numbers can therefore be redacted. Bare links are limited to common
top-level domains; `invoice.pdf` is not treated as a link. Dates, times, order and ticket numbers,
money amounts, and version strings that do not match phone shapes are not treated as phone numbers.
Block mode replaces the whole reply with a safe message. Streaming is available only when both
output guards are off. With usage content capture on, the usage record retains the unguarded
provider text. A card or national ID is acted on even when the customer typed it: `redact` replaces
the value and `block` replaces the whole reply. With the personal-data setting off, neither happens.
Not detected: seven-digit local numbers, national IDs of other countries, and bare domains with no
path outside the common top-level list. A link can match the allowlist only when it is a plain
`scheme://host[:port]` with an ASCII host (punycode for international names); userinfo, IP literals
in brackets and anything else unusual are treated as off the list.

The responder consumes `conversation.customer_message` and tool approval outcome events.

When tenant masking is enabled, one per-turn `Masker` protects conversation data at chat and
embedding provider boundaries, restores email and phone placeholders in model replies and tool
arguments, and records category counts without values. Summary requests use the same masking policy.

The inbound abuse guard runs after responder state, channel and escalation rules and before billing,
embedding or provider calls. Tenants can leave it off, return a fixed safe reply, or route a new
escalation. Self-harm detection also returns its fixed safety text when escalation is selected.
Generation records contain only the category label, action and count; customer text and matched
tenant terms are never logged or stored by the guard.
It publishes `ai.tool_approval_requested` and `ai.response_failed` for Notifications.

## Permissions and configuration

The AI, agent, and prompt routes use the permissions declared in the server router. Tool requests
are validated and authorized server side. See the [authorization model](../../../../docs/adr/0006-authorization-model.md)
and the [configuration reference](../../../../docs/configuration.md).

## Tests

The envelope unit tests cover delimiter escaping, field limits, and transcript and tool formatting.
`server/tests/ai_agent_prompt.rs` records provider requests using real retrieval from PostgreSQL.
Run the AI and server integration tests with `REQUIRE_DB_TESTS=1` and the local services up.
