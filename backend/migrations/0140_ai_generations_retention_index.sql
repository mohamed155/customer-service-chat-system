CREATE INDEX ai_generations_retention_candidates_idx
    ON ai_generations (tenant_id, created_at, id)
    WHERE content_expired_at IS NULL;
