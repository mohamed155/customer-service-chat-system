# ADR-025: The audit chain tables are owned by a role nobody can act as (MOH-205)

- **Status:** Accepted
- **Date:** 2026-12-30
- **Deciders:** Platform engineering
- **Related:** [ADR-004](0004-multi-tenancy-rls-cells.md) section 3 (database roles),
  [ADR-019](0019-audit-log-shared-crate.md), [audit log integrity](../security/audit-log-integrity.md),
  MOH-143, MOH-205

## Context

The audit hash chain (MOH-143) is stored in `audit_chain_heads` and `audit_chain_links`. Both were
created by a migration, so `app_owner` owned them and also owned their schema, `public`. Anyone
holding the migration credentials could rename a chain table, put a copy in its place and swap it
back while the verifier ran. The verifier's type, view and child-table checks cannot detect that.

A migration cannot fix this by itself: PostgreSQL only lets a role hand an object to a role it can
act as, and the point is that `app_owner` must not be able to act as the new owner.

## Decision

1. We add the role `app_audit`: `NOLOGIN`, no elevated attributes, and no members.
2. `app_audit` owns a new schema, `audit`, the two chain tables, the canonical hash function and the
   append-only trigger function. `app_owner` and `app_platform` get `USAGE` on the schema and no
   `CREATE`. `app_owner` has no privilege on the chain tables.
3. The two `SECURITY DEFINER` append functions live in `audit` and stay owned by `app_platform`,
   which keeps exactly `SELECT, INSERT, UPDATE` on heads and `SELECT, INSERT` on links. They are not
   owned by `app_audit`, because they read `public.audit_logs`, which `app_owner` controls, and code
   that `app_owner` can influence must never run as the chain's owner.
4. Changes to the `audit` schema are made only by the database superuser step,
   `infra/postgres/init/02-roles.sh`. To change the schema, add an idempotent statement to the audit
   section of that script in a reviewed PR (`/infra/` has a code owner). A migration that depends on
   the change must check for it and fail with a message that names the script.
5. The one-time move is the superuser-owned function `audit.adopt_chain_tables()`, which
   `app_owner` may execute. It takes no arguments, names every object itself, refuses tables with
   unexpected columns, children, rules, policies or triggers, and does nothing once the move is
   done. Migration `0152` calls it.
6. The script re-applies the schema's owners and grants on every run, so a restore with
   `--no-owner --no-privileges` is repaired by running it again.

## Alternatives considered

| Option | Why not |
|---|---|
| Grant `app_audit` to `app_owner` with `SET` only, so migrations can change the schema | `app_owner` could then `SET ROLE app_audit` and rename the tables, which is what this decision prevents. |
| Keep the tables in `public` with a different owner | The owner of a schema can drop any object in it. |
| Move the tables in a separate superuser step after `migrate` | Every deployment, CI job and developer machine would need a second step, and forgetting it would leave the tables unprotected without any error. |
| Also move `audit_logs` | It is the audit module's table and later migrations change it. The chain detects changes to its rows. |

## Consequences

**Positive**

- `app_owner` cannot rename, replace, alter, truncate or drop the chain tables, directly or as
  `app_platform`, and cannot create objects in `audit`.
- Existing chain links cannot be updated or deleted by `app_owner`.
- The hash and append function bodies cannot be replaced by `app_owner`.

**Negative / costs**

- Migrating needs the updated roles script to have run first. `ops/deploy.sh` and CI already run it
  before migrating. A local or hand-migrated database needs `just roles`.
- Images from before this change cannot run `server audit verify` after migration `0152`, and the
  old `ops/backup.sh` cannot write a checkpoint. A rollback loses both until the release is restored.
- Tests that reset tables need a superuser connection (`TEST_SUPERUSER_DATABASE_URL`).

**What this does not protect against**

`app_owner` still owns `audit_logs` and the `public` schema, and can switch to `app_platform`. It
can therefore disable or replace the triggers on `audit_logs` so new rows are not chained, insert
links, update chain heads, drop the append functions it can reach as `app_platform`, or destroy
data by dropping the database it owns. The verifier reports unchained rows and mismatched heads,
and the off-host checkpoints remain the control against a rewritten history. A database superuser
is not constrained at all.

**Follow-ups**

- None.
