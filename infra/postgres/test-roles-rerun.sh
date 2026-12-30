#!/usr/bin/env bash
# Regression coverage for role handover and the 0144 audit-chain function repair.
# Uses an isolated scratch database in the configured PostgreSQL server and always drops it.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
role_script="${ROLE_SCRIPT:-${repo_root}/infra/postgres/init/02-roles.sh}"
scratch_db="moh210_roles_${$}"
export POSTGRES_DB="${scratch_db}"
export APP_OWNER_PASSWORD="${APP_OWNER_PASSWORD:-moh210_owner_dev}"
export APP_RUNTIME_PASSWORD="${APP_RUNTIME_PASSWORD:-moh210_runtime_dev}"
export ROLES_REQUIRED=1
super="${POSTGRES_USER:-${PGUSER:-postgres}}"
tenant="00000000-0000-0000-0000-000000000210"
failures=0

psql_super() { PGPASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" psql -X -U "${super}" -d "$1" -v ON_ERROR_STOP=1 -At -c "$2"; }
psql_owner() { PGPASSWORD="${APP_OWNER_PASSWORD}" psql -X -U app_owner -d "${scratch_db}" -v ON_ERROR_STOP=1 -At -c "$1"; }
psql_runtime() { PGPASSWORD="${APP_RUNTIME_PASSWORD}" psql -X -U app_runtime -d "${scratch_db}" -v ON_ERROR_STOP=1 -At -c "$1"; }
run_roles() { bash "${role_script}"; }
pass() { printf 'PASS  %s\n' "$1"; }
fail() { printf 'FAIL  %s\n' "$1"; [ -n "${2:-}" ] && printf '      %s\n' "$2"; failures=$((failures + 1)); }
check_eq() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1" "got: $3; expected: $2"; fi; }

cleanup() {
  psql_super postgres "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '${scratch_db}' AND pid <> pg_backend_pid()" >/dev/null 2>&1 || true
  psql_super postgres "DROP DATABASE IF EXISTS \"${scratch_db}\"" >/dev/null 2>&1 || true
}
trap cleanup EXIT

psql_super postgres "CREATE DATABASE \"${scratch_db}\""
bash "${repo_root}/infra/postgres/init/01-extensions.sh"
run_roles
(cd "${repo_root}/backend" && DATABASE_URL="postgres://app_owner:${APP_OWNER_PASSWORD}@${PGHOST:-localhost}:${PGPORT:-5432}/${scratch_db}" sqlx migrate run)
psql_super "${scratch_db}" "INSERT INTO tenants (id,name,slug) VALUES ('${tenant}','MOH 210 scratch','moh210-scratch')"

# This inventory is deliberately queried from PostgreSQL after a full migration, excluding
# extension members and generated array/table row types. It documents every exceptional owner.
inventory="$(psql_super "${scratch_db}" "
  SELECT 'function ' || p.oid::regprocedure || ' -> ' || pg_get_userbyid(p.proowner)
    FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
   WHERE n.nspname = 'public' AND pg_get_userbyid(p.proowner) <> 'app_owner'
     AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e')
  UNION ALL
  SELECT 'relation ' || c.oid::regclass || ' -> ' || pg_get_userbyid(c.relowner)
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
   WHERE n.nspname = 'public' AND c.relkind IN ('r','p','v','m','f','S') AND pg_get_userbyid(c.relowner) <> 'app_owner'
     AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype IN ('e','a','i'))
  UNION ALL
  SELECT 'type ' || t.oid::regtype || ' -> ' || pg_get_userbyid(t.typowner)
    FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
   WHERE n.nspname = 'public' AND t.typtype IN ('e','d','c','r') AND pg_get_userbyid(t.typowner) <> 'app_owner'
     AND (t.typtype <> 'c' OR (SELECT c.relkind FROM pg_class c WHERE c.oid = t.typrelid) = 'c')
     AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_type'::regclass AND d.objid = t.oid AND d.deptype IN ('e','i'))
  ORDER BY 1")"
printf 'Fresh migrated public owner inventory (excluding extension members):\n%s\n' "${inventory:-<none>}"
expected_inventory=$'function audit_chain_append_row() -> app_platform\nfunction audit_chain_note_key() -> app_platform'
check_eq "fresh migration has only the two documented non-app_owner functions/relations/types" "${expected_inventory}" "${inventory}"

function_state() {
  psql_super "${scratch_db}" "SELECT pg_get_userbyid(proowner) || '|' || COALESCE(array_to_string(proacl, ','), '<default>') FROM pg_proc WHERE oid = 'public.$1()'::regprocedure"
}
chain_state() { psql_super "${scratch_db}" "SELECT COALESCE((SELECT last_seq FROM audit_chain_heads WHERE chain_key = '${tenant}'),0) || '|' || count(*) FROM audit_chain_links WHERE chain_key = '${tenant}'"; }
insert_audit() {
  psql_runtime "BEGIN; SELECT set_config('app.tenant_id','${tenant}',true); INSERT INTO audit_logs(action,resource_type,resource_id,tenant_id) VALUES ('moh210','regression','rerun','${tenant}'); COMMIT"
}
assert_insert_and_link() {
  before="$(chain_state)"
  before_head="${before%%|*}"
  before_count="${before#*|}"
  if ! insert_audit >"${tmp_output}" 2>&1; then fail "$1" "$(cat "${tmp_output}")"; return; fi
  links="$(chain_state)"
  head_seq="${links%%|*}"
  count="${links#*|}"
  if [ "$head_seq" -eq "$((before_head + 1))" ] && [ "$count" -eq "$((before_count + 1))" ]; then
    pass "$1 (head_seq=${before_head}->${head_seq}, links=${before_count}->${count})"
  else
    fail "$1" "head_seq=${before_head}->${head_seq}, links=${before_count}->${count} after COMMIT"
  fi
}

