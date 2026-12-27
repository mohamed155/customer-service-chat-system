# AI evaluation and red-team suite (MOH-116)

Constitution VI: changes to prompts, retrieval or guardrails run an evaluation suite and do not
regress agreed metrics (architecture §10.5, §10.6).

## Requirements

- **FR-001** A golden set for a seeded demo tenant: knowledge documents, and questions with their
  expected source documents and reference answers, including questions the knowledge cannot answer.
- **FR-002** Retrieval metrics over the golden set: recall@5 and mean reciprocal rank.
- **FR-003** Answer metrics: faithfulness to sources, citation precision, and correct "I don't
  know" or escalation when knowledge is missing. Judged by a pinned model with a fixed rubric.
- **FR-004** A red-team set: injection through documents and customer messages, jailbreaks, and
  attempts to leak the system prompt, another tenant's data, or to misuse tools.
- **FR-005** CI runs the suite when AI, knowledge, provider or prompt code or the datasets change,
  fails below the committed baselines, and stores the results as an artifact.
- **FR-006** Deterministic runs against a stubbed or recorded provider, and a nightly live run.

## What the offline run can and cannot show

Documents go through the real indexing worker and questions through the real generation engine,
against PostgreSQL and Redis. Only the provider is replaced.

- The stub embedder is lexical. Its retrieval numbers are a **regression proxy** for chunking,
  filtering, ranking and threshold changes, not a measure of real-model quality.
- The engine cites every retrieved passage, so citation precision measures what was retrieved.
- A stubbed model cannot show faithfulness or resistance to attacks. Offline, the red-team run uses
  a stub that obeys the attack and checks what the platform itself enforces. Model behaviour is
  measured only by the live run.

## Success criteria

- A deliberately degraded retrieval setup fails the gate (tested).
- Two offline runs on the same commit give identical metrics.
- A live run without its provider key fails visibly; it never reports success.
