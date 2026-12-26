# Implementation Plan: Audit Log Hash Chain

**Branch**: `mohamedahmedramadan154/moh-143-tamper-evidence-for-the-audit`  
**Spec**: [spec.md](./spec.md)

## Summary

Use `audit_logs` inserts as the only append path. An immediate trigger records touched chain keys
in a transaction-local setting. A deferred constraint trigger locks every touched head in sorted
order, then appends the row whose deferred event fired. Each hash is SHA-256 over the predecessor
bytes concatenated with UTF-8 canonical JSON produced by one immutable, versioned SQL function.
Historical rows are backfilled under `app_platform`, ordered by `(created_at, id)` per chain.

## Implementation Order

1. Write this spec, plan, and PR-sliced tasks.
2. Add the side tables, RLS, canonical function, trigger functions, trigger, and backfill in
   sequential migrations without modifying history.
3. Add database-backed tests for lock ordering, rollback, SQL function writers, grants, tampering,
   and a tenant/platform backfill; update migration expectations and harness reset behavior.
4. Assign side tables to the audit module, regenerate boundaries documentation, and document the
   PR 1 chain format and rollout implications.
5. Run all requested verification against the isolated database, freshly migrated from zero.

## Risks and Controls

- **RLS hides historic rows from `app_owner`:** backfill explicitly switches to `app_platform`.
- **Deadlocks across tenants:** first deferred firing locks all transaction chain keys in UUID
  order before inserting any links.
- **Hash drift:** timestamp canonicalization is integer epoch microseconds, independent of session
  timezone and date style; canonicalization is versioned and shared with future verification.
- **Test cleanup leaves stale heads:** reset statements truncate links, heads, and audit rows
  together; the platform chain is included.

## PR Boundaries

PR 1 implements persistence, append behavior, backfill, tests and documentation. PR 2 adds
verification and alerting. PR 3 copies chain heads off-host and validates them against backups.
