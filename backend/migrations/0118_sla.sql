-- SLA settings are snapshotted on creation; changing them never moves an existing deadline.
CREATE TABLE sla_settings (
    tenant_id UUID PRIMARY KEY REFERENCES tenants(id) ON DELETE RESTRICT,
    first_response_target_seconds INTEGER CHECK (first_response_target_seconds BETWEEN 60 AND 2592000),
    resolution_target_seconds INTEGER CHECK (resolution_target_seconds BETWEEN 60 AND 2592000),
    pause_while_waiting_on_customer BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TRIGGER set_sla_settings_updated_at BEFORE UPDATE ON sla_settings
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();
ALTER TABLE sla_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE sla_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON sla_settings
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

ALTER TABLE escalations
    ADD COLUMN first_response_due_at TIMESTAMPTZ,
    ADD COLUMN resolution_due_at TIMESTAMPTZ,
    ADD COLUMN first_response_met_at TIMESTAMPTZ,
    ADD COLUMN sla_paused_at TIMESTAMPTZ,
    ADD COLUMN sla_pause_enabled BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN first_response_sla_enabled BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN resolution_sla_enabled BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN first_response_breached_at TIMESTAMPTZ,
    ADD COLUMN resolution_breached_at TIMESTAMPTZ,
    ADD CONSTRAINT escalations_tenant_id_id_uq UNIQUE (tenant_id, id);
CREATE INDEX escalations_first_response_due_idx ON escalations (tenant_id, first_response_due_at)
    WHERE status IN ('queued', 'assigned') AND first_response_due_at IS NOT NULL
      AND first_response_met_at IS NULL AND first_response_breached_at IS NULL AND sla_paused_at IS NULL;
CREATE INDEX escalations_resolution_due_idx ON escalations (tenant_id, resolution_due_at)
    WHERE status IN ('queued', 'assigned') AND resolution_due_at IS NOT NULL
      AND resolution_breached_at IS NULL AND sla_paused_at IS NULL;

CREATE TABLE sla_breaches (
    id UUID PRIMARY KEY,
    tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    escalation_id UUID NOT NULL,
    conversation_id UUID NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('first_response', 'resolution')),
    due_at TIMESTAMPTZ NOT NULL,
    breached_at TIMESTAMPTZ NOT NULL,
    UNIQUE (escalation_id, kind),
    FOREIGN KEY (tenant_id, escalation_id) REFERENCES escalations (tenant_id, id),
    FOREIGN KEY (tenant_id, conversation_id) REFERENCES conversations (tenant_id, id)
);
ALTER TABLE sla_breaches ENABLE ROW LEVEL SECURITY;
ALTER TABLE sla_breaches FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON sla_breaches
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

ALTER TABLE notifications DROP CONSTRAINT notifications_kind_check;
ALTER TABLE notifications ADD CONSTRAINT notifications_kind_check CHECK (kind IN (
    'escalation.new', 'conversation.assigned', 'ai.response_failed', 'tool.approval_required', 'sla.breached'
));

SET ROLE app_platform;
CREATE FUNCTION xtenant.sla_due_tenants() RETURNS SETOF uuid
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    RETURN QUERY SELECT DISTINCT e.tenant_id FROM escalations e
    WHERE e.status IN ('queued', 'assigned') AND e.sla_paused_at IS NULL
      AND ((e.first_response_due_at <= now() AND e.first_response_met_at IS NULL AND e.first_response_breached_at IS NULL)
        OR (e.resolution_due_at <= now() AND e.resolution_breached_at IS NULL));
    IF FOUND THEN
        PERFORM xtenant._audit('sla_due_tenants', NULL, NULL, 'sla', '{}'::jsonb, interval '1 minute');
    END IF;
END;
$$;
REVOKE ALL ON FUNCTION xtenant.sla_due_tenants() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.sla_due_tenants() TO app_runtime;

-- The escalation consumer preserves conversation event order without letting a claimed or
-- temporarily failing event block work for unrelated conversations or tenants. Claims older
-- than five minutes are leases and may be recovered after a worker crash.
CREATE FUNCTION xtenant.escalation_outbox_claim(p_claim_token uuid)
RETURNS TABLE (id uuid, tenant_id text, event_type text, payload jsonb, attempts integer)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
#variable_conflict use_column
DECLARE
    r record;
BEGIN
    UPDATE outbox_events event
       SET claimed_at = now(), claim_token = p_claim_token, attempts = event.attempts + 1
     WHERE event.id = (
        SELECT candidate.id
          FROM outbox_events candidate
         WHERE candidate.event_type = ANY (ARRAY[
                   'conversation.status_changed',
                   'conversation.assignment_changed',
                   'conversation.message_status',
                   'conversation.human_reply',
                   'sla.breached'
               ])
           AND candidate.processed_at IS NULL
           AND candidate.dead_lettered_at IS NULL
           AND candidate.available_at <= now()
           AND (candidate.claimed_at IS NULL
                OR candidate.claimed_at <= now() - interval '5 minutes')
           AND NOT (
               candidate.event_type IN ('conversation.status_changed', 'conversation.human_reply')
               AND EXISTS (
                   SELECT 1
                     FROM outbox_events earlier
                    WHERE earlier.tenant_id IS NOT DISTINCT FROM candidate.tenant_id
                      AND earlier.event_type IN ('conversation.status_changed', 'conversation.human_reply')
                      AND earlier.payload->>'conversationId' = candidate.payload->>'conversationId'
                      AND (earlier.created_at, earlier.id) < (candidate.created_at, candidate.id)
                      AND earlier.processed_at IS NULL
                      AND earlier.dead_lettered_at IS NULL
               )
           )
         ORDER BY candidate.created_at, candidate.id
         FOR UPDATE SKIP LOCKED
         LIMIT 1
     )
    RETURNING event.id, event.tenant_id, event.event_type, event.payload, event.attempts INTO r;
    IF NOT FOUND THEN
        RETURN;
    END IF;
    PERFORM xtenant._audit('escalation_outbox_claim', NULL, NULL,
                           'conversation_events', '{}'::jsonb, interval '1 minute');
    RETURN QUERY SELECT r.id, r.tenant_id, r.event_type, r.payload, r.attempts;
END
$$;
REVOKE ALL ON FUNCTION xtenant.escalation_outbox_claim(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.escalation_outbox_claim(uuid) TO app_runtime;

CREATE FUNCTION xtenant.escalation_outbox_ack(p_id uuid, p_claim_token uuid)
RETURNS boolean
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_type text;
BEGIN
    DELETE FROM outbox_events
     WHERE id = p_id AND claim_token = p_claim_token
     RETURNING event_type INTO v_type;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    PERFORM xtenant._audit('escalation_outbox_ack', NULL, NULL, v_type, '{}'::jsonb, interval '1 minute');
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION xtenant.escalation_outbox_ack(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.escalation_outbox_ack(uuid, uuid) TO app_runtime;

CREATE FUNCTION xtenant.escalation_outbox_dead_letter(p_id uuid, p_claim_token uuid, p_error text)
RETURNS boolean
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_type text;
BEGIN
    UPDATE outbox_events
       SET dead_lettered_at = now(), last_error = left(p_error, 2000), claimed_at = NULL, claim_token = NULL
     WHERE id = p_id AND claim_token = p_claim_token
     RETURNING event_type INTO v_type;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    PERFORM xtenant._audit('escalation_outbox_dead_letter', NULL, NULL, v_type, '{}'::jsonb, interval '1 minute');
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION xtenant.escalation_outbox_dead_letter(uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.escalation_outbox_dead_letter(uuid, uuid, text) TO app_runtime;
RESET ROLE;
