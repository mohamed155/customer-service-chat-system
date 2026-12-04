# ADR-022: Keep untrusted content out of operator prompts

- **Status:** Accepted
- **Date:** 2026-12-04
- **Deciders:** Mohamed Ramadan (product owner)
- **Related:** MOH-115, MOH-116, MOH-177, [ADR-008](0008-pgvector-hybrid-search-rrf.md),
  [AI module](../../backend/crates/modules/ai/README.md)

## Context

At `12105837`, `assemble_prompt_input` in `backend/crates/modules/ai/src/engine.rs:172–207`
appended retrieved titles and passages to the system message using fixed, plain text markers.
A document could include the closing marker and place arbitrary text after it in the same
system message. The same file substituted a customer-controlled display name at lines 71–79 and
sent unframed tool outcomes from the inline and approval paths at lines 858–862 and 1556–1560.
The summary handler also assembled customer text and speaker labels into a plain transcript.

## Decision

Keep operator instructions in the system message. Put retrieved passages and customer profile data
in user messages with labelled envelopes. Preserve the message roles for conversation history and
tool results and encode their text in envelopes. Summaries send the transcript as user data.

Generate a 128-bit random hexadecimal tag for each assembled turn and reuse it within that turn
for retries and tools. Add the tag and a data handling policy to the system message. The application
keeps the tag in memory. The encoder quotes source records, escapes structural characters and
legacy markers, and caps single line fields. Keep the customer name template variable as a static
reference to the separately supplied profile field.

OpenAI receives the user messages separately. Anthropic combines consecutive input turns with the
same role. Gemini carries adjacent user text as separate parts within one turn.
[Anthropic Messages reference](https://platform.claude.com/docs/en/api/messages/create),
[Google Gen AI SDK content guide](https://github.com/googleapis/js-genai#how-to-structure-contents-argument-for-generatecontent).

## Alternatives considered

| Option | Reason |
|---|---|
| Keep escaped material in the system message | It would still arrive in the operator role. |
| Insert a single line customer name in the template | A single line can still contain instruction text. |
| Filter suspected instructions out of sources | The filter would discard legitimate material and miss novel wording. |

## Consequences

**Positive**

- Retrieval, relevance, and citation data remain available while the model receives explicit
  source boundaries.
- The same encoder can frame crawled knowledge and evaluate prompt construction.

**Negative / costs**

- Quoting and tagging add prompt tokens. A fresh tag changes the system prompt bytes for each turn.
- A model can still misinterpret data. Server side tool authorization remains the enforcement point.

**Follow-ups**

- Use the shared assembly path for MOH-116 evaluations and MOH-177 crawled knowledge.
