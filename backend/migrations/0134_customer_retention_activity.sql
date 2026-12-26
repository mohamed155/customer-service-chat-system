-- A personal-data edit after anonymization restarts the inactivity period.
ALTER TABLE customers ADD COLUMN retention_activity_at TIMESTAMPTZ;

CREATE OR REPLACE FUNCTION clear_customer_retention_anonymized_on_profile_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (OLD.retention_anonymized_at IS NOT NULL OR OLD.retention_activity_at IS NOT NULL)
       AND NEW.retention_anonymized_at IS NOT DISTINCT FROM OLD.retention_anonymized_at
       AND (NEW.display_name IS DISTINCT FROM OLD.display_name OR NEW.email IS DISTINCT FROM OLD.email OR
            NEW.phone IS DISTINCT FROM OLD.phone OR NEW.metadata IS DISTINCT FROM OLD.metadata) THEN
        NEW.retention_anonymized_at := NULL;
        NEW.retention_activity_at := clock_timestamp();
    END IF;
    RETURN NEW;
END
$$;

CREATE OR REPLACE FUNCTION rearm_customer_retention_on_identifier_attach() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    UPDATE customers SET retention_anonymized_at=NULL, retention_activity_at=clock_timestamp()
     WHERE tenant_id=NEW.tenant_id AND id=NEW.customer_id
       AND (retention_anonymized_at IS NOT NULL OR retention_activity_at IS NOT NULL);
    RETURN NEW;
END
$$;
