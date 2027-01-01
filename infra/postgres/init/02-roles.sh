#!/bin/bash
# Creates the two application roles that make Row-Level Security meaningful (ADR-004 section 3):
# RLS does nothing if the app connects as a superuser or as the table owner.
#
#   app_owner    owns the database, the public schema and every table; runs migrations
#                (`server migrate` with MIGRATION_DATABASE_URL). Not a superuser.
#   app_runtime  what the running application connects as (DATABASE_URL): DML only, cannot create
#                or alter anything, owns nothing, NOBYPASSRLS.
#
#   app_platform owns the audited cross-tenant functions (schema `xtenant`, ADR-004 section 2 and 3):
#                NOLOGIN, so nobody connects as it, and BYPASSRLS, so a function it owns still sees
#                rows once Row-Level Security is forced. It exists because FORCE ROW LEVEL SECURITY
#                applies to the table owner too: a function owned by app_owner would return nothing.
#
# The bootstrap superuser (POSTGRES_USER) stays for administration only.
#
# Where it runs (it is idempotent, so running it again is safe):
#   - docker-entrypoint-initdb.d, once, on first start of an empty volume (after 01-extensions.sh);
#   - CI, against the plain Postgres service container (PGHOST/PGPASSWORD set, ROLES_REQUIRED=1);
#   - an existing database, e.g. a local volume created before the roles existed or staging:
#       docker compose ... exec -T -e ROLES_REQUIRED=1 postgres bash -s < infra/postgres/init/02-roles.sh
#     On an existing database it hands superuser-created objects in `public` to app_owner, grants
#     standard access only to untouched relations, and repairs the frozen set of historic table
#     revokes. It also repairs ownership and execution grants for the audit-chain SECURITY DEFINER
#     triggers after migration 0144.
#
# Passwords come from the environment (.env, see .env.example). There are deliberately no
# defaults: if either is unset the roles are NOT created, so a stack started without them never
# gets an account with a well-known password. With ROLES_REQUIRED=1 that is an error instead.
set -euo pipefail

if [ -z "${APP_OWNER_PASSWORD:-}" ] || [ -z "${APP_RUNTIME_PASSWORD:-}" ]; then
  if [ "${ROLES_REQUIRED:-0}" = "1" ]; then
    echo "02-roles.sh: APP_OWNER_PASSWORD and APP_RUNTIME_PASSWORD must be set." >&2
    exit 1
  fi
  echo "02-roles.sh: APP_OWNER_PASSWORD / APP_RUNTIME_PASSWORD are not set; skipping role creation." >&2
  echo "02-roles.sh: copy .env.example to .env and start the stack with --env-file .env," >&2
  echo "02-roles.sh: then recreate the volume (docker compose down -v) to create the roles." >&2
  exit 0
fi

