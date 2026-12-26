-- Backfill one tenant at a time so app_owner's forced RLS remains enabled.
DO $$
DECLARE
    current_tenant UUID;
BEGIN
    FOR current_tenant IN SELECT id FROM tenants ORDER BY id LOOP
        PERFORM set_config('app.tenant_id', current_tenant::text, true);
        UPDATE ai_usage_records u
           SET conversation_id = linked.conversation_id
          FROM (
              SELECT usage_record_id,
                     (array_agg(conversation_id ORDER BY conversation_id))[1] AS conversation_id
                FROM ai_generations
               WHERE tenant_id = current_tenant
                 AND usage_record_id IS NOT NULL
                 AND conversation_id IS NOT NULL
               GROUP BY usage_record_id
              HAVING count(DISTINCT conversation_id) = 1
          ) linked
         WHERE u.tenant_id = current_tenant
           AND u.id = linked.usage_record_id;
    END LOOP;
END
$$;
