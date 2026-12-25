-- MOH-142 T014: durable, tenant-scoped attachment object deletion intents.
ALTER TABLE message_attachments
    ADD COLUMN retention_delete_intent_at TIMESTAMPTZ,
    ADD COLUMN retention_delete_attempts INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN retention_delete_next_attempt_at TIMESTAMPTZ,
    ADD COLUMN retention_delete_lease_token UUID,
    ADD COLUMN retention_delete_lease_until TIMESTAMPTZ;

ALTER TABLE message_attachments
    ADD CONSTRAINT message_attachments_retention_intent_check CHECK (
        (retention_delete_lease_token IS NULL) = (retention_delete_lease_until IS NULL)
        AND retention_delete_attempts >= 0
        AND (retention_delete_intent_at IS NOT NULL OR
             (retention_delete_attempts = 0 AND retention_delete_next_attempt_at IS NULL
              AND retention_delete_lease_token IS NULL AND retention_delete_lease_until IS NULL))
    ) NOT VALID;

CREATE OR REPLACE FUNCTION fence_attachment_retention_reopen() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IN ('open', 'pending') AND OLD.status IN ('resolved', 'closed') THEN
        UPDATE message_attachments a SET retention_delete_intent_at = NULL,
               retention_delete_attempts = 0, retention_delete_next_attempt_at = NULL,
               retention_delete_lease_token = NULL, retention_delete_lease_until = NULL
          FROM messages m
         WHERE m.tenant_id = a.tenant_id AND m.id = a.message_id
           AND m.tenant_id = OLD.tenant_id AND m.conversation_id = OLD.id
           AND a.retention_delete_intent_at IS NOT NULL
           AND (a.retention_delete_lease_until IS NULL OR a.retention_delete_lease_until <= now());
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER conversations_fence_attachment_retention_reopen
    BEFORE UPDATE OF status ON conversations
    FOR EACH ROW EXECUTE FUNCTION fence_attachment_retention_reopen();

CREATE OR REPLACE FUNCTION fence_attachment_retention_hold() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.legal_hold_at IS NOT NULL AND OLD.legal_hold_at IS NULL THEN
        IF TG_TABLE_NAME = 'customers' THEN
            UPDATE message_attachments a SET retention_delete_intent_at = NULL,
                   retention_delete_attempts = 0, retention_delete_next_attempt_at = NULL,
                   retention_delete_lease_token = NULL, retention_delete_lease_until = NULL
              FROM messages m, conversations c
             WHERE m.tenant_id = a.tenant_id AND m.id = a.message_id
               AND c.tenant_id = m.tenant_id AND c.id = m.conversation_id
               AND c.tenant_id = OLD.tenant_id AND c.customer_id = OLD.id
               AND a.retention_delete_intent_at IS NOT NULL
               AND (a.retention_delete_lease_until IS NULL OR a.retention_delete_lease_until <= now());
        ELSIF TG_TABLE_NAME = 'conversations' THEN
            UPDATE message_attachments a SET retention_delete_intent_at = NULL,
                   retention_delete_attempts = 0, retention_delete_next_attempt_at = NULL,
                   retention_delete_lease_token = NULL, retention_delete_lease_until = NULL
              FROM messages m
             WHERE m.tenant_id = a.tenant_id AND m.id = a.message_id
               AND m.tenant_id = OLD.tenant_id AND m.conversation_id = OLD.id
               AND a.retention_delete_intent_at IS NOT NULL
               AND (a.retention_delete_lease_until IS NULL OR a.retention_delete_lease_until <= now());
        END IF;
        IF TG_TABLE_NAME = 'customers' AND EXISTS (
            SELECT 1 FROM message_attachments a
            JOIN messages m ON m.tenant_id=a.tenant_id AND m.id=a.message_id
            JOIN conversations c ON c.tenant_id=m.tenant_id AND c.id=m.conversation_id
            WHERE c.tenant_id=OLD.tenant_id AND c.customer_id=OLD.id
              AND a.retention_delete_intent_at IS NOT NULL
              AND a.retention_delete_lease_token IS NOT NULL
              AND a.retention_delete_lease_until > now()
        ) THEN
            RAISE EXCEPTION USING ERRCODE = 'P0001', MESSAGE = 'attachment_deletion_in_progress';
        ELSIF TG_TABLE_NAME = 'conversations' AND EXISTS (
            SELECT 1 FROM message_attachments a
            JOIN messages m ON m.tenant_id=a.tenant_id AND m.id=a.message_id
            WHERE m.tenant_id=OLD.tenant_id AND m.conversation_id=OLD.id
              AND a.retention_delete_intent_at IS NOT NULL
              AND a.retention_delete_lease_token IS NOT NULL
              AND a.retention_delete_lease_until > now()
        ) THEN
            RAISE EXCEPTION USING ERRCODE = 'P0001', MESSAGE = 'attachment_deletion_in_progress';
        END IF;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER customers_fence_attachment_retention_hold
    BEFORE UPDATE OF legal_hold_at ON customers
    FOR EACH ROW EXECUTE FUNCTION fence_attachment_retention_hold();
CREATE TRIGGER conversations_fence_attachment_retention_hold
    BEFORE UPDATE OF legal_hold_at ON conversations
    FOR EACH ROW EXECUTE FUNCTION fence_attachment_retention_hold();

ALTER TABLE tenant_retention_policies
    DROP CONSTRAINT tenant_retention_policies_category_check;
ALTER TABLE tenant_retention_policies
    ADD CONSTRAINT tenant_retention_policies_category_check
    CHECK (category IN ('conversations_messages', 'attachments')) NOT VALID;
ALTER TABLE retention_batch_outcomes
    DROP CONSTRAINT retention_batch_outcomes_category_check;
ALTER TABLE retention_batch_outcomes
    ADD CONSTRAINT retention_batch_outcomes_category_check
    CHECK (category IN ('conversations_messages', 'attachments')) NOT VALID;

SET LOCAL ROLE app_platform;
CREATE OR REPLACE FUNCTION xtenant.retention_claim(p_token UUID, p_tenant_id UUID DEFAULT NULL)
RETURNS TABLE (tenant_id UUID, category TEXT, lease_token UUID)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RETURN QUERY
    WITH candidate AS (
        SELECT p.tenant_id, p.category
          FROM public.tenant_retention_policies p
         WHERE (p_tenant_id IS NULL OR p.tenant_id = p_tenant_id)
           AND (p.category = 'conversations_messages'
                AND (p.enabled OR (p.pending_enabled IS TRUE AND p.pending_effective_at <= now()))
                OR p.category = 'attachments'
                AND ((p.enabled OR (p.pending_enabled IS TRUE AND p.pending_effective_at <= now()))
                     OR EXISTS (SELECT 1 FROM public.message_attachments a
                                 WHERE a.tenant_id = p.tenant_id
                                   AND a.retention_delete_intent_at IS NOT NULL)))
           AND (p.lease_until IS NULL OR p.lease_until < now())
           AND (p.next_run_at IS NULL OR p.next_run_at <= now())
         ORDER BY p.updated_at, p.tenant_id, p.category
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
