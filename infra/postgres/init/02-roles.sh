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
#     On an existing database it also hands every table, sequence, view, function and type in
#     `public` that the superuser created over to app_owner, so migrations can run as app_owner.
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

	DO $$
	BEGIN
	  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_audit') THEN
	    CREATE ROLE app_audit NOLOGIN;
	  END IF;
	  ALTER ROLE app_audit NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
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

	-- Tables that already exist are DML-accessible to the runtime role (migration 0066 does the
	-- same, for databases whose roles were created elsewhere) ...
	GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO app_runtime, app_platform;
	GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO app_runtime, app_platform;

	-- ... and so is everything migrations (run as app_owner) create later.
	ALTER DEFAULT PRIVILEGES FOR ROLE app_owner IN SCHEMA public
	  GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO app_runtime, app_platform;
	ALTER DEFAULT PRIVILEGES FOR ROLE app_owner IN SCHEMA public
	  GRANT USAGE, SELECT ON SEQUENCES TO app_runtime, app_platform;

	-- The audit chain is outside app_owner's ownership boundary. Refuse a pre-planted schema
	-- before claiming it, then keep its grants and ownership reconciled on every bootstrap run.
	DO $$
	BEGIN
	  IF EXISTS (
	    SELECT 1 FROM pg_namespace n
	    JOIN pg_class c ON c.relnamespace = n.oid
	    JOIN pg_roles r ON r.oid = c.relowner
	    WHERE n.nspname = 'audit' AND r.rolname IN ('app_owner', 'app_runtime')
	  ) OR EXISTS (
	    SELECT 1 FROM pg_namespace n
	    JOIN pg_proc p ON p.pronamespace = n.oid
	    JOIN pg_roles r ON r.oid = p.proowner
	    WHERE n.nspname = 'audit' AND r.rolname IN ('app_owner', 'app_runtime')
	  ) THEN
	    RAISE EXCEPTION 'schema audit contains objects owned by app_owner or app_runtime';
	  END IF;
	  IF NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'audit') THEN
	    CREATE SCHEMA audit AUTHORIZATION app_audit;
	  END IF;
	  ALTER SCHEMA audit OWNER TO app_audit;
	END
	$$;
	REVOKE ALL ON SCHEMA audit FROM PUBLIC, app_owner, app_runtime, app_platform;
	GRANT USAGE ON SCHEMA audit TO app_owner, app_platform;

	CREATE OR REPLACE FUNCTION audit.adopt_chain_tables()
	RETURNS void LANGUAGE plpgsql SECURITY DEFINER
	SET search_path = pg_catalog, pg_temp
	AS $adopt$
	DECLARE
	  table_name text;
	  table_oid oid;
	  expected text[];
	  actual text[];
	BEGIN
	  IF to_regclass('audit.audit_chain_heads') IS NOT NULL OR to_regclass('audit.audit_chain_links') IS NOT NULL THEN
	    IF to_regclass('audit.audit_chain_heads') IS NOT NULL AND to_regclass('audit.audit_chain_links') IS NOT NULL
	       AND to_regclass('public.audit_chain_heads') IS NULL AND to_regclass('public.audit_chain_links') IS NULL THEN
	      RETURN;
	    END IF;
	    RAISE EXCEPTION 'audit chain tables exist in both schemas or only partially in schema audit';
	  END IF;
	  IF to_regclass('public.audit_chain_heads') IS NULL OR to_regclass('public.audit_chain_links') IS NULL THEN
	    RAISE EXCEPTION 'audit chain tables exist in neither schema';
	  END IF;
	  FOREACH table_name IN ARRAY ARRAY['audit_chain_heads', 'audit_chain_links'] LOOP
	    table_oid := to_regclass(format('public.%I', table_name));
	    IF (SELECT relkind FROM pg_class WHERE oid = table_oid) <> 'r' THEN
	      RAISE EXCEPTION 'public.% is not a plain table', table_name;
	    END IF;
	    IF EXISTS (SELECT 1 FROM pg_inherits WHERE inhparent = table_oid)
	       OR EXISTS (SELECT 1 FROM pg_rewrite WHERE ev_class = table_oid)
	       OR EXISTS (SELECT 1 FROM pg_policy WHERE polrelid = table_oid)
	       OR EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid = table_oid AND NOT tgisinternal
	                  AND NOT (table_name = 'audit_chain_links' AND tgname = 'audit_chain_links_append_only')) THEN
	      RAISE EXCEPTION 'public.% has inheritance children, rules, policies, or unexpected triggers', table_name;
	    END IF;
	    expected := CASE table_name
	      WHEN 'audit_chain_heads' THEN ARRAY['chain_key:uuid','last_seq:int8','last_hash:bytea']
	      ELSE ARRAY['chain_key:uuid','seq:int8','audit_log_id:uuid','prev_hash:bytea','hash:bytea','hash_version:int2']
	    END;
	    SELECT array_agg(a.attname || ':' || t.typname ORDER BY a.attnum) INTO actual
	      FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid
	     WHERE a.attrelid = table_oid AND a.attnum > 0 AND NOT a.attisdropped;
	    IF actual IS DISTINCT FROM expected THEN
	      RAISE EXCEPTION 'public.% has unexpected columns or types: %', table_name, actual;
	    END IF;
	  END LOOP;

	  ALTER TABLE public.audit_chain_heads SET SCHEMA audit;
	  ALTER TABLE public.audit_chain_links SET SCHEMA audit;
	  ALTER TABLE audit.audit_chain_heads OWNER TO app_audit;
	  ALTER TABLE audit.audit_chain_links OWNER TO app_audit;
	  ALTER TABLE audit.audit_chain_heads ENABLE ROW LEVEL SECURITY;
	  ALTER TABLE audit.audit_chain_heads FORCE ROW LEVEL SECURITY;
	  ALTER TABLE audit.audit_chain_links ENABLE ROW LEVEL SECURITY;
	  ALTER TABLE audit.audit_chain_links FORCE ROW LEVEL SECURITY;

	  CREATE OR REPLACE FUNCTION audit.audit_chain_canonical_v1(p_row public.audit_logs, p_chain_key uuid, p_seq bigint)
	  RETURNS bytea LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
	  AS $canonical$
	    SELECT convert_to(jsonb_build_array((p_row).id, (p_row).actor_user_id, (p_row).action,
	      (p_row).resource_type, (p_row).resource_id, (p_row).tenant_id,
	      (p_row).platform_access_session_id, (p_row).details,
	      (extract(epoch FROM (p_row).created_at) * 1000000)::bigint, p_chain_key, p_seq)::text, 'UTF8')
	  $canonical$;
	  ALTER FUNCTION audit.audit_chain_canonical_v1(public.audit_logs, uuid, bigint) OWNER TO app_audit;

	  CREATE OR REPLACE FUNCTION audit.forbid_mutation()
	  RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp
	  AS $forbid$ BEGIN RAISE EXCEPTION 'audit_logs is append-only; UPDATE and DELETE are not permitted'; END $forbid$;
	  ALTER FUNCTION audit.forbid_mutation() OWNER TO app_audit;
	  GRANT CREATE ON SCHEMA audit TO app_platform;

	  CREATE OR REPLACE FUNCTION audit.audit_chain_note_key()
	  RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
	  AS $note$
	  DECLARE v_chain_key uuid := COALESCE(NEW.tenant_id, '00000000-0000-0000-0000-000000000000'::uuid);
	          v_keys text := current_setting('audit.chain_keys', true);
	  BEGIN
	    IF v_keys IS NULL OR v_keys = '' THEN PERFORM set_config('audit.chain_keys', v_chain_key::text, true);
	    ELSIF position(',' || v_chain_key::text || ',' IN ',' || v_keys || ',') = 0 THEN
	      PERFORM set_config('audit.chain_keys', v_keys || ',' || v_chain_key::text, true);
	    END IF;
	    RETURN NEW;
	  END $note$;
	  ALTER FUNCTION audit.audit_chain_note_key() OWNER TO app_platform;

	  CREATE OR REPLACE FUNCTION audit.audit_chain_append_row()
	  RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
	  AS $append$
	  DECLARE v_chain_key uuid; v_keys text := current_setting('audit.chain_keys', true);
	          v_row public.audit_logs%ROWTYPE; v_seq bigint; v_prev_hash bytea; v_hash bytea;
	  BEGIN
	    FOR v_chain_key IN SELECT DISTINCT item::uuid FROM unnest(string_to_array(COALESCE(v_keys, ''), ',')) AS item
	      WHERE item <> '' ORDER BY item::uuid LOOP
	      INSERT INTO audit.audit_chain_heads (chain_key) VALUES (v_chain_key) ON CONFLICT (chain_key) DO NOTHING;
	      PERFORM 1 FROM audit.audit_chain_heads WHERE chain_key = v_chain_key FOR UPDATE;
	    END LOOP;
	    v_chain_key := COALESCE(NEW.tenant_id, '00000000-0000-0000-0000-000000000000'::uuid);
	    IF EXISTS (SELECT 1 FROM audit.audit_chain_links WHERE audit_log_id = NEW.id) THEN RETURN NULL; END IF;
	    SELECT * INTO STRICT v_row FROM public.audit_logs WHERE id = NEW.id;
	    SELECT last_seq + 1, last_hash INTO v_seq, v_prev_hash FROM audit.audit_chain_heads WHERE chain_key = v_chain_key;
	    v_hash := sha256(COALESCE(v_prev_hash, ''::bytea) || audit.audit_chain_canonical_v1(v_row, v_chain_key, v_seq));
	    INSERT INTO audit.audit_chain_links (chain_key, seq, audit_log_id, prev_hash, hash, hash_version)
	      VALUES (v_chain_key, v_seq, NEW.id, v_prev_hash, v_hash, 1);
	    UPDATE audit.audit_chain_heads SET last_seq = v_seq, last_hash = v_hash WHERE chain_key = v_chain_key;
	    RETURN NULL;
	  END $append$;
	  ALTER FUNCTION audit.audit_chain_append_row() OWNER TO app_platform;
	  REVOKE CREATE ON SCHEMA audit FROM app_platform;

	  DROP TRIGGER IF EXISTS audit_logs_a_note_chain_key ON public.audit_logs;
	  DROP TRIGGER IF EXISTS audit_logs_append_chain ON public.audit_logs;
	  CREATE TRIGGER audit_logs_a_note_chain_key AFTER INSERT ON public.audit_logs
	    FOR EACH ROW EXECUTE FUNCTION audit.audit_chain_note_key();
	  CREATE CONSTRAINT TRIGGER audit_logs_append_chain AFTER INSERT ON public.audit_logs
	    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION audit.audit_chain_append_row();
	  DROP TRIGGER IF EXISTS audit_chain_links_append_only ON audit.audit_chain_links;
	  CREATE TRIGGER audit_chain_links_append_only BEFORE UPDATE OR DELETE ON audit.audit_chain_links
	    FOR EACH ROW EXECUTE FUNCTION audit.forbid_mutation();
	  DROP FUNCTION IF EXISTS public.audit_chain_note_key();
	  DROP FUNCTION IF EXISTS public.audit_chain_append_row();
	  DROP FUNCTION IF EXISTS public.audit_chain_canonical_v1(public.audit_logs, uuid, bigint);

	  REVOKE ALL ON audit.audit_chain_heads, audit.audit_chain_links FROM PUBLIC, app_runtime, app_owner;
	  GRANT SELECT, INSERT, UPDATE ON audit.audit_chain_heads TO app_platform;
	  GRANT SELECT, INSERT ON audit.audit_chain_links TO app_platform;
	  REVOKE ALL ON FUNCTION audit.audit_chain_canonical_v1(public.audit_logs, uuid, bigint) FROM PUBLIC, app_runtime, app_owner;
	  GRANT EXECUTE ON FUNCTION audit.audit_chain_canonical_v1(public.audit_logs, uuid, bigint) TO app_platform;
	  REVOKE ALL ON FUNCTION audit.forbid_mutation() FROM PUBLIC, app_runtime, app_owner;
	  REVOKE ALL ON FUNCTION audit.audit_chain_note_key() FROM PUBLIC, app_runtime, app_owner;
	  REVOKE ALL ON FUNCTION audit.audit_chain_append_row() FROM PUBLIC, app_runtime, app_owner;
	  REVOKE ALL ON FUNCTION audit.adopt_chain_tables() FROM PUBLIC;
	END
	$adopt$;
	REVOKE ALL ON FUNCTION audit.adopt_chain_tables() FROM PUBLIC;
	GRANT EXECUTE ON FUNCTION audit.adopt_chain_tables() TO app_owner;

	DO $$
	BEGIN
	  IF to_regclass('audit.audit_chain_links') IS NOT NULL THEN
	    ALTER SCHEMA audit OWNER TO app_audit;
	    ALTER TABLE audit.audit_chain_heads OWNER TO app_audit;
	    ALTER TABLE audit.audit_chain_links OWNER TO app_audit;
	    ALTER FUNCTION audit.audit_chain_canonical_v1(public.audit_logs, uuid, bigint) OWNER TO app_audit;
	    ALTER FUNCTION audit.forbid_mutation() OWNER TO app_audit;
	    ALTER FUNCTION audit.audit_chain_note_key() OWNER TO app_platform;
	    ALTER FUNCTION audit.audit_chain_append_row() OWNER TO app_platform;
	    REVOKE ALL ON audit.audit_chain_heads, audit.audit_chain_links FROM PUBLIC, app_runtime, app_owner;
	    GRANT SELECT, INSERT, UPDATE ON audit.audit_chain_heads TO app_platform;
	    GRANT SELECT, INSERT ON audit.audit_chain_links TO app_platform;
	    REVOKE ALL ON FUNCTION audit.audit_chain_canonical_v1(public.audit_logs, uuid, bigint) FROM PUBLIC, app_runtime, app_owner;
	    GRANT EXECUTE ON FUNCTION audit.audit_chain_canonical_v1(public.audit_logs, uuid, bigint) TO app_platform;
	    REVOKE ALL ON FUNCTION audit.forbid_mutation() FROM PUBLIC, app_runtime, app_owner;
	    REVOKE ALL ON FUNCTION audit.audit_chain_note_key() FROM PUBLIC, app_runtime, app_owner;
	    REVOKE ALL ON FUNCTION audit.audit_chain_append_row() FROM PUBLIC, app_runtime, app_owner;
	  END IF;
	  REVOKE ALL ON FUNCTION audit.adopt_chain_tables() FROM PUBLIC;
	END
	$$;
SQL

echo "02-roles.sh: app_owner, app_runtime and app_platform are in place."
