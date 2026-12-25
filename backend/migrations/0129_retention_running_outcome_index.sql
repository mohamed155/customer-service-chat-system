CREATE INDEX retention_batch_outcomes_running_tenant_category_idx
    ON retention_batch_outcomes (tenant_id, category)
    WHERE status = 'running';
