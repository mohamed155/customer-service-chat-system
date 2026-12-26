-- Extend the existing retention claim without losing attachment intent recovery or stale-run fencing.
SET LOCAL ROLE app_platform;
CREATE OR REPLACE FUNCTION xtenant.retention_claim(p_token UUID, p_tenant_id UUID DEFAULT NULL)
RETURNS TABLE (tenant_id UUID, category TEXT, lease_token UUID)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RETURN QUERY
    WITH candidate AS (
        SELECT p.tenant_id, p.category
          FROM public.tenant_retention_policies p
         WHERE p.category IN ('conversations_messages', 'attachments', 'ai_logs', 'inactive_customers')
           AND (p_tenant_id IS NULL OR p.tenant_id = p_tenant_id)
           AND (
                (p.category IN ('conversations_messages', 'ai_logs', 'inactive_customers')
                 AND (p.enabled OR (p.pending_enabled IS TRUE AND p.pending_effective_at <= now())))
                OR (p.category = 'attachments'
                    AND ((p.enabled OR (p.pending_enabled IS TRUE AND p.pending_effective_at <= now()))
                         OR EXISTS (SELECT 1 FROM public.message_attachments a
                                    WHERE a.tenant_id=p.tenant_id
                                      AND a.retention_delete_intent_at IS NOT NULL)))
           )
           AND (p.lease_until IS NULL OR p.lease_until < now())
           AND (p.next_run_at IS NULL OR p.next_run_at <= now())
         ORDER BY p.updated_at, p.tenant_id, p.category
         LIMIT 1 FOR UPDATE SKIP LOCKED
    )
    UPDATE public.tenant_retention_policies p
       SET lease_token=p_token, lease_until=now()+interval '5 minutes'
      FROM candidate c
     WHERE p.tenant_id=c.tenant_id AND p.category=c.category
    RETURNING p.tenant_id, p.category, p.lease_token;

    UPDATE public.retention_batch_outcomes o
       SET status='failed', completed_at=now(), failed=failed+1,
           error_code='retention_run_abandoned'
      FROM public.tenant_retention_policies p
     WHERE p.lease_token=p_token
       AND o.tenant_id=p.tenant_id AND o.category=p.category
       AND o.status='running' AND o.lease_token<>p_token;
    PERFORM xtenant._audit('retention_claim', NULL, NULL, 'retention_queue', '{}'::jsonb, interval '1 hour');
END
$$;
REVOKE ALL ON FUNCTION xtenant.retention_claim(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.retention_claim(UUID, UUID) TO app_runtime;
RESET ROLE;