# Variables are passed to psql with -v and quoted by psql (:'name' literals, :"name" identifiers),
# so passwords and database names containing quotes cannot break out of the statement. psql does
# not interpolate inside DO blocks, so the passwords are handed to them through set_config.
psql -v ON_ERROR_STOP=1 \
     -v owner_password="${APP_OWNER_PASSWORD}" \
     -v runtime_password="${APP_RUNTIME_PASSWORD}" \
     -v dbname="${POSTGRES_DB}" \
     --username "${POSTGRES_USER}" --dbname "${POSTGRES_DB}" <<-'SQL'
	SELECT set_config('roles.owner_password', :'owner_password', false),
	       set_config('roles.runtime_password', :'runtime_password', false) \g /dev/null

	DO $$
	DECLARE
	  r text;
	BEGIN
	  FOREACH r IN ARRAY ARRAY['app_owner', 'app_runtime'] LOOP
	    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
	      EXECUTE format('CREATE ROLE %I LOGIN', r);
	    END IF;
	    -- Re-applied on every run, so an existing role can never keep elevated attributes.
	    EXECUTE format(
	      'ALTER ROLE %I LOGIN PASSWORD %L NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS',
	      r,
	      current_setting(CASE r WHEN 'app_owner' THEN 'roles.owner_password'
	                             ELSE 'roles.runtime_password' END));
	  END LOOP;
	END
	$$;

	SELECT set_config('roles.owner_password', '', false),
	       set_config('roles.runtime_password', '', false) \g /dev/null

	-- app_platform: no password, no login. Only BYPASSRLS needs a superuser, which is why this lives
	-- here and not in a migration. Attributes are re-applied on every run.
	DO $$
	BEGIN
	  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_platform') THEN
	    CREATE ROLE app_platform NOLOGIN;
	  END IF;
	  ALTER ROLE app_platform NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION BYPASSRLS;
	END
	$$;

	-- Migrations (app_owner) create the functions as app_platform with SET LOCAL ROLE, and tests
	-- drop to app_runtime to check what it can see. SET without INHERIT: being a member never
	-- gives app_owner the other role's privileges (so not BYPASSRLS either).
	GRANT app_platform TO app_owner WITH INHERIT FALSE, SET TRUE;
	GRANT app_runtime TO app_owner WITH INHERIT FALSE, SET TRUE;

	-- app_owner owns the database and the schema, so migrations need no superuser rights.
	ALTER DATABASE :"dbname" OWNER TO app_owner;
	ALTER SCHEMA public OWNER TO app_owner;

	-- Nobody gets anything by default; grant explicitly.
	REVOKE ALL ON DATABASE :"dbname" FROM PUBLIC;
	REVOKE ALL ON SCHEMA public FROM PUBLIC;
	GRANT CONNECT ON DATABASE :"dbname" TO app_runtime;
	GRANT USAGE ON SCHEMA public TO app_runtime, app_platform;

	-- An existing database (created before the roles, by the superuser): hand its objects to
	-- app_owner. Extension members (pgvector, pg_trgm, citext) stay with the extension. Indexes
	-- and sequences owned by a table follow the table. A fresh database has nothing to move.
	DO $$
	DECLARE
	  obj record;
	BEGIN
	  FOR obj IN
	    SELECT c.oid, c.relkind,
	           format('%I.%I', n.nspname, c.relname) AS name
	    FROM pg_class c
	    JOIN pg_namespace n ON n.oid = c.relnamespace
	    WHERE n.nspname = 'public'
	      AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
	      AND c.relowner IN (SELECT oid FROM pg_roles WHERE rolsuper)
	      AND NOT EXISTS (SELECT 1 FROM pg_depend d
	                      WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
	                        AND d.deptype IN ('e', 'a', 'i'))
	  LOOP
	    EXECUTE format('ALTER %s %s OWNER TO app_owner',
	                   CASE obj.relkind WHEN 'S' THEN 'SEQUENCE'
	                                    WHEN 'v' THEN 'VIEW'
	                                    WHEN 'm' THEN 'MATERIALIZED VIEW'
	                                    WHEN 'f' THEN 'FOREIGN TABLE'
	                                    ELSE 'TABLE' END,
	                   obj.name);
	  END LOOP;

	  FOR obj IN
	    SELECT p.oid::regprocedure AS sig, p.prokind
	    FROM pg_proc p
	    JOIN pg_namespace n ON n.oid = p.pronamespace
	    WHERE n.nspname = 'public'
	      AND p.proowner IN (SELECT oid FROM pg_roles WHERE rolsuper)
	      AND NOT EXISTS (SELECT 1 FROM pg_depend d
	                      WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid
	                        AND d.deptype = 'e')
	  LOOP
	    EXECUTE format('ALTER %s %s OWNER TO app_owner',
	                   CASE obj.prokind WHEN 'p' THEN 'PROCEDURE'
	                                    WHEN 'a' THEN 'AGGREGATE'
	                                    ELSE 'FUNCTION' END,
	                   obj.sig);
	  END LOOP;

	  -- Enums, domains, ranges and standalone composite types. Array types and table row types follow their owner.
	  FOR obj IN
	    SELECT t.oid::regtype AS name, t.typtype
	    FROM pg_type t
	    JOIN pg_namespace n ON n.oid = t.typnamespace
	    WHERE n.nspname = 'public'
	      AND t.typowner IN (SELECT oid FROM pg_roles WHERE rolsuper)
	      AND t.typtype IN ('e', 'd', 'c', 'r')
	      AND (t.typtype <> 'c' OR (SELECT c.relkind FROM pg_class c WHERE c.oid = t.typrelid) = 'c')
	      AND NOT EXISTS (SELECT 1 FROM pg_depend d
	                      WHERE d.classid = 'pg_type'::regclass AND d.objid = t.oid
	                        AND d.deptype IN ('e', 'i'))
	  LOOP
	    EXECUTE format('ALTER %s %s OWNER TO app_owner',
	                   CASE obj.typtype WHEN 'd' THEN 'DOMAIN' ELSE 'TYPE' END,
	                   obj.name);
	  END LOOP;
	END
	$$;

	-- Migration 0144 needs these SECURITY DEFINER triggers to bypass forced RLS. A prior version
	-- of this script transferred them to app_owner; a no-owner restore can leave them superuser-owned
	-- and the handover above also transfers those. Repair both states, and restore migration 0144's
	-- explicit ACL after ALTER OWNER removes app_owner's owner grant. Fresh/pre-0144 DBs do nothing.
	DO $$
	BEGIN
	  IF to_regprocedure('public.audit_chain_note_key()') IS NOT NULL THEN
	    ALTER FUNCTION public.audit_chain_note_key() OWNER TO app_platform;
	    SET LOCAL ROLE app_platform;
	    REVOKE ALL ON FUNCTION public.audit_chain_note_key() FROM PUBLIC, app_runtime;
	    GRANT EXECUTE ON FUNCTION public.audit_chain_note_key() TO app_owner;
	    RESET ROLE;
	  END IF;
	  IF to_regprocedure('public.audit_chain_append_row()') IS NOT NULL THEN
	    ALTER FUNCTION public.audit_chain_append_row() OWNER TO app_platform;
	    SET LOCAL ROLE app_platform;
	    REVOKE ALL ON FUNCTION public.audit_chain_append_row() FROM PUBLIC, app_runtime;
	    GRANT EXECUTE ON FUNCTION public.audit_chain_append_row() TO app_owner;
	    RESET ROLE;
	  END IF;
	END
	$$;

	-- Migrations 0066/0067 cover pre-role databases and default privileges cover later objects.
	-- For a pre-role database whose objects were handed over above, grant only relations that have
	-- never had an explicit ACL. A migration REVOKE makes relacl non-NULL, which preserves it.
	DO $$
	DECLARE
	  obj record;
	BEGIN
	  SET LOCAL ROLE app_owner;
	  FOR obj IN
	    SELECT c.relkind, format('%I.%I', n.nspname, c.relname) AS name
	    FROM pg_class c
	    JOIN pg_namespace n ON n.oid = c.relnamespace
	    WHERE n.nspname = 'public'
	      AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
	      AND c.relowner = 'app_owner'::regrole
	      AND c.relacl IS NULL
	      AND NOT EXISTS (SELECT 1 FROM pg_depend d
	                      WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
	                        AND d.deptype = 'e')
	  LOOP
	    EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %s TO app_runtime, app_platform', obj.name);
	  END LOOP;

	  -- Table-owned and identity sequences are not transferred in the ownership loop above.
	  FOR obj IN
	    SELECT format('%I.%I', n.nspname, c.relname) AS name
	    FROM pg_class c
	    JOIN pg_namespace n ON n.oid = c.relnamespace
	    WHERE n.nspname = 'public'
	      AND c.relkind = 'S'
	      AND c.relowner = 'app_owner'::regrole
	      AND c.relacl IS NULL
	      AND NOT EXISTS (SELECT 1 FROM pg_depend d
	                      WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
	                        AND d.deptype = 'e')
	  LOOP
	    EXECUTE format('GRANT USAGE, SELECT ON SEQUENCE %s TO app_runtime, app_platform', obj.name);
	  END LOOP;
	  RESET ROLE;
	END
	$$;

	-- Before migration 0066, existing objects were still owned/granted by the bootstrap superuser.
	-- Convert those legacy grants to the app_owner grantor once, while preserving the historical
	-- standard DML baseline. Do not normalize them on role-aware databases: unrelated surviving
	-- legacy ACL entries must not cause a later owner revoke to be granted back.
	DO $$
	DECLARE
	  obj record;
	  grantor_name text;
	  has_legacy_grant boolean;
	  pre_roles_database boolean;
	BEGIN
	  IF to_regclass('public._sqlx_migrations') IS NULL THEN
	    pre_roles_database := true;
	  ELSE
	    EXECUTE 'SELECT NOT EXISTS (SELECT 1 FROM public._sqlx_migrations WHERE version >= 66 AND success)'
	      INTO pre_roles_database;
	  END IF;
	  IF NOT pre_roles_database THEN
	    RETURN;
	  END IF;

	  FOR obj IN
	    SELECT c.oid, c.relkind, format('%I.%I', n.nspname, c.relname) AS name
	    FROM pg_class c
	    JOIN pg_namespace n ON n.oid = c.relnamespace
	    WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
	      AND c.relowner = 'app_owner'::regrole
	      AND NOT EXISTS (SELECT 1 FROM pg_depend d
	                      WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
	                        AND d.deptype IN ('e', 'a', 'i'))
	  LOOP
	    has_legacy_grant := false;
	    FOR grantor_name IN
	      SELECT DISTINCT grantor.rolname
	      FROM pg_class c
	      CROSS JOIN LATERAL aclexplode(c.relacl) acl
	      JOIN pg_roles grantee ON grantee.oid = acl.grantee
	      JOIN pg_roles grantor ON grantor.oid = acl.grantor AND grantor.rolsuper
	      WHERE c.oid = obj.oid AND grantee.rolname IN ('app_runtime', 'app_platform')
	    LOOP
	      has_legacy_grant := true;
	      IF obj.relkind = 'S' THEN
	        EXECUTE format('REVOKE ALL PRIVILEGES ON SEQUENCE %s FROM app_runtime, app_platform GRANTED BY %I', obj.name, grantor_name);
	      ELSE
	        EXECUTE format('REVOKE ALL PRIVILEGES ON TABLE %s FROM app_runtime, app_platform GRANTED BY %I', obj.name, grantor_name);
	      END IF;
	    END LOOP;

	    IF has_legacy_grant THEN
	      SET LOCAL ROLE app_owner;
	      IF obj.relkind = 'S' THEN
	        EXECUTE format('GRANT USAGE, SELECT ON SEQUENCE %s TO app_runtime, app_platform', obj.name);
	      ELSE
	        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE %s TO app_runtime, app_platform', obj.name);
	      END IF;
	      RESET ROLE;
	    END IF;
	  END LOOP;
	END
	$$;

	-- ACL audit of every REVOKE in backend/migrations (SQLx versions below):
	--   * relation ACLs: 0076 secret_keks; 0103 ai_model_prices; 0143 audit_chain_heads/links.
	--     Subtract only the privileges the old blanket relation grants added beyond the migration ACL.
	--   * schema ACLs: 0067 xtenant and 0144/0145 public. This script never grants CREATE on
	--     either schema or changes xtenant's ACL; its public schema changes only revoke PUBLIC.
	--   * function ACLs: 0068, 0070, 0071, 0074, 0076, 0082, 0098, 0100, 0105, 0109, 0110,
	--     0112, 0114, 0116-0118, 0122, 0126, 0128, 0133, 0144, 0145 and 0151. The blanket grants
	--     were relation/sequence-only, so these stay intact; the 0144 trigger functions are
	--     explicitly repaired above because ownership transfer changes their owner ACL entry.
	--   * default function ACL: 0067, owned by app_platform; this script never alters it.
	-- This list repairs only historically widened ACLs. Check migration history so old databases
	-- and databases that have not reached a listed migration are left alone.
	DO $$
	DECLARE
	  repair record;
	  migration_applied boolean;
	BEGIN
	  IF to_regclass('public._sqlx_migrations') IS NULL THEN
	    RETURN;
	  END IF;

	  FOR repair IN
	    SELECT * FROM (VALUES
	      (76::bigint,  'secret_keks',       'DELETE', 'app_runtime'),
	      (103::bigint, 'ai_model_prices',   'UPDATE', 'app_runtime'),
	      (103::bigint, 'ai_model_prices',   'DELETE', 'app_runtime'),
	      (143::bigint, 'audit_chain_heads', 'ALL',    'app_runtime'),
	      (143::bigint, 'audit_chain_heads', 'DELETE', 'app_platform'),
	      (143::bigint, 'audit_chain_links', 'ALL',    'app_runtime'),
	      (143::bigint, 'audit_chain_links', 'UPDATE, DELETE', 'app_platform')
	    ) AS frozen(migration_version, relation_name, privilege, role_name)
	  LOOP
	    EXECUTE 'SELECT EXISTS (SELECT 1 FROM public._sqlx_migrations WHERE version = $1 AND success)'
	      INTO migration_applied USING repair.migration_version;
	    IF migration_applied AND to_regclass(format('public.%I', repair.relation_name)) IS NOT NULL THEN
	      SET LOCAL ROLE app_owner;
	      EXECUTE format('REVOKE %s ON TABLE public.%I FROM %I',
	                     repair.privilege, repair.relation_name, repair.role_name);
	      RESET ROLE;
	    END IF;
	  END LOOP;
	END
	$$;

	-- ... and so is everything migrations (run as app_owner) create later.
	ALTER DEFAULT PRIVILEGES FOR ROLE app_owner IN SCHEMA public
	  GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO app_runtime, app_platform;
	ALTER DEFAULT PRIVILEGES FOR ROLE app_owner IN SCHEMA public
	  GRANT USAGE, SELECT ON SEQUENCES TO app_runtime, app_platform;
SQL

echo "02-roles.sh: app_owner, app_runtime and app_platform are in place."
