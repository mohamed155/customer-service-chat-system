#!/usr/bin/env bash
set -euo pipefail

# Focused offline failure-path checks for backup.sh and verify-audit.sh.
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TEMP=$(mktemp -d)
trap 'rm -rf "$TEMP"' EXIT
BIN="$TEMP/bin"
mkdir -p "$BIN"
# verify-audit.sh reads checkpoint ages with `date -d`; BSD date has no such form.
if ! date -u -d '20260101 00:00:00' +%s >/dev/null 2>&1; then
  printf 'ops/test-audit-checkpoints.sh requires a date that supports -d\n' >&2
  exit 2
fi

cat > "$BIN/mc" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
case "$1" in
  alias) exit 0 ;;
  find)
    [[ "$2" == remote/test/audit-heads/ ]] || exit 8
    printf '%s\n' "$2" > "$MC_FIND_PATH_FILE"
    case "${MC_MODE:-good}" in
      list-fail) exit 1 ;;
      none) exit 0 ;;
      stale) printf '%s\n' remote/test/audit-heads/20000101T000000Z ;;
      *) printf 'remote/test/audit-heads/%s\n' "$(date -u +%Y%m%dT%H%M%SZ)" ;;
    esac ;;
  cat)
    if [[ "${MC_MODE:-good}" == download-fail ]]; then exit 1; fi
    if [[ "${MC_MODE:-good}" == malformed ]]; then
      printf 'not-a-checkpoint\n'
    else
      printf '00000000-0000-0000-0000-000000000001,1,%064d\n' 0
    fi ;;
  cp)
    if [[ "${MC_MODE:-good}" == upload-fail && "$3" == *audit-heads/* ]]; then exit 1; fi
    exit 0 ;;
  ls) touch "$MC_LS_CALLED"; exit 0 ;;
  *) exit 1 ;;
esac
STUB
cat > "$BIN/docker" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
if [[ "$1" == ps ]]; then printf 'container-id\n'; exit 0; fi
if [[ "$1" == exec ]]; then
  case " $* " in
    *" --incomplete "*) [[ "$VERIFY_EXPECT_INCOMPLETE" == true ]] || exit 9 ;;
    *) [[ "$VERIFY_EXPECT_INCOMPLETE" == false ]] || exit 9 ;;
  esac
  touch "$DOCKER_CALLED"
  cat > "$DOCKER_INPUT"
  if [[ "${MC_MODE:-}" == malformed ]]; then
    grep -qx 'not-a-checkpoint' "$DOCKER_INPUT" || exit 10
  fi
  if [[ "${MC_MODE:-}" == good ]]; then
    grep -q ',1,' "$DOCKER_INPUT" || exit 11
    printf 'audit chain verification passed\n'
    exit 0
  fi
  printf 'audit verification could not run (stub)\n'
  exit 2
fi
exit 1
STUB
cat > "$BIN/getent" <<'STUB'
#!/usr/bin/env bash
if [[ "$2" == minio ]]; then printf '192.0.2.1 minio\n'; else printf '192.0.2.2 backup\n'; fi
STUB
cat > "$BIN/psql" <<'STUB'
#!/usr/bin/env bash
if [[ "${PG_MODE:-good}" == checkpoint-read-fail && "$*" == *"audit_chain_heads"* ]]; then exit 1; fi
if [[ "$*" == *"pg_roles"* ]]; then printf 't\n'; else printf '00000000-0000-0000-0000-000000000001,1,%064d\n' 0; fi
STUB
cat > "$BIN/pg_dump" <<'STUB'
#!/usr/bin/env bash
touch "$PG_DUMP_CALLED"
printf 'dump-bytes\n'
STUB
cat > "$BIN/age" <<'STUB'
#!/usr/bin/env bash
cat
STUB
cat > "$BIN/nice" <<'STUB'
#!/usr/bin/env bash
shift 2
exec "$@"
STUB
cat > "$BIN/ionice" <<'STUB'
#!/usr/bin/env bash
shift 4
exec "$@"
STUB
chmod +x "$BIN"/*

assert_verify() {
  local label=$1 mode=$2 expected_incomplete=$3 expected_status=$4 without_credentials=${5:-false}
  local case_dir="$TEMP/verify-$label"
  mkdir -p "$case_dir/metrics"
  rm -f "$TEMP/docker-called" "$TEMP/docker-input" "$TEMP/mc-find-path"
  local env_args=("PATH=$BIN:$PATH" "MC_MODE=$mode" "NODE_EXPORTER_TEXTFILE_DIR=$case_dir/metrics"
    "DOCKER_CALLED=$TEMP/docker-called" "DOCKER_INPUT=$TEMP/docker-input"
    "MC_FIND_PATH_FILE=$TEMP/mc-find-path" "VERIFY_EXPECT_INCOMPLETE=$expected_incomplete"
    "MC_LS_CALLED=$TEMP/mc-ls-called")
  if [[ "$without_credentials" != true ]]; then
    env_args+=(BACKUP_S3_ENDPOINT=http://backup:9000 BACKUP_S3_BUCKET=test
      BACKUP_S3_ACCESS_KEY=test BACKUP_S3_SECRET_KEY=test)
  fi
  local status=0
  env -i "${env_args[@]}" /bin/bash "$ROOT/ops/verify-audit.sh" >/dev/null 2>&1 || status=$?
  [[ $status -eq "$expected_status" && -f "$TEMP/docker-called" ]] || {
    printf 'verify-audit case failed: %s (status %s)\n' "$label" "$status" >&2
    exit 1
  }
  if [[ "$without_credentials" != true ]]; then
    [[ "$(cat "$TEMP/mc-find-path")" == remote/test/audit-heads/ ]] || {
      printf 'verify-audit listed wrong checkpoint path: %s\n' "$label" >&2
      exit 1
    }
  fi
}

assert_verify good good false 0
assert_verify credentials good true 2 true
assert_verify listing list-fail true 2
assert_verify empty none true 2
assert_verify download download-fail true 2
assert_verify stale stale true 2
assert_verify malformed malformed false 2

run_backup_failure() {
  local label=$1 mc_mode=$2 pg_mode=$3
  local case_dir="$TEMP/backup-$label"
  mkdir -p "$case_dir/metrics"
  rm -f "$TEMP/pg-dump-called" "$TEMP/mc-ls-called" "$case_dir/metrics/backup.prom"
  local output_file="$case_dir/output.log"
  local status=0
  env PATH="$BIN:$PATH" MC_MODE="$mc_mode" PG_MODE="$pg_mode" \
    PG_DUMP_CALLED="$TEMP/pg-dump-called" NODE_EXPORTER_TEXTFILE_DIR="$case_dir/metrics" \
    MC_LS_CALLED="$TEMP/mc-ls-called" \
    BACKUP_S3_ENDPOINT=http://backup:9000 BACKUP_S3_BUCKET=test BACKUP_S3_ACCESS_KEY=test \
    BACKUP_S3_SECRET_KEY=test BACKUP_AGE_PUBLIC_KEY=test APP_S3_ENDPOINT=http://minio:9000 \
    APP_S3_BUCKET=app APP_S3_ACCESS_KEY=test APP_S3_SECRET_KEY=test PGUSER=postgres \
    /bin/bash "$ROOT/ops/backup.sh" --target db >"$output_file" 2>&1 || status=$?
  [[ $status -ne 0 && -f "$TEMP/pg-dump-called" ]] || {
    printf 'backup checkpoint failure stopped/failed to report backup: %s (status %s)\n' "$label" "$status" >&2
    exit 1
  }
  [[ -f "$TEMP/mc-ls-called" && ! -f "$case_dir/metrics/backup.prom" ]] || {
    printf 'backup checkpoint failure wrote success metric or skipped pruning: %s\n' "$label" >&2
    exit 1
  }
  if grep -q 'Backup completed successfully' "$output_file"; then
    printf 'backup checkpoint failure logged success: %s\n' "$label" >&2
    exit 1
  fi
}

run_backup_failure checkpoint-read-fail good checkpoint-read-fail
run_backup_failure checkpoint-upload-fail upload-fail good
printf 'audit checkpoint shell failure paths passed\n'
