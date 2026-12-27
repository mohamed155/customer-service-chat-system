ALTER TABLE ai_guardrail_settings
    ADD COLUMN mask_provider_input BOOLEAN NOT NULL DEFAULT FALSE;
