-- Keep the metadata-only expansion separate from the table scan and index build.
-- app_owner is normally subject to FORCE RLS, so temporarily remove FORCE while
-- preserving ENABLE RLS and suppress application update triggers for this backfill.
ALTER TABLE conversations NO FORCE ROW LEVEL SECURITY;
ALTER TABLE conversations DISABLE TRIGGER USER;

UPDATE conversations
   SET closed_at = updated_at
 WHERE status IN ('resolved', 'closed')
   AND closed_at IS NULL;

ALTER TABLE conversations ENABLE TRIGGER USER;
ALTER TABLE conversations FORCE ROW LEVEL SECURITY;

CREATE INDEX conversations_retention_candidates_idx
    ON conversations (tenant_id, GREATEST(closed_at, last_activity_at), id)
    WHERE status IN ('resolved', 'closed')
      AND closed_at IS NOT NULL
      AND content_expired_at IS NULL;

CREATE INDEX outbox_retention_aggregate_idx
    ON outbox_events (tenant_id, aggregate_type, aggregate_id);

CREATE FUNCTION refresh_finished_conversation_after_message() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    UPDATE conversations
       SET content_expired_at = NULL, last_activity_at = now()
     WHERE tenant_id = NEW.tenant_id AND id = NEW.conversation_id
       AND status IN ('resolved', 'closed');
    RETURN NEW;
END
$$;
CREATE TRIGGER messages_refresh_finished_conversation
    AFTER INSERT ON messages
    FOR EACH ROW EXECUTE FUNCTION refresh_finished_conversation_after_message();
