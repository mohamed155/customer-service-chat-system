ALTER TABLE ai_guardrail_settings
    ADD COLUMN abuse_action TEXT NOT NULL DEFAULT 'off',
    ADD COLUMN abuse_terms TEXT[] NOT NULL DEFAULT '{}';