tmp_output="$(mktemp)"
trap 'rm -f "${tmp_output}"; cleanup' EXIT

echo '== healthy rerun'
acl_before="$(psql_super "${scratch_db}" "SELECT c.relname || '=' || COALESCE(array_to_string(c.relacl, ','), '<default>') FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname IN ('secret_keks','ai_model_prices','audit_chain_heads','audit_chain_links') ORDER BY c.relname")"
run_roles
acl_after="$(psql_super "${scratch_db}" "SELECT c.relname || '=' || COALESCE(array_to_string(c.relacl, ','), '<default>') FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname IN ('secret_keks','ai_model_prices','audit_chain_heads','audit_chain_links') ORDER BY c.relname")"
if [ "${acl_before}" = "${acl_after}" ]; then pass 'four sensitive relation ACLs unchanged by rerun'; else echo 'NOTICE: relation ACLs changed on role-script rerun:'; diff -u <(printf '%s\n' "${acl_before}") <(printf '%s\n' "${acl_after}") || true; fi
assert_insert_and_link 'runtime audit insert commits and deferred trigger appends its chain link'

echo '== damaged host repair and exact ACL restoration'
fresh_note="$(function_state audit_chain_note_key)"
fresh_append="$(function_state audit_chain_append_row)"
psql_super "${scratch_db}" "ALTER FUNCTION public.audit_chain_note_key() OWNER TO app_owner; ALTER FUNCTION public.audit_chain_append_row() OWNER TO app_owner"
if insert_audit >"${tmp_output}" 2>&1; then fail 'damaged trigger owner makes the audit insert fail'; else
  if grep -q 'new row violates row-level security policy for table "audit_chain_heads"' "${tmp_output}"; then pass 'damaged owner reproduces audit_chain_heads RLS failure'; else fail 'damaged owner reproduces the expected RLS error' "$(cat "${tmp_output}")"; fi
fi
run_roles
assert_insert_and_link 'repaired runtime audit insert commits and appends its chain link'
check_eq 'audit_chain_note_key owner and proacl restored to fresh state' "${fresh_note}" "$(function_state audit_chain_note_key)"
check_eq 'audit_chain_append_row owner and proacl restored to fresh state' "${fresh_append}" "$(function_state audit_chain_append_row)"

echo '== handover filter in isolation'
psql_super "${scratch_db}" "CREATE FUNCTION public.moh210_platform_fn() RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT 1'; ALTER FUNCTION public.moh210_platform_fn() OWNER TO app_platform; CREATE TABLE public.moh210_platform_table (id integer); ALTER TABLE public.moh210_platform_table OWNER TO app_platform; CREATE DOMAIN public.moh210_platform_type AS integer; ALTER DOMAIN public.moh210_platform_type OWNER TO app_platform; CREATE FUNCTION public.moh210_super_fn() RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT 1'; CREATE TABLE public.moh210_super_table (id integer); CREATE DOMAIN public.moh210_super_type AS integer"
run_roles
for object in 'function moh210_platform_fn()' 'table moh210_platform_table' 'domain moh210_platform_type'; do
  case "$object" in
    function*) query="SELECT pg_get_userbyid(proowner) FROM pg_proc WHERE oid='public.${object#function }'::regprocedure" ;;
    table*) query="SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid='public.${object#table }'::regclass" ;;
    domain*) query="SELECT pg_get_userbyid(typowner) FROM pg_type WHERE oid='public.${object#domain }'::regtype" ;;
  esac
  check_eq "${object} owned by app_platform remains there" 'app_platform' "$(psql_super "${scratch_db}" "${query}")"
done
check_eq 'superuser-owned function moves to app_owner' app_owner "$(psql_super "${scratch_db}" "SELECT pg_get_userbyid(proowner) FROM pg_proc WHERE oid='public.moh210_super_fn()'::regprocedure")"
check_eq 'superuser-owned table moves to app_owner' app_owner "$(psql_super "${scratch_db}" "SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid='public.moh210_super_table'::regclass")"
check_eq 'superuser-owned type moves to app_owner' app_owner "$(psql_super "${scratch_db}" "SELECT pg_get_userbyid(typowner) FROM pg_type WHERE oid='public.moh210_super_type'::regtype")"

echo '== verify-roles on a migrated database'
PGHOST="${PGHOST:-localhost}" POSTGRES_DB="${scratch_db}" POSTGRES_USER="${super}" \
  POSTGRES_PASSWORD="${POSTGRES_PASSWORD:-${PGPASSWORD:-}}" \
  APP_OWNER_PASSWORD="${APP_OWNER_PASSWORD}" APP_RUNTIME_PASSWORD="${APP_RUNTIME_PASSWORD}" \
  bash "${repo_root}/infra/postgres/verify-roles.sh"

if [ "${failures}" -eq 0 ]; then echo 'All role rerun checks passed.'; else echo "${failures} role rerun check(s) failed."; exit 1; fi
