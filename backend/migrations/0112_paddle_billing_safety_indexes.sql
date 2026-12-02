-- Retention scans only completed outcomes; keep the hot pending/issue indexes separate.
CREATE INDEX billing_provider_events_applied_retention_idx
  ON billing_provider_events (applied_at, id)
  WHERE state IN ('applied', 'ignored') AND applied_at IS NOT NULL;

ALTER TABLE tenant_subscriptions
  ADD CONSTRAINT tenant_subscriptions_paddle_status_required_check
    CHECK (source <> 'paddle' OR paddle_status IS NOT NULL) NOT VALID;

SET LOCAL ROLE app_platform;

-- A detached checkout is historical evidence, not an active tenant resolution mapping.
CREATE OR REPLACE FUNCTION xtenant.platform_subscription_set(
  p_actor_id uuid, p_tenant_id uuid, p_plan_id uuid, p_status text
) RETURNS TABLE (outcome text, subscription_id uuid, plan_id uuid, status text)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
#variable_conflict use_column
DECLARE
  v_plan_status text;
  v_before record;
  v_id uuid;
  v_email_period timestamptz;
BEGIN
  SELECT bp.status INTO v_plan_status FROM billing_plans bp WHERE bp.id = p_plan_id FOR UPDATE;
  IF NOT FOUND THEN
    RETURN QUERY SELECT 'plan_not_found'::text, NULL::uuid, NULL::uuid, NULL::text;
    RETURN;
  END IF;

  SELECT s.id, s.plan_id, s.status, s.source, s.paddle_subscription_id, s.paddle_status,
         s.past_due_since INTO v_before
    FROM tenant_subscriptions s WHERE s.tenant_id = p_tenant_id FOR UPDATE;

  IF v_plan_status = 'retired' AND (NOT FOUND OR v_before.plan_id <> p_plan_id) THEN
    RETURN QUERY SELECT 'retired_plan'::text, NULL::uuid, NULL::uuid, NULL::text;
    RETURN;
  END IF;
  IF FOUND AND v_before.source = 'paddle'
     AND v_before.paddle_status IS DISTINCT FROM 'canceled' THEN
    RETURN QUERY SELECT 'provider_managed'::text, NULL::uuid, NULL::uuid, NULL::text;
    RETURN;
  END IF;

  IF FOUND AND v_before.source = 'paddle' AND v_before.paddle_subscription_id IS NOT NULL THEN
    UPDATE billing_checkouts
       SET status='detached'
     WHERE tenant_id=p_tenant_id
       AND (status IN ('open','completed')
            OR (status='expired' AND bound_subscription_id=v_before.paddle_subscription_id));
  END IF;

  INSERT INTO tenant_subscriptions
    (tenant_id, plan_id, status, assigned_by, source, paddle_subscription_id,
     paddle_customer_id, paddle_status, provider_occurred_at, provider_event_id, past_due_since)
  VALUES
    (p_tenant_id, p_plan_id, p_status, p_actor_id, 'manual', NULL, NULL, NULL, NULL, NULL,
     CASE WHEN p_status = 'past_due' THEN now() ELSE NULL END)
  ON CONFLICT (tenant_id) DO UPDATE SET
    plan_id = EXCLUDED.plan_id,
    status = EXCLUDED.status,
    assigned_by = EXCLUDED.assigned_by,
    source = 'manual',
    paddle_subscription_id = NULL,
    paddle_customer_id = NULL,
    paddle_status = NULL,
    provider_occurred_at = NULL,
    provider_event_id = NULL,
    past_due_since = CASE
      WHEN EXCLUDED.status <> 'past_due' THEN NULL
      WHEN tenant_subscriptions.status = 'past_due'
        THEN tenant_subscriptions.past_due_since
      ELSE now()
    END
  RETURNING id INTO v_id;

  INSERT INTO audit_logs (actor_user_id, action, resource_type, resource_id, tenant_id, details)
  VALUES (NULLIF(p_actor_id, '00000000-0000-0000-0000-000000000000'::uuid),
          'billing_subscription.changed', 'billing_subscription', v_id::text, p_tenant_id,
          jsonb_build_object('plan_id', p_plan_id, 'status', p_status,
                             'source', 'manual', 'previous_plan_id', v_before.plan_id,
                             'previous_status', v_before.status));

  RETURN QUERY SELECT 'ok'::text, v_id, p_plan_id, p_status;

  IF p_status = 'past_due' AND v_before.status IS DISTINCT FROM 'past_due' THEN
    SELECT past_due_since INTO v_email_period FROM tenant_subscriptions WHERE id=v_id;
    INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at)
    VALUES
      (p_tenant_id,'past_due_started',v_email_period,now()),
      (p_tenant_id,'past_due_day_3',v_email_period,v_email_period+interval '3 days'),
      (p_tenant_id,'past_due_day_6',v_email_period,v_email_period+interval '6 days'),
      (p_tenant_id,'paused',v_email_period,v_email_period+interval '7 days')
    ON CONFLICT (tenant_id,kind,period_started_at) DO NOTHING;
  ELSIF p_status = 'canceled' AND v_before.status IS DISTINCT FROM 'canceled' THEN
    INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at)
    VALUES (p_tenant_id,'canceled',now(),now())
    ON CONFLICT (tenant_id,kind,period_started_at) DO NOTHING;
  END IF;
