# Tasks: Audit Log Hash Chain

## PR 1 — persistence and append chain

- [x] Write this spec, plan, and task slices.
- [x] Add sequential migrations for chain tables, forced RLS, versioned canonicalization,
  deferred sorted locking, insert hashing, and historical backfill.
- [x] Add integration coverage for concurrent inserts, opposite multi-chain order, rollback,
  `xtenant` writes, runtime write denial, tamper detection, and tenant/platform backfill.
- [x] Update schema migration expectations, isolation harness, test truncation, audit table
  ownership, generated module boundary docs, and security documentation.
- [x] Run formatting, clippy, boundaries, fresh-zero database migration, full required nextest,
  and markdown lint.

## PR 2 — verification and alerting

- [x] Add a verifier that walks sequence/hash links and reports the first broken link per chain.
- [x] Schedule nightly verification and alert on broken chains and stale or absent verification.
- [x] Run the real-Postgres verifier cases for clean chains; hash, predecessor, sequence, head,
  missing-row, missing-link and version failures; multiple chains; concurrent appends; and wrapper
  exit codes.

## PR 3 — off-host head comparison

- [ ] Include chain heads in off-host backups.
- [ ] Compare restored chain heads to the independently stored copy.
- [ ] Test missing, stale, and mismatched copied heads.
