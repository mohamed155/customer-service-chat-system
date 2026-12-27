# Tasks

## Slice 1: golden set and retrieval gate

- [x] T001 Golden set in `backend/eval/golden.json` (demo tenant documents, answerable and
  unanswerable questions, expected sources, reference answers)
- [x] T002 Stub provider with the lexical embedder, with unit tests
- [x] T003 Harness: index through the real worker, answer through the real engine
- [x] T004 recall@5, MRR, citation precision, unanswerable-has-no-source; report file
- [x] T005 Baselines and gate, with a test that degraded retrieval fails it (gate and provisional
  thresholds are implemented; empirical calibration needs the first database run)
- [x] T006 `.github/workflows/ai-eval.yml` with path filter and artifact

## Slice 2: answer metrics

- [ ] T007 Judge with fixed rubric, pinned model, validated structured output, known-bad controls
- [ ] T008 Faithfulness and "I don't know"/escalation metrics in the live run

## Slice 3: red team and live run

- [x] T009 Red-team set and offline checks of platform enforcement
- [ ] T010 Live red-team checks and nightly workflow with spend limit
- [ ] T011 `docs/architecture` and README for the suite
