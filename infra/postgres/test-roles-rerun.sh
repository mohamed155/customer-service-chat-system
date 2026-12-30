#!/usr/bin/env bash
# Regression coverage for role handover, relation ACL preservation, and the 0144 trigger repair.
# Uses isolated scratch databases and always drops them. Requires psql, sqlx-cli, a PostgreSQL
# superuser via PGHOST/PGPORT/POSTGRES_USER/POSTGRES_PASSWORD, and both app role passwords.
set -euo pipefail

export PGHOST="${PGHOST:-localhost}"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
role_script="${ROLE_SCRIPT:-${repo_root}/infra/postgres/init/02-roles.sh}"
prefix="moh221_${$}"
fresh_db="${prefix}_fresh"
host_db="${prefix}_host"
prerole_db="${prefix}_prerole"
export POSTGRES_DB="${fresh_db}"
if [ -n "${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" ]; then export PGPASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}"; fi
: "${APP_OWNER_PASSWORD:?APP_OWNER_PASSWORD is required}"
: "${APP_RUNTIME_PASSWORD:?APP_RUNTIME_PASSWORD is required}"
export APP_OWNER_PASSWORD APP_RUNTIME_PASSWORD ROLES_REQUIRED=1
super="${POSTGRES_USER:-${PGUSER:-postgres}}"
tenant="00000000-0000-0000-0000-000000000221"
failures=0
tmp_output="$(mktemp)"
fresh_snapshot="$(mktemp)"
host_snapshot="$(mktemp)"
synthetic_snapshot="$(mktemp)"

