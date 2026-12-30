# Tasks

## Slice 1: query correctness

- [x] T001 Distance-ordered, bound, `SET LOCAL` vector query with tests, including a plan check
  and the threshold and order behaviour

## Slice 2: measurement

- [x] T002 Identifier questions in the golden set and a recorded vector-only baseline

## Slice 3: hybrid search

- [x] T003 Migration: generated `tsv` column and GIN index
- [x] T004 Lexical query, fusion, near-duplicate filter and identifier cutoff; port takes the query text
- [x] T005 Isolation, cutoff and degradation tests; baselines raised to the measured values
