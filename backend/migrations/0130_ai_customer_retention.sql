-- MOH-142 PR3: content-expiry and customer-anonymization markers.
ALTER TABLE ai_generations
    ADD COLUMN content_expired_at TIMESTAMPTZ;
ALTER TABLE ai_usage_records
    ADD COLUMN content_expired_at TIMESTAMPTZ;
ALTER TABLE customers
    ADD COLUMN retention_anonymized_at TIMESTAMPTZ;

ALTER TABLE ai_generations
    ADD CONSTRAINT ai_generations_retention_content_check
    CHECK (content_expired_at IS NULL OR request_id IS NULL) NOT VALID;
ALTER TABLE ai_usage_records
    ADD CONSTRAINT ai_usage_retention_content_check
    CHECK (content_expired_at IS NULL OR
        (request_id IS NULL AND request_content IS NULL AND response_content IS NULL)) NOT VALID;

CREATE FUNCTION clear_customer_retention_anonymized_on_profile_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.retention_anonymized_at IS NOT NULL
       AND NEW.retention_anonymized_at IS NOT DISTINCT FROM OLD.retention_anonymized_at AND
       (NEW.display_name IS DISTINCT FROM OLD.display_name OR NEW.email IS DISTINCT FROM OLD.email OR
        NEW.phone IS DISTINCT FROM OLD.phone OR NEW.metadata IS DISTINCT FROM OLD.metadata) THEN
        NEW.retention_anonymized_at := NULL;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER customers_retention_profile_rearm
    BEFORE UPDATE OF display_name, email, phone, metadata ON customers
    FOR EACH ROW EXECUTE FUNCTION clear_customer_retention_anonymized_on_profile_change();

CREATE FUNCTION rearm_customer_retention_on_identifier_attach() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    UPDATE customers SET retention_anonymized_at = NULL
     WHERE tenant_id = NEW.tenant_id AND id = NEW.customer_id
       AND retention_anonymized_at IS NOT NULL;
    RETURN NEW;
END
$$;
CREATE TRIGGER customer_identifiers_retention_rearm
    AFTER INSERT ON customer_channel_identifiers
    FOR EACH ROW WHEN (NEW.deleted_at IS NULL)
    EXECUTE FUNCTION rearm_customer_retention_on_identifier_attach();

ALTER TABLE tenant_retention_policies
    DROP CONSTRAINT tenant_retention_policies_category_check;
ALTER TABLE tenant_retention_policies
    ADD CONSTRAINT tenant_retention_policies_category_check
    CHECK (category IN ('conversations_messages', 'attachments', 'ai_logs', 'inactive_customers')) NOT VALID;

ALTER TABLE retention_batch_outcomes
    DROP CONSTRAINT retention_batch_outcomes_category_check;
ALTER TABLE retention_batch_outcomes
    ADD CONSTRAINT retention_batch_outcomes_category_check
    CHECK (category IN ('conversations_messages', 'attachments', 'ai_logs', 'inactive_customers')) NOT VALID;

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
         WHERE p.category IN ('conversations_messages', 'attachments', 'ai_logs', 'inactive_customers')
           AND (p_tenant_id IS NULL OR p.tenant_id = p_tenant_id)
           AND (p.enabled OR (p.pending_enabled IS TRUE AND p.pending_effective_at <= now()))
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
