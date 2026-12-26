-- Backfill historic audit rows as one migration. app_owner is NOBYPASSRLS and forced RLS on
-- audit_logs hides both tenant rows and NULL-tenant platform rows, so this explicit role switch is
-- required. Historic order is the documented created_at,id order; live appends never use it.
GRANT CREATE ON SCHEMA public TO app_platform;
SET LOCAL ROLE app_platform;

CREATE FUNCTION audit_chain_backfill()
RETURNS void
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_row audit_logs%ROWTYPE;
    v_chain_key uuid;
    v_current_chain uuid;
    v_seq bigint;
    v_prev_hash bytea;
    v_hash bytea;
BEGIN
    -- This ordered pass groups rows by chain, so every head is first created and locked in
    -- sorted chain-key order while audit_logs is scanned only once.
    FOR v_row IN
        SELECT * FROM audit_logs
         ORDER BY COALESCE(tenant_id, '00000000-0000-0000-0000-000000000000'::uuid), created_at, id
    LOOP
        v_chain_key := COALESCE(v_row.tenant_id, '00000000-0000-0000-0000-000000000000'::uuid);
        IF v_current_chain IS DISTINCT FROM v_chain_key THEN
            INSERT INTO audit_chain_heads (chain_key) VALUES (v_chain_key)
            ON CONFLICT (chain_key) DO NOTHING;
            PERFORM 1 FROM audit_chain_heads WHERE chain_key = v_chain_key FOR UPDATE;
            v_current_chain := v_chain_key;
        END IF;

        IF EXISTS (SELECT 1 FROM audit_chain_links WHERE audit_log_id = v_row.id) THEN
            CONTINUE;
        END IF;

        SELECT last_seq + 1, last_hash INTO v_seq, v_prev_hash
          FROM audit_chain_heads WHERE chain_key = v_chain_key;
        v_hash := sha256(
            COALESCE(v_prev_hash, ''::bytea) || audit_chain_canonical_v1(v_row, v_chain_key, v_seq)
        );
        INSERT INTO audit_chain_links (chain_key, seq, audit_log_id, prev_hash, hash, hash_version)
        VALUES (v_chain_key, v_seq, v_row.id, v_prev_hash, v_hash, 1);
        UPDATE audit_chain_heads SET last_seq = v_seq, last_hash = v_hash WHERE chain_key = v_chain_key;
    END LOOP;
END
$$;

REVOKE ALL ON FUNCTION audit_chain_backfill() FROM PUBLIC, app_runtime;
SELECT audit_chain_backfill();
DROP FUNCTION audit_chain_backfill();
RESET ROLE;
REVOKE CREATE ON SCHEMA public FROM app_platform;