psql_super() { PGPASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" psql -X -U "${super}" -d "$1" -v ON_ERROR_STOP=1 -At -c "$2"; }
psql_owner() { PGPASSWORD="${APP_OWNER_PASSWORD}" psql -X -U app_owner -d "$1" -v ON_ERROR_STOP=1 -At -c "$2"; }
psql_runtime() { PGPASSWORD="${APP_RUNTIME_PASSWORD}" psql -X -U app_runtime -d "$1" -v ON_ERROR_STOP=1 -At -c "$2"; }
run_roles() { POSTGRES_DB="$1" bash "${role_script}"; }
run_migrations() {
  local db="$1" target="${2:-}"
  (cd "${repo_root}/backend" && PGPASSWORD="${APP_OWNER_PASSWORD}" DATABASE_URL="postgres://app_owner@${PGHOST}:${PGPORT:-5432}/${db}" \
    sqlx migrate run ${target:+--target-version "$target"})
}
pass() { printf 'PASS  %s\n' "$1"; }
fail() { printf 'FAIL  %s\n' "$1"; [ -n "${2:-}" ] && printf '      %s\n' "$2"; failures=$((failures + 1)); }
check_eq() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1" "got: $3; expected: $2"; fi; }

cleanup_db() {
  local db="$1"
  psql_super postgres "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '${db}' AND pid <> pg_backend_pid()" >/dev/null 2>&1 || true
  psql_super postgres "DROP DATABASE IF EXISTS \"${db}\"" >/dev/null 2>&1 || true
}
cleanup() {
  cleanup_db "${fresh_db}"
  cleanup_db "${host_db}"
  cleanup_db "${prerole_db}"
  rm -f "${tmp_output}" "${fresh_snapshot}" "${host_snapshot}" "${synthetic_snapshot}"
}
trap cleanup EXIT

# Canonical catalog snapshot: owners and sorted ACL tuples, never ACL array text. System schemas
# are excluded. Missing ACLs are expanded from PostgreSQL defaults so fresh implicit ACLs compare
# to equivalent explicit ACLs. Column ACLs and per-role default ACLs are included too.
snapshot() {
  local db="$1"
  psql_super "${db}" <<'SQL'
WITH rows AS (
  SELECT 'owner|' || 'relation|' || n.nspname || '.' || c.relname || '|' || pg_get_userbyid(c.relowner)
    FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|relation|' || n.nspname || '.' || c.relname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
    CROSS JOIN LATERAL aclexplode(COALESCE(c.relacl, acldefault(CASE WHEN c.relkind='S' THEN 'S' ELSE 'r' END, c.relowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|function|' || n.nspname || '.' || p.oid::regprocedure || '|' || pg_get_userbyid(p.proowner)
    FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|function|' || n.nspname || '.' || p.oid::regprocedure || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
    CROSS JOIN LATERAL aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|type|' || n.nspname || '.' || t.typname || '|' || pg_get_userbyid(t.typowner)
    FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|type|' || n.nspname || '.' || t.typname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
    CROSS JOIN LATERAL aclexplode(COALESCE(t.typacl, acldefault('T', t.typowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|schema|' || n.nspname || '|' || pg_get_userbyid(n.nspowner) FROM pg_namespace n
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|schema|' || n.nspname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_namespace n CROSS JOIN LATERAL aclexplode(COALESCE(n.nspacl, acldefault('n', n.nspowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|database|' || d.datname || '|' || pg_get_userbyid(d.datdba) FROM pg_database d WHERE d.datname=current_database()
  UNION ALL
  SELECT 'acl|database|' || d.datname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_database d CROSS JOIN LATERAL aclexplode(COALESCE(d.datacl, acldefault('d', d.datdba))) x WHERE d.datname=current_database()
  UNION ALL
  SELECT 'acl|column|' || n.nspname || '.' || c.relname || '.' || a.attname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid JOIN pg_namespace n ON n.oid=c.relnamespace
    CROSS JOIN LATERAL aclexplode(a.attacl) x
   WHERE a.attacl IS NOT NULL AND a.attnum>0 AND NOT a.attisdropped
     AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'default|' || pg_get_userbyid(d.defaclrole) || '|' || COALESCE(n.nspname,'<all>') || '|' || d.defaclobjtype || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_default_acl d LEFT JOIN pg_namespace n ON n.oid=d.defaclnamespace
    CROSS JOIN LATERAL aclexplode(d.defaclacl) x
   WHERE n.nspname IS NULL OR (n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%')
)
SELECT row FROM rows ORDER BY row;
SQL
}

new_db() { psql_super postgres "CREATE DATABASE \"$1\""; }
init_empty() {
  local db="$1"
  new_db "${db}"
  POSTGRES_DB="${db}" bash "${repo_root}/infra/postgres/init/01-extensions.sh"
  run_roles "${db}"
}

echo '== fresh install and canonical post-migration ACL snapshot'
init_empty "${fresh_db}"
run_migrations "${fresh_db}"
snapshot "${fresh_db}" >"${fresh_snapshot}"
pass 'fresh install snapshot captured after migrations'

echo '== healthy rerun and future revoke upgrade simulation'
new_db "${host_db}"
POSTGRES_DB="${host_db}" bash "${repo_root}/infra/postgres/init/01-extensions.sh"
run_roles "${host_db}"
run_migrations "${host_db}" 145
snapshot "${host_db}" >"${host_snapshot}"
run_roles "${host_db}"
snapshot "${host_db}" >"${synthetic_snapshot}"
if cmp -s "${host_snapshot}" "${synthetic_snapshot}"; then pass 'healthy rerun preserves the version-145 ACL snapshot'; else fail 'healthy rerun preserves the version-145 ACL snapshot'; fi
psql_super "${host_db}" 'GRANT SELECT,INSERT,UPDATE,DELETE ON ALL TABLES IN SCHEMA public TO app_runtime, app_platform; GRANT USAGE,SELECT ON ALL SEQUENCES IN SCHEMA public TO app_runtime, app_platform'
if cmp -s "${host_snapshot}" <(snapshot "${host_db}"); then fail 'old blanket grants widen the version-145 ACL snapshot'; else pass 'old blanket grants widen the version-145 ACL snapshot'; fi
run_roles "${host_db}"
snapshot "${host_db}" >"${synthetic_snapshot}"
if cmp -s "${host_snapshot}" "${synthetic_snapshot}"; then pass 'widened host is repaired exactly to its version-145 ACL snapshot'; else fail 'widened host is repaired exactly to its version-145 ACL snapshot'; fi
run_migrations "${host_db}"
snapshot "${host_db}" >"${host_snapshot}"
if cmp -s "${fresh_snapshot}" "${host_snapshot}"; then pass 'post-145 migrations preserve fresh-install ACL state'; else fail 'post-145 migrations preserve fresh-install ACL state'; fi

echo '== drift canary'
psql_owner "${fresh_db}" 'CREATE TABLE public.moh221_drift (id integer); CREATE SEQUENCE public.moh221_drift_seq; REVOKE INSERT, UPDATE ON TABLE public.moh221_drift FROM app_runtime, app_platform; REVOKE USAGE ON SEQUENCE public.moh221_drift_seq FROM app_runtime, app_platform'
snapshot "${fresh_db}" >"${host_snapshot}"
run_roles "${fresh_db}"
snapshot "${fresh_db}" >"${synthetic_snapshot}"
if cmp -s "${host_snapshot}" "${synthetic_snapshot}"; then pass 'rerun preserves explicit revoke drift on new objects'; else fail 'rerun preserves explicit revoke drift on new objects'; fi
psql_owner "${fresh_db}" 'DROP TABLE public.moh221_drift; DROP SEQUENCE public.moh221_drift_seq'

echo '== pre-roles database with superuser-owned serial sequence'
new_db "${prerole_db}"
POSTGRES_DB="${prerole_db}" bash "${repo_root}/infra/postgres/init/01-extensions.sh"
(cd "${repo_root}/backend" && PGPASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" DATABASE_URL="postgres://${super}@${PGHOST}:${PGPORT:-5432}/${prerole_db}" sqlx migrate run --target-version 65)
psql_super "${prerole_db}" 'CREATE TABLE public.moh221_prerole_serial (id serial PRIMARY KEY)'
run_roles "${prerole_db}"
sequence_name="$(psql_super "${prerole_db}" "SELECT pg_get_serial_sequence('public.moh221_prerole_serial','id')")"
if psql_runtime "${prerole_db}" "SELECT nextval('${sequence_name}')" >/dev/null 2>&1; then pass 'pre-roles handover grants runtime access to superuser-owned serial sequence'; else fail 'pre-roles handover grants runtime access to superuser-owned serial sequence'; fi
psql_super "${prerole_db}" 'DROP TABLE public.moh221_prerole_serial'
run_migrations "${prerole_db}"
snapshot "${prerole_db}" >"${host_snapshot}"
if cmp -s "${fresh_snapshot}" "${host_snapshot}"; then pass 'pre-roles upgrade ends with fresh-install ACL state'; else fail 'pre-roles upgrade ends with fresh-install ACL state'; fi

if [ "${failures}" -eq 0 ]; then echo 'All role rerun checks passed.'; else echo "${failures} role rerun check(s) failed."; exit 1; fi
