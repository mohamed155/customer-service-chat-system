#!/usr/bin/env bash
# Regression coverage for role handover, ACL preservation, and the 0144 trigger repair.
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

psql_super() {
  if [ "$#" -eq 1 ]; then
    PGPASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" psql -X -U "${super}" -d "$1" -v ON_ERROR_STOP=1 -At
  else
    PGPASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" psql -X -U "${super}" -d "$1" -v ON_ERROR_STOP=1 -At -c "$2"
  fi
}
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
    CROSS JOIN LATERAL aclexplode(COALESCE(c.relacl, acldefault(CASE WHEN c.relkind='S' THEN 'S'::"char" ELSE 'r'::"char" END, c.relowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|function|' || n.nspname || '.' || p.oid::regprocedure || '|' || pg_get_userbyid(p.proowner)
    FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|function|' || n.nspname || '.' || p.oid::regprocedure || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
    CROSS JOIN LATERAL aclexplode(COALESCE(p.proacl, acldefault('f'::"char", p.proowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|type|' || n.nspname || '.' || t.typname || '|' || pg_get_userbyid(t.typowner)
    FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|type|' || n.nspname || '.' || t.typname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
    CROSS JOIN LATERAL aclexplode(COALESCE(t.typacl, acldefault('T'::"char", t.typowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|schema|' || n.nspname || '|' || pg_get_userbyid(n.nspowner) FROM pg_namespace n
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'acl|schema|' || n.nspname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_namespace n CROSS JOIN LATERAL aclexplode(COALESCE(n.nspacl, acldefault('n'::"char", n.nspowner))) x
   WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'owner|database|<current>' || '|' || pg_get_userbyid(d.datdba) FROM pg_database d WHERE d.datname=current_database()
  UNION ALL
  SELECT 'acl|database|<current>' || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_database d CROSS JOIN LATERAL aclexplode(COALESCE(d.datacl, acldefault('d'::"char", d.datdba))) x WHERE d.datname=current_database()
  UNION ALL
  SELECT 'acl|column|' || n.nspname || '.' || c.relname || '.' || a.attname || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid JOIN pg_namespace n ON n.oid=c.relnamespace
    CROSS JOIN LATERAL aclexplode(a.attacl) x
   WHERE a.attacl IS NOT NULL AND a.attnum>0 AND NOT a.attisdropped
     AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%'
  UNION ALL
  SELECT 'default|' || pg_get_userbyid(d.defaclrole) || '|' || COALESCE(n.nspname,'<all>') || '|' || d.defaclobjtype::text || '|' || pg_get_userbyid(x.grantee) || '|' || pg_get_userbyid(x.grantor) || '|' || x.privilege_type || '|' || x.is_grantable
    FROM pg_default_acl d LEFT JOIN pg_namespace n ON n.oid=d.defaclnamespace
    CROSS JOIN LATERAL aclexplode(d.defaclacl) x
   WHERE n.nspname IS NULL OR (n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%')
)
SELECT * FROM rows ORDER BY 1;
SQL
}

function_state() {
  psql_super "$1" "SELECT pg_get_userbyid(proowner) || '|' || COALESCE(array_to_string(proacl, ','), '<default>') FROM pg_proc WHERE oid = 'public.$2()'::regprocedure"
}
chain_state() {
  psql_super "$1" "SELECT COALESCE((SELECT last_seq FROM audit_chain_heads WHERE chain_key = '${tenant}'),0) || '|' || count(*) FROM audit_chain_links WHERE chain_key = '${tenant}'"
}
insert_audit() {
  psql_runtime "$1" "BEGIN; SELECT set_config('app.tenant_id','${tenant}',true); INSERT INTO audit_logs(action,resource_type,resource_id,tenant_id) VALUES ('moh221','regression','rerun','${tenant}'); COMMIT"
}
assert_insert_and_link() {
  local db="$1" label="$2" before before_head before_count links head_seq count
  before="$(chain_state "$db")"
  before_head="${before%%|*}"
  before_count="${before#*|}"
  if ! insert_audit "$db" >"${tmp_output}" 2>&1; then fail "$label" "$(cat "${tmp_output}")"; return; fi
  links="$(chain_state "$db")"
  head_seq="${links%%|*}"
  count="${links#*|}"
  if [ "$head_seq" -eq "$((before_head + 1))" ] && [ "$count" -eq "$((before_count + 1))" ]; then
    pass "$label (head_seq=${before_head}->${head_seq}, links=${before_count}->${count})"
  else
    fail "$label" "head_seq=${before_head}->${head_seq}, links=${before_count}->${count} after COMMIT"
  fi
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
psql_super "${fresh_db}" "INSERT INTO tenants (id,name,slug) VALUES ('${tenant}','MOH 221 scratch','moh221-scratch')"

fresh_note="$(function_state "${fresh_db}" audit_chain_note_key)"
fresh_append="$(function_state "${fresh_db}" audit_chain_append_row)"
assert_function_state() {
  local db="$1" label="$2"
  check_eq "audit_chain_note_key owner and proacl restored to fresh state after ${label}" "${fresh_note}" "$(function_state "${db}" audit_chain_note_key)"
  check_eq "audit_chain_append_row owner and proacl restored to fresh state after ${label}" "${fresh_append}" "$(function_state "${db}" audit_chain_append_row)"
}

echo '== MOH-210 audit-chain regression checks'
run_roles "${fresh_db}"
assert_function_state "${fresh_db}" 'healthy rerun'
assert_insert_and_link "${fresh_db}" 'runtime audit insert commits and deferred trigger appends its chain link'
psql_super "${fresh_db}" "ALTER FUNCTION public.audit_chain_note_key() OWNER TO app_owner; ALTER FUNCTION public.audit_chain_append_row() OWNER TO app_owner"
if insert_audit "${fresh_db}" >"${tmp_output}" 2>&1; then fail 'damaged trigger owner makes the audit insert fail'; else
  if grep -q 'new row violates row-level security policy for table "audit_chain_heads"' "${tmp_output}"; then pass 'damaged owner reproduces audit_chain_heads RLS failure'; else fail 'damaged owner reproduces the expected RLS error' "$(cat "${tmp_output}")"; fi
fi
run_roles "${fresh_db}"
assert_function_state "${fresh_db}" 'damaged-host repair'
assert_insert_and_link "${fresh_db}" 'repaired runtime audit insert commits and appends its chain link'

echo '== later revokes survive role repair'
psql_owner "${fresh_db}" 'REVOKE SELECT ON TABLE public.audit_chain_heads FROM app_platform'
run_roles "${fresh_db}"
check_eq 'rerun preserves later app_platform SELECT revoke on audit_chain_heads' f "$(psql_super "${fresh_db}" "SELECT has_table_privilege('app_platform','public.audit_chain_heads','SELECT')")"
psql_owner "${fresh_db}" 'GRANT SELECT ON TABLE public.audit_chain_heads TO app_platform'

echo '== unrelated legacy grant does not replenish later revoke'
psql_owner "${fresh_db}" 'CREATE TABLE public.moh221_legacy_acl (id integer); REVOKE INSERT ON TABLE public.moh221_legacy_acl FROM app_runtime'
psql_super "${fresh_db}" 'GRANT SELECT ON TABLE public.moh221_legacy_acl TO app_runtime'
psql_owner "${fresh_db}" 'REVOKE INSERT ON TABLE public.moh221_legacy_acl FROM app_runtime'
run_roles "${fresh_db}"
check_eq 'rerun preserves later INSERT revoke alongside unrelated bootstrap grant' f "$(psql_super "${fresh_db}" "SELECT has_table_privilege('app_runtime','public.moh221_legacy_acl','INSERT')")"
psql_owner "${fresh_db}" 'DROP TABLE public.moh221_legacy_acl'

echo '== ownership handover filter'
psql_super "${fresh_db}" "CREATE FUNCTION public.moh221_platform_fn() RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT 1'; ALTER FUNCTION public.moh221_platform_fn() OWNER TO app_platform; CREATE TABLE public.moh221_platform_table (id integer); ALTER TABLE public.moh221_platform_table OWNER TO app_platform; CREATE DOMAIN public.moh221_platform_type AS integer; ALTER DOMAIN public.moh221_platform_type OWNER TO app_platform; CREATE FUNCTION public.moh221_super_fn() RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT 1'; CREATE TABLE public.moh221_super_table (id integer); CREATE DOMAIN public.moh221_super_type AS integer"
run_roles "${fresh_db}"
for object in 'function moh221_platform_fn()' 'table moh221_platform_table' 'domain moh221_platform_type'; do
  case "$object" in
    function*) query="SELECT pg_get_userbyid(proowner) FROM pg_proc WHERE oid='public.${object#function }'::regprocedure" ;;
    table*) query="SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid='public.${object#table }'::regclass" ;;
    domain*) query="SELECT pg_get_userbyid(typowner) FROM pg_type WHERE oid='public.${object#domain }'::regtype" ;;
  esac
  check_eq "${object} owned by app_platform remains there" app_platform "$(psql_super "${fresh_db}" "${query}")"
done
check_eq 'superuser-owned function moves to app_owner' app_owner "$(psql_super "${fresh_db}" "SELECT pg_get_userbyid(proowner) FROM pg_proc WHERE oid='public.moh221_super_fn()'::regprocedure")"
check_eq 'superuser-owned table moves to app_owner' app_owner "$(psql_super "${fresh_db}" "SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid='public.moh221_super_table'::regclass")"
check_eq 'superuser-owned type moves to app_owner' app_owner "$(psql_super "${fresh_db}" "SELECT pg_get_userbyid(typowner) FROM pg_type WHERE oid='public.moh221_super_type'::regtype")"
psql_owner "${fresh_db}" 'DROP FUNCTION public.moh221_platform_fn(); DROP TABLE public.moh221_platform_table; DROP DOMAIN public.moh221_platform_type; DROP FUNCTION public.moh221_super_fn(); DROP TABLE public.moh221_super_table; DROP DOMAIN public.moh221_super_type'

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
psql_owner "${host_db}" 'CREATE TABLE public.moh221_future_acl (id integer); CREATE SEQUENCE public.moh221_future_acl_seq; REVOKE UPDATE ON TABLE public.moh221_future_acl FROM app_runtime; REVOKE USAGE ON SEQUENCE public.moh221_future_acl_seq FROM app_runtime'
run_roles "${host_db}"
table_update="$(psql_super "${host_db}" "SELECT has_table_privilege('app_runtime','public.moh221_future_acl','UPDATE')")"
sequence_usage="$(psql_super "${host_db}" "SELECT has_sequence_privilege('app_runtime','public.moh221_future_acl_seq','USAGE')")"
if [ "${table_update}" = 'f' ] && [ "${sequence_usage}" = 'f' ]; then pass 'widened host repair preserves later table and sequence revokes'; else fail 'widened host repair preserves later table and sequence revokes' "UPDATE=${table_update}; sequence USAGE=${sequence_usage}"; fi
psql_owner "${host_db}" 'DROP TABLE public.moh221_future_acl; DROP SEQUENCE public.moh221_future_acl_seq'
run_migrations "${host_db}"
snapshot "${host_db}" >"${host_snapshot}"
if cmp -s "${fresh_snapshot}" "${host_snapshot}"; then pass 'post-145 migrations preserve fresh-install ACL state'; else fail 'post-145 migrations preserve fresh-install ACL state' "$(diff -u "${fresh_snapshot}" "${host_snapshot}" || true)"; fi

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
if cmp -s "${fresh_snapshot}" "${host_snapshot}"; then pass 'pre-roles upgrade ends with fresh-install ACL state'; else fail 'pre-roles upgrade ends with fresh-install ACL state' "$(diff -u "${fresh_snapshot}" "${host_snapshot}" || true)"; fi

echo '== verify-roles on migrated database'
POSTGRES_DB="${fresh_db}" POSTGRES_USER="${super}" \
  POSTGRES_PASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" \
  APP_OWNER_PASSWORD="${APP_OWNER_PASSWORD}" APP_RUNTIME_PASSWORD="${APP_RUNTIME_PASSWORD}" \
  bash "${repo_root}/infra/postgres/verify-roles.sh"

if [ "${failures}" -eq 0 ]; then echo 'All role rerun checks passed.'; else echo "${failures} role rerun check(s) failed."; exit 1; fi
