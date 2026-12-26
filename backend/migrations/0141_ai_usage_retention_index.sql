CREATE INDEX ai_usage_retention_candidates_idx
    ON ai_usage_records (tenant_id, created_at, id)
    WHERE content_expired_at IS NULL;
