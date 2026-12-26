-- Attribute every provider call, including tool-chain rounds, to its conversation.
ALTER TABLE ai_usage_records ADD COLUMN conversation_id UUID;

-- app_owner is subject to FORCE RLS too. Temporarily remove FORCE from both tables so
-- the cross-tenant backfill reaches historic rows. Neither table has a user UPDATE
-- trigger: ai_generations privacy fences are INSERT-only, and usage rows have no user
-- triggers, so this update cannot bump timestamps or be blocked.
ALTER TABLE ai_usage_records NO FORCE ROW LEVEL SECURITY;
ALTER TABLE ai_generations NO FORCE ROW LEVEL SECURITY;

UPDATE ai_usage_records u
   SET conversation_id = linked.conversation_id
  FROM (
      SELECT usage_record_id, (array_agg(conversation_id ORDER BY conversation_id))[1] AS conversation_id
        FROM ai_generations
       WHERE usage_record_id IS NOT NULL AND conversation_id IS NOT NULL
       GROUP BY usage_record_id
      HAVING count(DISTINCT conversation_id) = 1
  ) linked
 WHERE u.id = linked.usage_record_id;

ALTER TABLE ai_generations FORCE ROW LEVEL SECURITY;
ALTER TABLE ai_usage_records FORCE ROW LEVEL SECURITY;

ALTER TABLE ai_usage_records
    ADD CONSTRAINT ai_usage_records_tenant_id_conversation_id_fkey
    FOREIGN KEY (tenant_id, conversation_id)
    REFERENCES conversations (tenant_id, id) ON DELETE SET NULL (conversation_id) NOT VALID;
