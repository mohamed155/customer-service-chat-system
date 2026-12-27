#!/usr/bin/env bash
set -euo pipefail

# Nightly audit hash-chain verification. May be called from any working directory.
# Exit: 0 clean, 1 one or more broken chains, 2 verifier could not run,
#       3 broken chains found but the scan stopped early.

readonly METRIC_DIR="${NODE_EXPORTER_TEXTFILE_DIR:-/var/lib/node_exporter/textfile_collector}"
readonly METRIC_FILE="${METRIC_DIR}/audit-chain.prom"
log() { printf '[%s] %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }

# Run inside the running backend container: it is the deployed release, already has
# MIGRATION_DATABASE_URL from .env.staging, and needs no Compose interpolation under cron.
container_id=$(docker ps -q --filter label=com.docker.compose.service=backend 2>/dev/null | head -n 1 || true)
if [[ -z "$container_id" ]]; then
  log 'ERROR: no running backend container; previous metrics retained' >&2
  exit 2
fi

set +e
output=$(docker exec "$container_id" server audit verify 2>&1)
status=$?
set -e
printf '%s\n' "$output"

if [[ $status -eq 2 || $status -gt 3 ]]; then
  log "ERROR: verifier could not run (exit ${status}); previous metrics retained" >&2
  exit 2
fi

broken_count=0
if [[ $status -eq 1 || $status -eq 3 ]]; then
  broken_count=$(printf '%s\n' "$output" | awk '/^chain=/ { count++ } END { print count+0 }')
  if [[ $broken_count -eq 0 ]]; then
    log 'ERROR: verifier reported a broken result without chain records; previous metrics retained' >&2
    exit 2
  fi
fi

# Only a full scan advances the completion time; an incomplete one keeps the previous value
# (or none), so the stale alert still fires.
completed_at=""
if [[ $status -ne 3 ]]; then
  completed_at=$(date +%s)
elif [[ -f "$METRIC_FILE" ]]; then
  completed_at=$(awk '$1 == "audit_chain_verify_last_completed_timestamp_seconds" { print $2 }' "$METRIC_FILE")
fi

mkdir -p "$METRIC_DIR"
tmp_file=$(mktemp "${METRIC_FILE}.XXXXXX")
trap 'rm -f "$tmp_file"' EXIT
cat > "$tmp_file" <<METRICS
# HELP audit_chain_broken_chains Number of audit hash chains with verification failures
# TYPE audit_chain_broken_chains gauge
audit_chain_broken_chains ${broken_count}
METRICS
if [[ -n "$completed_at" ]]; then
  cat >> "$tmp_file" <<METRICS
# HELP audit_chain_verify_last_completed_timestamp_seconds Unix timestamp of the last completed audit verification
# TYPE audit_chain_verify_last_completed_timestamp_seconds gauge
audit_chain_verify_last_completed_timestamp_seconds ${completed_at}
METRICS
fi
chmod 0644 "$tmp_file"
mv -f "$tmp_file" "$METRIC_FILE"
if [[ $status -eq 3 ]]; then
  log "ERROR: scan incomplete; broken chains so far: ${broken_count}" >&2
else
  log "Verification completed; broken chains: ${broken_count}"
fi
exit "$status"
