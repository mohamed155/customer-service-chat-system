# Spec: Audit Log Hash Chain — V1

## Objective

Add tamper evidence to the append-only audit log. Every audit row receives a per-chain sequence
and SHA-256 link covering the complete row and its predecessor. Tenant rows use their tenant UUID;
platform rows use the all-zero UUID. The database must cover all writers, including legacy
application instances and `xtenant` SQL functions.

## PR slices

- **PR 1 (this change):** side tables, deferred serialized chain append, versioned canonical SQL,
  historical backfill, tests, module ownership and operator documentation.
- **PR 2:** read-only verifier command, nightly verification and alerting.
- **PR 3:** off-host chain-head backup and comparison with backups.

## Tech Stack and Project Structure

PostgreSQL migrations in `backend/migrations/`; audit module ownership in
`backend/tools/module-boundaries.json`; integration and schema tests in `backend/crates/server`
and `backend/crates/shared/db`; operational guidance in `docs/security/`.

## Commands

Run from `backend/`: `cargo fmt --check`; `cargo clippy --workspace --all-targets -- -D warnings`;
`node tools/check-module-boundaries.mjs`; and
`REQUIRE_DB_TESTS=1 cargo nextest run --workspace`. Run repository markdown lint with
`npx markdownlint-cli2@0.24.0`.

## Code Style

Schema changes use forward-only, sequential migrations. Security-definer functions pin
`search_path`, revoke execution from `PUBLIC`, and run under `app_platform`; application roles
cannot write chain tables directly. Tenant-owned data remains forced-RLS protected.

## Testing Strategy

Use PostgreSQL integration tests for concurrent same-chain inserts, opposite multi-chain
transactions, rollback, SQL-function writes, runtime privilege denial, tamper detection, and
backfill of tenant and platform rows. Extend the schema migration inventory and tenant isolation
harness. Run the full required backend suite on a fresh database migrated from zero.

## Boundaries

- **Always:** preserve `audit_logs` append-only behavior; cover every writer with a database
  trigger; assign sequences only while holding sorted chain-head locks; never use timestamps or
  UUID ordering for live sequence assignment.
- **Ask first:** changing the selected chain key, canonical row representation, or SHA-256
  versioning contract.
- **Never:** update `audit_logs`, allow `app_runtime` to write chain metadata, edit an applied
  migration, or claim audit verification for records without a chain link.

## Success Criteria

All rows, including pre-existing tenant and platform rows, have a deterministic sequence and valid
SHA-256 link. Concurrent transactions cannot fork a chain or deadlock when touching multiple
chains in different insert orders. Rollback leaves neither a row nor a sequence gap. Runtime
cannot forge links or heads, and changing an audit row causes recomputation to differ.

## Out of Scope (Deferred)

- PR 2 verifier command and scheduled alerting.
- PR 3 off-host head copy and backup comparison.

## Open Questions

None; the chain design and PR slices were specified by MOH-143.
