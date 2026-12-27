CREATE TABLE ai_guardrail_settings (
    tenant_id UUID PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    output_personal_data TEXT NOT NULL DEFAULT 'redact'
        CHECK (output_personal_data IN ('off', 'redact', 'block')),
    output_links TEXT NOT NULL DEFAULT 'off'
        CHECK (output_links IN ('off', 'redact', 'block')),
    link_allowlist TEXT[] NOT NULL DEFAULT '{}',
    version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE ai_guardrail_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE ai_guardrail_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ai_guardrail_settings
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

ALTER TABLE ai_generations
    ADD COLUMN guard_decisions JSONB NOT NULL DEFAULT '[]'::jsonb
    CHECK (jsonb_typeof(guard_decisions) = 'array');

ALTER TABLE ai_generations
    DROP CONSTRAINT ai_generations_guard_decisions_check;
