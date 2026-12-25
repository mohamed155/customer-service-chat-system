-- Keep validation and index construction outside the 0126 schema-change transaction.
ALTER TABLE tenant_retention_policies
    VALIDATE CONSTRAINT tenant_retention_policies_category_check;
ALTER TABLE retention_batch_outcomes
    VALIDATE CONSTRAINT retention_batch_outcomes_category_check;
ALTER TABLE message_attachments
    VALIDATE CONSTRAINT message_attachments_retention_intent_check;

DROP INDEX tenant_retention_policies_claim_idx;
CREATE INDEX tenant_retention_policies_claim_idx
    ON tenant_retention_policies (lease_until, updated_at, tenant_id)
    WHERE enabled OR pending_enabled IS TRUE;

CREATE INDEX message_attachments_retention_intent_idx
    ON message_attachments (tenant_id, retention_delete_next_attempt_at, id)
    WHERE retention_delete_intent_at IS NOT NULL;

CREATE INDEX message_attachments_retention_candidate_idx
    ON message_attachments (tenant_id, id) INCLUDE (message_id)
    WHERE status = 'stored' AND storage_key IS NOT NULL;
