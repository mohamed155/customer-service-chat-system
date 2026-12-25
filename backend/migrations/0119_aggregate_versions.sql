ALTER TABLE conversations
    ADD COLUMN version BIGINT NOT NULL DEFAULT 1;

ALTER TABLE customers
    ADD COLUMN version BIGINT NOT NULL DEFAULT 1;

CREATE FUNCTION increment_conversation_version() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    NEW.version := OLD.version + 1;
    RETURN NEW;
END;
$$;

CREATE FUNCTION increment_customer_version() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    NEW.version := OLD.version + 1;
    RETURN NEW;
END;
$$;

CREATE TRIGGER conversations_increment_version
    BEFORE UPDATE ON conversations
    FOR EACH ROW
    EXECUTE FUNCTION increment_conversation_version();

CREATE TRIGGER customers_increment_version
    BEFORE UPDATE ON customers
    FOR EACH ROW
    EXECUTE FUNCTION increment_customer_version();
