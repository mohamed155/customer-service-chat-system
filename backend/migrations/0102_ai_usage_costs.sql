-- MOH-119: versioned platform price book and immutable per-call cost snapshot.
CREATE TABLE ai_model_prices (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    provider TEXT NOT NULL CHECK (provider IN ('openai', 'anthropic', 'gemini')),
    model TEXT NOT NULL CHECK (length(model) BETWEEN 1 AND 200),
    input_micro_usd_per_million BIGINT NOT NULL CHECK (input_micro_usd_per_million BETWEEN 0 AND 1000000000000),
    output_micro_usd_per_million BIGINT NOT NULL CHECK (output_micro_usd_per_million BETWEEN 0 AND 1000000000000),
    cached_input_micro_usd_per_million BIGINT NULL CHECK (cached_input_micro_usd_per_million BETWEEN 0 AND 1000000000000),
    cache_write_micro_usd_per_million BIGINT NULL CHECK (cache_write_micro_usd_per_million BETWEEN 0 AND 1000000000000),
    currency TEXT NOT NULL DEFAULT 'USD' CHECK (currency = 'USD'),
    effective_from TIMESTAMPTZ NOT NULL,
    created_by UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider, model, effective_from)
);

CREATE INDEX ai_model_prices_lookup_idx
    ON ai_model_prices (provider, model, effective_from DESC);


CREATE FUNCTION reject_ai_model_price_mutation() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'ai_model_prices is append-only';
END;
$$;

CREATE TRIGGER ai_model_prices_append_only
    BEFORE UPDATE OR DELETE ON ai_model_prices
    FOR EACH ROW EXECUTE FUNCTION reject_ai_model_price_mutation();

ALTER TABLE ai_usage_records
    ADD COLUMN cached_read_tokens INTEGER NULL CHECK (cached_read_tokens >= 0),
    ADD COLUMN cache_write_tokens INTEGER NULL CHECK (cache_write_tokens >= 0),
    ADD COLUMN credential_scope TEXT NULL CHECK (credential_scope IN ('platform', 'tenant')),
    ADD COLUMN cost_micros BIGINT NULL CHECK (cost_micros >= 0),
    ADD COLUMN cost_currency TEXT NULL CHECK (cost_currency = 'USD'),
    ADD COLUMN price_id UUID NULL REFERENCES ai_model_prices(id) ON DELETE RESTRICT,
    ADD COLUMN cost_status TEXT NOT NULL DEFAULT 'not_computed'
        CHECK (cost_status IN ('priced', 'unknown_model', 'no_tokens', 'not_computed')),
    ADD CONSTRAINT ai_usage_cost_state_check CHECK (
        (cost_status = 'priced' AND cost_micros IS NOT NULL AND cost_currency IS NOT NULL AND price_id IS NOT NULL)
        OR
        (cost_status <> 'priced' AND cost_micros IS NULL AND cost_currency IS NULL AND price_id IS NULL)
    );

COMMENT ON COLUMN ai_usage_records.input_tokens IS
    'Provider-reported input count, unchanged for billing allowances. Cache token counts are stored separately.';
COMMENT ON COLUMN ai_usage_records.cost_status IS
    'Historical rows remain not_computed; current rows are priced, unknown_model, or no_tokens.';

