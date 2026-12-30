-- AI responder claims have retry/backoff semantics distinct from the shared notification claim.
SET LOCAL ROLE app_platform;

CREATE FUNCTION xtenant.ai_responder_outbox_claim(p_event_types text[], p_claim_token uuid)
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
         WHERE candidate.event_type = ANY (p_event_types)
           AND candidate.available_at <= now()
           AND candidate.dead_lettered_at IS NULL
           AND (candidate.claimed_at IS NULL OR
                (candidate.claimed_at <= now() - interval '10 minutes' AND candidate.attempts > 0))
         ORDER BY candidate.created_at, candidate.id
         FOR UPDATE SKIP LOCKED
         LIMIT 1
     )
    RETURNING event.id, event.tenant_id, event.event_type, event.payload, event.attempts INTO r;
    IF NOT FOUND THEN RETURN; END IF;
    PERFORM xtenant._audit('ai_responder_outbox_claim', NULL, NULL, r.event_type, '{}'::jsonb, interval '1 minute');
    RETURN QUERY SELECT r.id, r.tenant_id, r.event_type, r.payload, r.attempts;
END
$$;

CREATE FUNCTION xtenant.ai_responder_outbox_dead_letter(p_id uuid, p_claim_token uuid, p_error text)
RETURNS boolean
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE v_type text;
BEGIN
    UPDATE outbox_events
       SET dead_lettered_at = now(), last_error = left(p_error, 2000), claimed_at = NULL, claim_token = NULL
     WHERE id = p_id AND claim_token = p_claim_token
     RETURNING event_type INTO v_type;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM xtenant._audit('ai_responder_outbox_dead_letter', NULL, NULL, v_type, '{}'::jsonb, interval '1 minute');
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION xtenant.ai_responder_outbox_claim(text[], uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION xtenant.ai_responder_outbox_dead_letter(uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.ai_responder_outbox_claim(text[], uuid) TO app_runtime;
GRANT EXECUTE ON FUNCTION xtenant.ai_responder_outbox_dead_letter(uuid, uuid, text) TO app_runtime;
RESET ROLE;
