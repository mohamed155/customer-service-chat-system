ALTER TABLE tenant_retention_policies
    VALIDATE CONSTRAINT tenant_retention_policies_category_check;
ALTER TABLE retention_batch_outcomes
    VALIDATE CONSTRAINT retention_batch_outcomes_category_check;
ALTER TABLE ai_generations
    VALIDATE CONSTRAINT ai_generations_retention_content_check;
ALTER TABLE ai_usage_records
    VALIDATE CONSTRAINT ai_usage_retention_content_check;