END
$$;

CREATE OR REPLACE FUNCTION xtenant.billing_provider_event_tenant(
  p_transaction_id text,
  p_subscription_id text,
  p_event_id text
) RETURNS uuid
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  v_tenant uuid;
  v_transaction_tenant uuid;
  v_subscription_tenant uuid;
BEGIN
  IF p_event_id IS NULL OR length(p_event_id) > 100 THEN
    RAISE EXCEPTION 'invalid provider event identifier';
  END IF;
  IF p_transaction_id IS NOT NULL THEN
    SELECT c.tenant_id INTO v_transaction_tenant FROM billing_checkouts c
      WHERE c.paddle_transaction_id = p_transaction_id
        AND c.status NOT IN ('conflict','detached') LIMIT 1;
  END IF;
  IF p_subscription_id IS NOT NULL THEN
    SELECT s.tenant_id INTO v_subscription_tenant FROM tenant_subscriptions s
      WHERE s.paddle_subscription_id = p_subscription_id LIMIT 1;
    IF v_subscription_tenant IS NULL THEN
      SELECT c.tenant_id INTO v_subscription_tenant FROM billing_checkouts c
        WHERE c.bound_subscription_id = p_subscription_id
          AND c.status NOT IN ('conflict','detached') LIMIT 1;
    END IF;
  END IF;
  IF v_transaction_tenant IS NOT NULL AND v_subscription_tenant IS NOT NULL
     AND v_transaction_tenant <> v_subscription_tenant THEN
    PERFORM xtenant._audit('billing_provider_event_tenant_conflict', NULL, NULL, p_event_id,
                           jsonb_build_object('transaction_mapped', true, 'subscription_mapped', true));
    RETURN NULL;
  END IF;
  v_tenant := COALESCE(v_transaction_tenant, v_subscription_tenant);
  PERFORM xtenant._audit('billing_provider_event_tenant', v_tenant, NULL, p_event_id,
                         jsonb_build_object('transaction_mapped', p_transaction_id IS NOT NULL,
                                            'subscription_mapped', p_subscription_id IS NOT NULL));
  RETURN v_tenant;
END
$$;

CREATE FUNCTION xtenant.billing_provider_event_is_detached(
  p_transaction_id text,
  p_subscription_id text,
  p_event_id text
) RETURNS boolean
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  v_detached boolean;
BEGIN
  IF p_event_id IS NULL OR length(p_event_id) > 100 THEN
    RAISE EXCEPTION 'invalid provider event identifier';
  END IF;
  SELECT EXISTS (
    SELECT 1 FROM billing_checkouts c
     WHERE c.status='detached'
       AND ((p_transaction_id IS NOT NULL AND c.paddle_transaction_id=p_transaction_id)
         OR (p_subscription_id IS NOT NULL AND c.bound_subscription_id=p_subscription_id))
  ) INTO v_detached;
  PERFORM xtenant._audit('billing_provider_event_detached', NULL, NULL, p_event_id,
                         jsonb_build_object('detached', v_detached));
  RETURN v_detached;
END
$$;

REVOKE ALL ON FUNCTION xtenant.billing_provider_event_is_detached(text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.billing_provider_event_is_detached(text,text,text) TO app_runtime;

RESET ROLE;
