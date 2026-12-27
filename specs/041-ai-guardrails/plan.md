# Plan

- `ai` module: `domain/guard/` holds pure detectors and decisions; `infrastructure/` the settings
  store; `api/` the settings endpoints.
- Migration 0146: `ai_guardrail_settings` (tenant primary key, forced RLS) and a `guard_decisions`
  JSONB column on `ai_generations`, included in its upsert.
- Deltas are suppressed where they are published (`engine.rs`), not filtered one by one: a number
  can span chunks. One shared function guards the final text in `run_generation` and in the
  follow-up path.
- Slices, each working end to end: (1) detectors, output guard, settings API, record;
  (2) masking and tool-argument restoration; (3) abuse guard; (4) dashboard settings with i18n.
