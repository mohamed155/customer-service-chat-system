CREATE INDEX customers_inactive_retention_candidates_idx
    ON customers (tenant_id, created_at, id)
    WHERE retention_anonymized_at IS NULL AND erasure_pending_at IS NULL AND erased_at IS NULL;
