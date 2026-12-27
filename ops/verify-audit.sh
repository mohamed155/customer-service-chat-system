#!/usr/bin/env bash
set -euo pipefail

# Nightly audit hash-chain verification and off-host checkpoint comparison. May be called from any working directory.
# Exit: 0 clean, 1 one or more broken chains, 2 verifier could not run,
#       3 broken chains found but the scan stopped early.

readonly METRIC_DIR="${NODE_EXPORTER_TEXTFILE_DIR:-/var/lib/node_exporter/textfile_collector}"
readonly METRIC_FILE="${METRIC_DIR}/audit-chain.prom"
log() { printf '[%s] %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }
work_dir=$(mktemp -d)
tmp_file=""
trap 'rm -rf "$work_dir"; rm -f "$tmp_file"' EXIT
checkpoint_file="$work_dir/checkpoints.csv"
checkpoint_incomplete=false
: > "$checkpoint_file"

if [[ -z "${BACKUP_S3_ENDPOINT:-}" || -z "${BACKUP_S3_BUCKET:-}" || \
      -z "${BACKUP_S3_ACCESS_KEY:-}" || -z "${BACKUP_S3_SECRET_KEY:-}" ]]; then
  log 'ERROR: BACKUP_S3_* checkpoint credentials are not all set; running local verification only' >&2
  checkpoint_incomplete=true
elif ! mc alias set remote "$BACKUP_S3_ENDPOINT" "$BACKUP_S3_ACCESS_KEY" "$BACKUP_S3_SECRET_KEY" >/dev/null; then
  log 'ERROR: could not configure off-host checkpoint access; running local verification only' >&2
  checkpoint_incomplete=true
else
  if checkpoint_objects=$(mc find "remote/${BACKUP_S3_BUCKET}/audit-heads/" --name '*'); then
    if [[ -z "$checkpoint_objects" ]]; then
      log 'ERROR: no off-host audit-head checkpoints found; running local verification only' >&2
      checkpoint_incomplete=true
    else
      newest_checkpoint=0
      while IFS= read -r object; do
        [[ -n "$object" ]] || continue
        stamp=${object##*/}
        if [[ ! "$stamp" =~ ^[0-9]{8}T[0-9]{6}Z$ ]]; then
          log "ERROR: malformed checkpoint object name: $object" >&2
          checkpoint_incomplete=true
          continue
        fi
        epoch=$(date -u -d "${stamp:0:8} ${stamp:9:2}:${stamp:11:2}:${stamp:13:2}" +%s 2>/dev/null || true)
        if [[ -z "$epoch" ]]; then
          log "ERROR: invalid checkpoint timestamp: $object" >&2
          checkpoint_incomplete=true
          continue
        fi
        if (( epoch > newest_checkpoint )); then newest_checkpoint=$epoch; fi
        if ! mc cat "$object" >> "$checkpoint_file"; then
          log "ERROR: failed to download checkpoint: $object" >&2
          checkpoint_incomplete=true
        fi
      done <<< "$checkpoint_objects"
      if (( newest_checkpoint == 0 )); then
        checkpoint_incomplete=true
      elif (( $(date +%s) - newest_checkpoint > 26 * 60 * 60 )); then
        log 'ERROR: newest audit-head checkpoint is older than 26 hours' >&2
        checkpoint_incomplete=true
      fi
      sort -u "$checkpoint_file" -o "$checkpoint_file" || checkpoint_incomplete=true
      if [[ ! -s "$checkpoint_file" ]]; then
        log 'ERROR: downloaded checkpoints contain no entries; running local verification only' >&2
        checkpoint_incomplete=true
      fi
    fi
  else
    log 'ERROR: failed to list off-host audit-head checkpoints; running local verification only' >&2
    checkpoint_incomplete=true
  fi
fi

# Run inside the running backend container: it is the deployed release, already has
# MIGRATION_DATABASE_URL from .env.staging, and needs no Compose interpolation under cron.
container_id=$(docker ps -q --filter label=com.docker.compose.service=backend 2>/dev/null | head -n 1 || true)
if [[ -z "$container_id" ]]; then
  log 'ERROR: no running backend container; previous metrics retained' >&2
  exit 2
fi

verify_args=(server audit verify --checkpoints -)
if $checkpoint_incomplete; then
  verify_args+=(--incomplete)
fi
set +e
output=$(docker exec -i "$container_id" "${verify_args[@]}" < "$checkpoint_file" 2>&1)
status=$?
set -e
printf '%s\n' "$output"

if [[ $status -eq 2 || $status -gt 3 ]]; then
  log "ERROR: verifier could not run (exit ${status}); previous metrics retained" >&2
  exit 2
fi

broken_count=0
if [[ $status -eq 1 || $status -eq 3 ]]; then
  broken_count=$(printf '%s\n' "$output" | awk '/^chain=/ { chains[$1]=1 } END { print length(chains)+0 }')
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
