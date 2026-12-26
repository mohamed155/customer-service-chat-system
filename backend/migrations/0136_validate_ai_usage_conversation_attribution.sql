ALTER TABLE ai_usage_records
    VALIDATE CONSTRAINT ai_usage_records_tenant_id_conversation_id_fkey;

CREATE INDEX ai_usage_records_conversation_retention_idx
    ON ai_usage_records (tenant_id, conversation_id, created_at, id)
    WHERE conversation_id IS NOT NULL;
