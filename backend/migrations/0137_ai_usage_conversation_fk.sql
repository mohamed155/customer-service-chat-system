ALTER TABLE ai_usage_records
    ADD CONSTRAINT ai_usage_records_tenant_id_conversation_id_fkey
    FOREIGN KEY (tenant_id, conversation_id)
    REFERENCES conversations (tenant_id, id) ON DELETE SET NULL (conversation_id) NOT VALID;
