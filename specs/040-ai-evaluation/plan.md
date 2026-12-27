# Plan

The suite is a test target of the `server` crate (`tests/ai_eval.rs`), so it
can use the real port adapters and nothing ships in the binary. Datasets and baselines live in
`backend/eval/`. The provider is a wiremock server behind `ai_openai_base_url`.

- **Stub embedder:** hashed lowercase words, without common words, into a 1536-dimension vector,
  mixed with a constant component so that cosine similarity is `0.625 + 0.375 * lexical_cosine`. The
  engine's 0.70 threshold then means a lexical cosine of at least 0.2. Deterministic and offline.
- **Retrieval:** read the citations (or the passages sent in the prompt) of each generated reply;
  compare source documents with the expected ones.
- **Gate:** each metric must be at least its value in `backend/eval/baselines.json`; the report is
  written to `backend/target/ai-eval/report.json`.
- **Live mode:** the same harness pointed at a real provider by environment variables, plus the
  judge. It runs on a schedule, with a fixed case count and a spend limit.
- **CI:** `.github/workflows/ai-eval.yml`, path-filtered, not a required check.

Slices: (1) golden set, retrieval metrics, gate and workflow; (2) judge and answer metrics;
(3) red team and nightly live run. Slices 2 and 3 need a provider key to produce live results.
