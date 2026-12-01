-- Durable dunning delivery and deleted-tenant Paddle cancellation retries.
ALTER TABLE tenant_subscriptions
  ADD COLUMN deletion_cancel_attempts integer NOT NULL DEFAULT 0,
  ADD COLUMN deletion_cancel_available_at timestamptz,
  ADD COLUMN deletion_cancel_claimed_at timestamptz,
  ADD CONSTRAINT tenant_subscriptions_deletion_cancel_attempts_check
    CHECK (deletion_cancel_attempts >= 0) NOT VALID;

SET LOCAL ROLE app_platform;

CREATE FUNCTION xtenant.billing_email_claim(p_tenant_id uuid DEFAULT NULL)
RETURNS TABLE (id uuid, tenant_id uuid, kind text, period_started_at timestamptz, attempts integer, delivered_user_ids uuid[])
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
  RETURN QUERY
  WITH due AS (
    SELECT e.id FROM billing_emails e
     WHERE e.status IN ('pending','sending') AND e.available_at <= now()
       AND (p_tenant_id IS NULL OR e.tenant_id=p_tenant_id)
       AND (e.claimed_at IS NULL OR e.claimed_at < now() - interval '5 minutes')
     ORDER BY e.available_at,e.id LIMIT 1 FOR UPDATE SKIP LOCKED
  )
  UPDATE billing_emails e SET status='sending',claimed_at=now(),attempts=e.attempts+1
    FROM due WHERE e.id=due.id
  RETURNING e.id,e.tenant_id,e.kind,e.period_started_at,e.attempts,e.delivered_user_ids;
  PERFORM xtenant._audit('billing_email_claim', NULL, NULL, 'billing_email_queue', '{}'::jsonb, interval '1 hour');
END
$$;

CREATE FUNCTION xtenant.deleted_paddle_subscriptions(p_tenant_ids uuid[])
RETURNS TABLE (tenant_id uuid, subscription_id text)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
  PERFORM xtenant._audit('deleted_paddle_subscriptions', NULL, NULL, 'billing_deleted_tenants', '{}'::jsonb, interval '1 hour');
  RETURN QUERY
    WITH due AS (
      SELECT s.tenant_id FROM tenant_subscriptions s
       WHERE s.tenant_id = ANY(p_tenant_ids) AND s.source='paddle'
         AND s.paddle_status IS DISTINCT FROM 'canceled'
         AND s.paddle_subscription_id IS NOT NULL
         AND (s.deletion_cancel_available_at IS NULL OR s.deletion_cancel_available_at <= now())
         AND (s.deletion_cancel_claimed_at IS NULL OR s.deletion_cancel_claimed_at < now()-interval '5 minutes')
       ORDER BY s.deletion_cancel_available_at NULLS FIRST,s.tenant_id LIMIT 100 FOR UPDATE OF s SKIP LOCKED
    )
    UPDATE tenant_subscriptions s SET deletion_cancel_claimed_at=now(),deletion_cancel_attempts=s.deletion_cancel_attempts+1
      FROM due WHERE s.tenant_id=due.tenant_id
    RETURNING s.tenant_id,s.paddle_subscription_id;
END
$$;

REVOKE ALL ON FUNCTION xtenant.billing_email_claim(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION xtenant.deleted_paddle_subscriptions(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.billing_email_claim(uuid) TO app_runtime;
GRANT EXECUTE ON FUNCTION xtenant.deleted_paddle_subscriptions(uuid[]) TO app_runtime;

RESET ROLE;
