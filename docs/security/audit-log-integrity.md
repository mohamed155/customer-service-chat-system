# Audit log integrity

MOH-143 PR 1 stores tamper evidence in `audit_chain_links` and `audit_chain_heads`; the original
`audit_logs` table remains append-only and is never updated by chain maintenance. A chain is
scoped by tenant UUID. Rows with `tenant_id IS NULL` use the all-zero UUID as the platform chain.

Every insert is captured by database triggers, including inserts from old application binaries
and `xtenant` functions. An immediate trigger records the touched keys in a transaction-local
setting and records each chain key once. The initially deferred constraint trigger runs at commit,
locks all touched heads in UUID order, then assigns each new row the next sequence and predecessor hash. This lock order
prevents two transactions touching the same chains in opposite orders from deadlocking. A
rollback rolls back the audit row, link, and head update together.

Hash version 1 is SHA-256 over the predecessor hash bytes (empty for the first link), followed by
the UTF-8 bytes of a canonical JSON array. The array contains every current
`audit_logs` column except `updated_at`, which exists today and is deliberately excluded, followed
by `chain_key` and `seq`. The timestamp
is represented as integer microseconds since the Unix epoch. The append trigger uses the versioned
canonical function; the verifier inlines the same v1 expression with PostgreSQL built-ins so an
`app_owner` replacement of that function cannot hide a modified row. A regression test compares
both representations.

Chain tables have forced RLS and no policies. `app_runtime` has no table privileges and cannot
write chain state. The trigger and backfill functions are owned by `app_platform` and run with a
pinned search path. The historical backfill runs as `app_platform` because forced RLS also hides
tenant and NULL-tenant rows from `app_owner`.

PR 2 adds `server audit verify`, which checks every chain in a separate repeatable-read, read-only
transaction, reports the first broken item per chain, and runs nightly from the host. Prometheus
alerts on broken chains and stale verification; see the [audit integrity runbook](../runbooks/audit-integrity.md).
The verifier uses the app_owner migration connection and switches to `app_platform` inside each
transaction. It does not load application secrets.

PR 3 stores chain-head snapshots under `audit-heads/<UTC timestamp>` in the off-host backup
bucket, before `pg_dump`, and compares every available snapshot with the live database. Checkpoint
lines contain only chain UUIDs, sequence counts, and hashes. This detects a fully recomputed chain,
a removed tail with a rewritten live head, and a wholly deleted chain. Only tampering at or before
the newest checkpoint is detected (or a wholly missing chain represented by a checkpoint); later
history can be rewritten consistently until the next checkpoint. An attacker with both database
access and bucket credentials can rewrite evidence; bucket versioning or object lock and restricted
bucket credentials are recommended.

The verifier and the checkpoint copy assume the schema owner is hostile. The verifier resolves
names from `pg_catalog` only and refuses to read through views; the checkpoint uses `COPY`, which
runs no user-defined code under the superuser that takes backups. Both refuse to proceed if a chain
table is not a plain table with built-in column types and no child tables. A schema owner can still replace
a chain table with another table holding a copy of the original rows; the chain proves that what it
reads is consistent, not that the application reads the same table.
