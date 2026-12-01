-- MOH-119: audited, bounded cross-tenant AI cost analytics.
SET LOCAL ROLE app_platform;

CREATE FUNCTION xtenant.platform_ai_cost_analytics(
    p_from timestamptz,
    p_to timestamptz,
    p_grouping text,
    p_actor_id uuid,
    p_limit integer
)
RETURNS TABLE (
    tenant_id uuid,
    tenant_name text,
    tenant_slug text,
    provider text,
    model text,
    period_start date,
    credential_scope text,
    currency text,
    cost_micros bigint,
    input_tokens bigint,
    output_tokens bigint,
    cached_read_tokens bigint,
    cache_write_tokens bigint,
    priced_calls bigint,
    unknown_model_calls bigint,
    not_computed_calls bigint,
    no_tokens_calls bigint
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    audit_resource text;
BEGIN
    IF p_actor_id IS NULL THEN
        RAISE EXCEPTION 'platform_ai_cost_analytics requires an actor';
    END IF;
    IF p_from >= p_to THEN
        RAISE EXCEPTION 'platform_ai_cost_analytics requires from before to';
    END IF;
    IF p_to - p_from > interval '365 days' THEN
        RAISE EXCEPTION 'platform_ai_cost_analytics range must not exceed 365 days';
    END IF;
    IF p_grouping NOT IN ('day', 'month') THEN
        RAISE EXCEPTION 'platform_ai_cost_analytics grouping must be day or month';
    END IF;
    IF p_limit NOT BETWEEN 1 AND 1001 THEN
        RAISE EXCEPTION 'platform_ai_cost_analytics limit must be between 1 and 1001';
    END IF;

    audit_resource := p_actor_id::text || '/' || p_from::text || '/' || p_to::text || '/' || p_grouping;
    PERFORM xtenant._audit(
        'platform_ai_cost_analytics',
        NULL,
        p_actor_id,
        audit_resource,
        jsonb_build_object('from', p_from, 'to', p_to, 'grouping', p_grouping),
        interval '1 hour'
    );

    RETURN QUERY
    WITH selected AS (
        SELECT r.tenant_id,
               t.name AS tenant_name,
               t.slug::text AS tenant_slug,
               r.provider,
               r.model,
               CASE
                   WHEN p_grouping = 'day' THEN (r.created_at AT TIME ZONE 'UTC')::date
                   ELSE date_trunc('month', r.created_at AT TIME ZONE 'UTC')::date
               END AS period_start,
               COALESCE(r.credential_scope, 'unknown') AS credential_scope,
               r.cost_status,
               r.cost_micros,
               r.input_tokens,
               r.output_tokens,
               r.cached_read_tokens,
               r.cache_write_tokens
          FROM ai_usage_records r
          JOIN tenants t ON t.id = r.tenant_id
         WHERE r.created_at >= p_from AND r.created_at < p_to
    ), grouped AS (
        SELECT s.tenant_id,
               s.tenant_name,
               s.tenant_slug,
               s.provider,
               s.model,
               s.period_start,
               s.credential_scope,
               'USD'::text AS currency,
               COALESCE(SUM(s.cost_micros) FILTER (WHERE s.cost_status = 'priced'), 0)::bigint AS cost_micros,
               COALESCE(SUM(s.input_tokens), 0)::bigint AS input_tokens,
               COALESCE(SUM(s.output_tokens), 0)::bigint AS output_tokens,
               COALESCE(SUM(s.cached_read_tokens), 0)::bigint AS cached_read_tokens,
               COALESCE(SUM(s.cache_write_tokens), 0)::bigint AS cache_write_tokens,
               COUNT(*) FILTER (WHERE s.cost_status = 'priced')::bigint AS priced_calls,
               COUNT(*) FILTER (WHERE s.cost_status = 'unknown_model')::bigint AS unknown_model_calls,
               COUNT(*) FILTER (WHERE s.cost_status = 'not_computed')::bigint AS not_computed_calls,
               COUNT(*) FILTER (WHERE s.cost_status = 'no_tokens')::bigint AS no_tokens_calls
          FROM selected s
         GROUP BY s.tenant_id, s.tenant_name, s.tenant_slug, s.provider, s.model,
                  s.period_start, s.credential_scope
    )
    SELECT g.tenant_id, g.tenant_name, g.tenant_slug, g.provider, g.model,
           g.period_start, g.credential_scope, g.currency, g.cost_micros,
           g.input_tokens, g.output_tokens, g.cached_read_tokens, g.cache_write_tokens,
           g.priced_calls, g.unknown_model_calls, g.not_computed_calls, g.no_tokens_calls
      FROM grouped g
     ORDER BY g.period_start DESC, g.tenant_slug, g.provider, g.model, g.credential_scope
     LIMIT p_limit;
END
$$;

REVOKE ALL ON FUNCTION xtenant.platform_ai_cost_analytics(timestamptz, timestamptz, text, uuid, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.platform_ai_cost_analytics(timestamptz, timestamptz, text, uuid, integer) TO app_runtime;

RESET ROLE;
