CREATE INDEX ai_generations_retention_candidates_idx
    ON ai_generations (tenant_id, created_at, id)
    WHERE content_expired_at IS NULL;
CREATE INDEX ai_usage_retention_candidates_idx
    ON ai_usage_records (tenant_id, created_at, id)
    WHERE content_expired_at IS NULL;
CREATE INDEX customers_inactive_retention_candidates_idx
    ON customers (tenant_id, created_at, id)
    WHERE retention_anonymized_at IS NULL AND erasure_pending_at IS NULL AND erased_at IS NULL;
