-- Preserve accounting rows while stripping personal content after a customer requests erasure.
CREATE FUNCTION scrub_erasing_customer_ai_usage() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    inactive BOOLEAN;
BEGIN
    IF NEW.conversation_id IS NULL THEN
        RETURN NEW;
    END IF;

    SELECT (c.erasure_pending_at IS NOT NULL OR c.erased_at IS NOT NULL)
      INTO inactive
      FROM conversations a
      JOIN customers c ON c.tenant_id = a.tenant_id AND c.id = a.customer_id
     WHERE a.tenant_id = NEW.tenant_id AND a.id = NEW.conversation_id
     FOR SHARE OF c;

    IF inactive THEN
        NEW.request_content := NULL;
        NEW.response_content := NULL;
        NEW.request_id := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER customer_privacy_ai_usage_records
    BEFORE INSERT ON ai_usage_records
    FOR EACH ROW EXECUTE FUNCTION scrub_erasing_customer_ai_usage();
