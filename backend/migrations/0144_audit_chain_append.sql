-- MOH-143 PR 1: all audit writers, including older app binaries and xtenant functions, flow
-- through this trigger. Appends are assigned sequence numbers only after transaction commit has
-- acquired every touched chain head in sorted order.

CREATE FUNCTION audit_chain_canonical_v1(p_row audit_logs, p_chain_key uuid, p_seq bigint)
RETURNS bytea
LANGUAGE sql
IMMUTABLE
STRICT
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT convert_to(
        jsonb_build_array(
            (p_row).id,
            (p_row).actor_user_id,
            (p_row).action,
            (p_row).resource_type,
            (p_row).resource_id,
            (p_row).tenant_id,
            (p_row).platform_access_session_id,
            (p_row).details,
            (extract(epoch FROM (p_row).created_at) * 1000000)::bigint,
            p_chain_key,
            p_seq
        )::text,
        'UTF8'
    )
$$;

-- The deferred append function is owned by app_platform and must be able to call the
-- canonicalizer before the later backfill migration is installed.
GRANT EXECUTE ON FUNCTION audit_chain_canonical_v1(audit_logs, uuid, bigint) TO app_platform;

GRANT CREATE ON SCHEMA public TO app_platform;
SET LOCAL ROLE app_platform;

CREATE FUNCTION audit_chain_note_key()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_chain_key uuid := COALESCE(NEW.tenant_id, '00000000-0000-0000-0000-000000000000'::uuid);
    v_keys text := current_setting('audit.chain_keys', true);
BEGIN
    IF v_keys IS NULL OR v_keys = '' THEN
        PERFORM set_config('audit.chain_keys', v_chain_key::text, true);
    ELSIF position(',' || v_chain_key::text || ',' IN ',' || v_keys || ',') = 0 THEN
        PERFORM set_config('audit.chain_keys', v_keys || ',' || v_chain_key::text, true);
    END IF;
    RETURN NEW;
END
$$;

CREATE FUNCTION audit_chain_append_row()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_chain_key uuid;
    v_keys text := current_setting('audit.chain_keys', true);
    v_row audit_logs%ROWTYPE;
    v_seq bigint;
    v_prev_hash bytea;
    v_hash bytea;
BEGIN
    -- Lock every touched chain before assigning any sequence. A transaction that inserts into
    -- chains A and B therefore takes the same locks in the same order regardless of insert order.
    FOR v_chain_key IN
        SELECT DISTINCT item::uuid
          FROM unnest(string_to_array(COALESCE(v_keys, ''), ',')) AS item
         WHERE item <> ''
         ORDER BY item::uuid
    LOOP
        INSERT INTO audit_chain_heads (chain_key) VALUES (v_chain_key)
        ON CONFLICT (chain_key) DO NOTHING;
        PERFORM 1 FROM audit_chain_heads WHERE chain_key = v_chain_key FOR UPDATE;
    END LOOP;

    v_chain_key := COALESCE(NEW.tenant_id, '00000000-0000-0000-0000-000000000000'::uuid);
    IF EXISTS (SELECT 1 FROM audit_chain_links WHERE audit_log_id = NEW.id) THEN
        RETURN NULL;
    END IF;

    SELECT * INTO STRICT v_row FROM audit_logs WHERE id = NEW.id;
    SELECT last_seq + 1, last_hash INTO v_seq, v_prev_hash
      FROM audit_chain_heads WHERE chain_key = v_chain_key;
    v_hash := sha256(
        COALESCE(v_prev_hash, ''::bytea) || audit_chain_canonical_v1(v_row, v_chain_key, v_seq)
    );

    INSERT INTO audit_chain_links (chain_key, seq, audit_log_id, prev_hash, hash, hash_version)
    VALUES (v_chain_key, v_seq, NEW.id, v_prev_hash, v_hash, 1);
    UPDATE audit_chain_heads SET last_seq = v_seq, last_hash = v_hash WHERE chain_key = v_chain_key;
    RETURN NULL;
END
$$;

REVOKE ALL ON FUNCTION audit_chain_note_key() FROM PUBLIC, app_runtime;
REVOKE ALL ON FUNCTION audit_chain_append_row() FROM PUBLIC, app_runtime;
GRANT EXECUTE ON FUNCTION audit_chain_note_key() TO app_owner;
GRANT EXECUTE ON FUNCTION audit_chain_append_row() TO app_owner;

RESET ROLE;
REVOKE CREATE ON SCHEMA public FROM app_platform;

REVOKE ALL ON FUNCTION audit_chain_canonical_v1(audit_logs, uuid, bigint) FROM PUBLIC, app_runtime;

-- Keep this trigger name before audit_logs_append_chain: when constraints are set IMMEDIATE,
-- PostgreSQL fires same-event triggers by name, and the key must be recorded before append runs.
CREATE TRIGGER audit_logs_a_note_chain_key
    AFTER INSERT ON audit_logs
    FOR EACH ROW EXECUTE FUNCTION audit_chain_note_key();

CREATE CONSTRAINT TRIGGER audit_logs_append_chain
    AFTER INSERT ON audit_logs
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION audit_chain_append_row();
