# Hybrid retrieval (MOH-117)

Implements [ADR-008](../../docs/adr/0008-pgvector-hybrid-search-rrf.md) and
architecture §10.3, and closes its gaps R1 to R4.

## Requirements

- **FR-001 Query correctness.** The vector query orders by cosine distance ascending with a limit, so
  the HNSW index can serve it, and applies the similarity threshold to that result. Query-time
  settings are `SET LOCAL` in the query's own transaction. The query vector and text are bound
  parameters.
- **FR-002 Lexical search.** Chunks carry a generated `tsvector` column with a GIN index, built with
  the `simple` configuration: no stemming or stop words, so it tokenises every language the same way,
  Arabic included.
- **FR-003 Fusion.** Each request runs both searches (top 50 each) and fuses them with Reciprocal Rank
  Fusion, `score = Σ 1 / (60 + rank)`. The lexical query matches any of the question's words, not all
  of them: with no stop words, requiring every word would almost never match. Words held by more
  than half of the tenant's passages are ignored (in any language) unless that would leave none;
  identifiers are always searched. Without this the eval's mean reciprocal rank fell. Fusion, admission and
  the duplicate filter run in that order, before the list is cut to the requested size.
- **FR-004 Diversity.** A passage that nearly duplicates a higher-ranked one is dropped, and the next
  one takes its place. Near-duplicates have symmetric Jaccard similarity of at least 0.9 over word
  3-shingles after Unicode-aware lowercasing; passages that differ in the ordered sequence of
  number-bearing tokens (including identifiers) are not duplicates.
- **FR-005 Relevance cutoff.** A passage is returned when its similarity clears the threshold, or when
  the question names an identifier that the passage contains. An identifier is a token that mixes
  letters and digits around a code-like shape (`E4042`, `ERR-4042`, `SKU_12`), or a run of five or
  more digits (an order number). Years, prices, quantities and times do not qualify. Ordinary words
  never admit a passage; they only affect its rank. With nothing admitted, the result is empty.
- **FR-006 Similarity.** Each returned passage still carries its cosine similarity, which confidence
  and citation scores keep using. The reported top score is the highest one, not the first.
- **FR-007 Isolation.** Both searches are scoped by tenant through the tenant Unit of Work and return
  published items only.
- **FR-008 Degradation.** With no query embedding the behaviour is unchanged: retrieval is reported
  as degraded and returns nothing.

## Measurement

The golden set gains two groups: questions that name an identifier, and unanswerable ones naming an
unknown identifier or a number that appears in an unrelated document. Vector-only results are
recorded and committed before any hybrid code. The original questions and the new groups are
reported separately: hybrid search ships only if recall@5 improves on the identifier questions and
no metric falls on the original ones. The new questions are written around this feature, so the
original set is the regression check. The offline eval uses a lexical stand-in for embeddings, so
it shows the direction of the change, not its size with a real model.

## Out of scope

Re-ranker, `pg_trgm` fuzzy matching, per-tenant language configuration, and `embedding_model` per
chunk (ADR-008 R5).
