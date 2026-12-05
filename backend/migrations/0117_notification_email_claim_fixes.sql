-- The generation is attempts, incremented atomically on every claim. Callers compare it before
-- dispatch and on outcome writes so a reclaimed row cannot be completed by a stale worker.
SET LOCAL ROLE app_platform;
DROP FUNCTION xtenant.notification_email_claim(interval);
CREATE FUNCTION xtenant.notification_email_claim(p_lease interval DEFAULT interval '5 minutes')
RETURNS TABLE (id uuid, tenant_id uuid, kind text, row_type text, attempts integer)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  v_now timestamptz := clock_timestamp();
  v_lease interval := GREATEST(interval '30 seconds', LEAST(p_lease, interval '15 minutes'));
  v_count bigint;
BEGIN
  UPDATE notification_email_deliveries d SET status = 'failed', claimed_until = NULL
   WHERE d.status IN ('pending', 'retry', 'sending') AND d.attempts >= 5
     AND (d.status <> 'sending' OR d.claimed_until <= v_now)
     AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
          OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);
  UPDATE notification_email_digests d SET status = 'failed', claimed_until = NULL
   WHERE d.status IN ('sending', 'retry') AND d.attempts >= 5
     AND (d.status <> 'sending' OR d.claimed_until <= v_now)
     AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
          OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

  RETURN QUERY
  WITH delivery_due AS (
    SELECT d.id FROM notification_email_deliveries d
     WHERE (d.status IN ('pending', 'retry') OR (d.status = 'sending' AND d.claimed_until <= v_now))
       AND d.attempts < 5 AND d.available_at <= v_now
       AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
            OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
       AND (d.claimed_until IS NULL OR d.claimed_until <= v_now)
     ORDER BY d.available_at, d.id LIMIT 100 FOR UPDATE SKIP LOCKED
  ), claimed_deliveries AS (
    UPDATE notification_email_deliveries d
       SET status = 'sending', claimed_until = v_now + v_lease, attempts = d.attempts + 1
      FROM delivery_due due WHERE d.id = due.id
    RETURNING d.id, d.tenant_id, d.kind, 'delivery'::text AS row_type, d.available_at, d.attempts
  ), digest_due AS (
    SELECT d.id FROM notification_email_digests d
     WHERE d.status IN ('sending', 'retry') AND d.attempts < 5 AND d.available_at <= v_now
       AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
            OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
       AND (d.claimed_until IS NULL OR d.claimed_until <= v_now)
     ORDER BY d.available_at, d.id LIMIT 100 FOR UPDATE SKIP LOCKED
  ), claimed_digests AS (
    UPDATE notification_email_digests d
       SET status = 'sending', claimed_until = v_now + v_lease, attempts = d.attempts + 1
      FROM digest_due due WHERE d.id = due.id
    RETURNING d.id, d.tenant_id, 'digest'::text AS kind, 'digest'::text AS row_type, d.available_at, d.attempts
  )
  SELECT c.id, c.tenant_id, c.kind, c.row_type, c.attempts
    FROM (SELECT * FROM claimed_deliveries UNION ALL SELECT * FROM claimed_digests) c
   ORDER BY c.available_at, c.id;
  GET DIAGNOSTICS v_count = ROW_COUNT;
  IF v_count > 0 THEN
    PERFORM xtenant._audit('notification_email_claim', NULL, NULL, 'notification_email_queue',
                           jsonb_build_object('claimed', v_count), interval '1 minute');
  END IF;
END
$$;
REVOKE ALL ON FUNCTION xtenant.notification_email_claim(interval) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.notification_email_claim(interval) TO app_runtime;

-- Queue census includes due pending/retry/digest_pending rows and expired sending leases only.
-- No recipient, tenant, or row content leaves this aggregate; app_runtime can only call it audited.
CREATE FUNCTION xtenant.notification_email_queue_stats()
RETURNS TABLE (queue_depth bigint, oldest_due_at timestamptz)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE v_now timestamptz := clock_timestamp();
BEGIN
  RETURN QUERY
  SELECT count(*)::bigint, min(q.available_at)
    FROM (
      SELECT d.available_at FROM notification_email_deliveries d
       WHERE d.available_at <= v_now AND (
         d.status IN ('pending', 'retry', 'digest_pending') OR
         (d.status = 'sending' AND d.claimed_until <= v_now))
      UNION ALL
      SELECT g.available_at FROM notification_email_digests g
       WHERE g.available_at <= v_now AND (
         g.status = 'retry' OR (g.status = 'sending' AND g.claimed_until <= v_now))
    ) q;
  PERFORM xtenant._audit('notification_email_queue_stats', NULL, NULL,
                         'notification_email_queue', '{}'::jsonb, interval '1 minute');
END
$$;
REVOKE ALL ON FUNCTION xtenant.notification_email_queue_stats() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.notification_email_queue_stats() TO app_runtime;
RESET ROLE;
