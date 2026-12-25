-- MOH-142 PR2A: policy state, fenced conversation-retention claims, and conversation markers.

CREATE TABLE tenant_retention_policies (
    tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    category TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    period_days INTEGER,
    version BIGINT NOT NULL DEFAULT 1,
    pending_enabled BOOLEAN,
    pending_period_days INTEGER,
    pending_change_id UUID,
    pending_effective_at TIMESTAMPTZ,
    scan_cursor UUID,
    lease_token UUID,
    lease_until TIMESTAMPTZ,
    next_run_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, category),
    CONSTRAINT tenant_retention_policies_category_check
        CHECK (category = 'conversations_messages') NOT VALID,
    CONSTRAINT tenant_retention_policies_period_check
        CHECK ((enabled AND period_days IS NOT NULL AND period_days BETWEEN 30 AND 3650)
            OR (NOT enabled AND period_days IS NULL)) NOT VALID,
    CONSTRAINT tenant_retention_policies_pending_check CHECK (
        (pending_change_id IS NULL AND pending_enabled IS NULL AND pending_period_days IS NULL AND pending_effective_at IS NULL)
        OR (pending_change_id IS NOT NULL AND pending_enabled IS NOT NULL AND pending_effective_at IS NOT NULL
            AND ((pending_enabled AND pending_period_days IS NOT NULL AND pending_period_days BETWEEN 30 AND 3650)
                 OR (NOT pending_enabled AND pending_period_days IS NULL)))
    ) NOT VALID,
    CONSTRAINT tenant_retention_policies_lease_check
        CHECK ((lease_token IS NULL) = (lease_until IS NULL)) NOT VALID
);

CREATE INDEX tenant_retention_policies_due_idx
    ON tenant_retention_policies (pending_effective_at, tenant_id)
    WHERE pending_change_id IS NOT NULL;
CREATE INDEX tenant_retention_policies_claim_idx
    ON tenant_retention_policies (lease_until, updated_at, tenant_id)
    WHERE category = 'conversations_messages' AND enabled;

ALTER TABLE tenant_retention_policies ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_retention_policies FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_retention_policies
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);
GRANT SELECT, INSERT, UPDATE ON tenant_retention_policies TO app_runtime;

CREATE TABLE retention_batch_outcomes (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    category TEXT NOT NULL,
    cutoff TIMESTAMPTZ NOT NULL,
    status TEXT NOT NULL DEFAULT 'running',
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    scanned INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    anonymized INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    error_code TEXT,
    lease_token UUID NOT NULL,
    CONSTRAINT retention_batch_outcomes_category_check
        CHECK (category = 'conversations_messages') NOT VALID,
    CONSTRAINT retention_batch_outcomes_status_check
        CHECK (status IN ('running', 'completed', 'failed', 'stale_policy')) NOT VALID,
    CONSTRAINT retention_batch_outcomes_counts_check
        CHECK (scanned >= 0 AND deleted >= 0 AND anonymized >= 0 AND skipped >= 0 AND failed >= 0) NOT VALID
);

CREATE INDEX retention_batch_outcomes_tenant_created_idx
    ON retention_batch_outcomes (tenant_id, started_at DESC, id DESC);
ALTER TABLE retention_batch_outcomes ENABLE ROW LEVEL SECURITY;
ALTER TABLE retention_batch_outcomes FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON retention_batch_outcomes
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);
GRANT SELECT, INSERT, UPDATE ON retention_batch_outcomes TO app_runtime;

ALTER TABLE conversations
    ADD COLUMN closed_at TIMESTAMPTZ,
    ADD COLUMN content_expired_at TIMESTAMPTZ;

ALTER TABLE conversations
    ADD CONSTRAINT conversations_retention_markers_check
        CHECK (content_expired_at IS NULL OR status IN ('resolved', 'closed')) NOT VALID;
CREATE FUNCTION set_conversation_retention_anchor() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' AND NEW.status IN ('resolved', 'closed') THEN
        NEW.closed_at := now();
    ELSIF TG_OP = 'UPDATE' AND NEW.status IN ('resolved', 'closed') AND OLD.status IS DISTINCT FROM NEW.status THEN
        NEW.closed_at := now();
    ELSIF TG_OP = 'UPDATE' AND NEW.status IN ('open', 'pending') AND OLD.status IN ('resolved', 'closed') THEN
        NEW.closed_at := NULL;
        NEW.content_expired_at := NULL;
        NEW.last_activity_at := now();
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER conversations_retention_anchor
    BEFORE INSERT OR UPDATE OF status ON conversations
    FOR EACH ROW EXECUTE FUNCTION set_conversation_retention_anchor();

SET LOCAL ROLE app_platform;
CREATE FUNCTION xtenant.retention_claim(p_token UUID, p_tenant_id UUID DEFAULT NULL)
RETURNS TABLE (tenant_id UUID, category TEXT, lease_token UUID)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RETURN QUERY
    WITH candidate AS (
        SELECT p.tenant_id, p.category
          FROM public.tenant_retention_policies p
         WHERE p.category = 'conversations_messages'
           AND (p_tenant_id IS NULL OR p.tenant_id = p_tenant_id)
           AND (p.enabled OR (p.pending_enabled IS TRUE AND p.pending_effective_at <= now()))
           AND (p.lease_until IS NULL OR p.lease_until < now())
           AND (p.next_run_at IS NULL OR p.next_run_at <= now())
         ORDER BY p.updated_at, p.tenant_id
         LIMIT 1 FOR UPDATE SKIP LOCKED
    )
    UPDATE public.tenant_retention_policies p
       SET lease_token = p_token, lease_until = now() + interval '5 minutes'
      FROM candidate c
     WHERE p.tenant_id = c.tenant_id AND p.category = c.category
    RETURNING p.tenant_id, p.category, p.lease_token;
    PERFORM xtenant._audit('retention_claim', NULL, NULL, 'retention_queue', '{}'::jsonb, interval '1 hour');
END
$$;
REVOKE ALL ON FUNCTION xtenant.retention_claim(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.retention_claim(UUID, UUID) TO app_runtime;
RESET ROLE;
