# Audit Integrity

## Signals

`AuditChainBroken` means the nightly verifier found a broken link, head, or audit row. The alert
includes no tenant labels. `AuditChainVerificationStale` means the last successful or broken
verification is older than 26 hours, or the metric is absent while the node exporter host has
been up for over 26 hours. A fresh host is allowed one initial run window before an absent metric
alerts.

The host cron entry is in [Backup and restore](backup-restore.md). Logs are written to
`/var/log/verify-audit.log`; metrics are atomically published in
`/var/lib/node_exporter/textfile_collector/audit-chain.prom`.

## Investigate a broken chain

1. Preserve the database and verifier output. Do not edit audit rows, chain links, or heads.
2. Run `ops/verify-audit.sh` once and capture the reported chain key, sequence, audit row ID, and
   reason. The verifier reports the first failure in each chain.
3. Compare the affected audit row and chain metadata using an authorized database session. Keep
   any copied evidence in the incident record, not in public logs.
4. Escalate to the security and database owners before attempting a repair. Repair procedures are
   not part of this release; normal append operations must continue to use the database trigger.

For `audit row has an invalid timestamp` or `chain could not be verified`, preserve the reported
chain key and any row evidence, then check timestamp values and database errors with the database owner.

## Investigate stale verification

Check the host cron entry, `/var/log/verify-audit.log`, that a backend container is running
and has `MIGRATION_DATABASE_URL`, and node-exporter textfile collection.
An inability to run leaves both the last completion timestamp and last broken count unchanged.
Exit code 3 means breaks were found but the scan stopped early: the broken count is updated, the
completion timestamp is not, and unscanned chains may also be broken.
After restoring the verifier, run `ops/verify-audit.sh` and confirm the timestamp advances.

## Coverage limit

PR 2 detects row, link, sequence, hash, and head inconsistencies against the current database.
A fully recomputed chain, or a chain whose audit rows, links, and head are all removed, passes
until PR 3 compares chain heads with an independently stored off-host copy.
