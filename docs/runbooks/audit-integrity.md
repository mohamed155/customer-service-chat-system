# Audit Integrity

## Signals

`AuditChainBroken` means the nightly verifier found a broken link, head, audit row, or off-host
checkpoint mismatch. The alert
includes no tenant labels. `AuditChainVerificationStale` means the last successful or broken
verification is older than 26 hours, or the metric is absent while the node exporter host has
been up for over 26 hours. A fresh host is allowed one initial run window before an absent metric
alerts.

The host cron entry is in [Backup and restore](backup-restore.md). The verifier downloads every
checkpoint from `audit-heads/`, de-duplicates lines, and supplies them to the running backend
container over stdin. The backend receives no backup credentials. Logs are written to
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

For `chain tables were altered` (reported under the all-zero chain key), a chain table or column was
replaced, retyped or given a child table: treat it as tampering. No chain is checked in that run.

For `audit row has an invalid timestamp` or `chain could not be verified`, preserve the reported
chain key and any row evidence, then check timestamp values and database errors with the database owner.

## Investigate stale verification

Check the host cron entry, `/var/log/verify-audit.log`, that a backend container is running
and has `MIGRATION_DATABASE_URL`, that `BACKUP_S3_*` credentials are available to the host
script, and node-exporter textfile collection. Missing credentials, failed listing/download,
malformed checkpoint data, no checkpoints, or a newest checkpoint older than 26 hours make the
run incomplete. The verifier still performs the local chain walk, but does not advance the
completed timestamp. Exit 2 means the run was incomplete without a reported break; exit 3 means
breaks were found during an incomplete run.
An inability to run leaves both the last completion timestamp and last broken count unchanged.
Exit code 3 means breaks were found but the scan stopped early: the broken count is updated, the
completion timestamp is not, and unscanned chains may also be broken.
After restoring the verifier, run `ops/verify-audit.sh` and confirm the timestamp advances.

## Coverage limit

The local walk detects row, link, sequence, hash, and head inconsistencies. Off-host checkpoints
also detect a fully recomputed chain, a removed tail whose live head was rewritten, and a chain
whose rows, links, and head were all removed. Rows appended since the newest checkpoint are not
covered until the next successful backup. Only tampering at or before the newest checkpoint is
detected (or a wholly missing chain represented by a checkpoint); later history can be rewritten
consistently until the next checkpoint. An attacker who can change both the database and the
checkpoint bucket can replace the evidence; enable bucket versioning or object lock and restrict
bucket credentials to reduce that risk.

When a restore of an older backup replaces the live database, move newer checkpoints out of `audit-heads/` to a superseded
prefix and record why and which timestamps were moved. Never delete them. See the restore
procedure in [Backup and restore](backup-restore.md).
