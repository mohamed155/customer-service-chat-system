-- Audited resolver: client payloads never contain tenant identity, and custom_data is never used.
SET LOCAL ROLE app_platform;

CREATE FUNCTION xtenant.billing_provider_event_tenant(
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
        AND c.status <> 'conflict' LIMIT 1;
  END IF;
  IF p_subscription_id IS NOT NULL THEN
    SELECT s.tenant_id INTO v_subscription_tenant FROM tenant_subscriptions s
      WHERE s.paddle_subscription_id = p_subscription_id LIMIT 1;
    IF v_subscription_tenant IS NULL THEN
      SELECT c.tenant_id INTO v_subscription_tenant FROM billing_checkouts c
        WHERE c.bound_subscription_id = p_subscription_id
          AND c.status <> 'conflict' LIMIT 1;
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

REVOKE ALL ON FUNCTION xtenant.billing_provider_event_tenant(text, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.billing_provider_event_tenant(text, text, text) TO app_runtime;

-- Exact allowlist for the new platform actions; all other global audit writes remain denied.
CREATE OR REPLACE FUNCTION xtenant.record_platform_event(
  p_action text, p_actor_id uuid, p_resource_type text, p_resource_id text, p_details jsonb
) RETURNS void
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
  IF (p_action, p_resource_type) NOT IN (
       ('tenant.access_denied', 'tenant'),
       ('billing_plan.created', 'billing_plan'),
       ('billing_plan.status_changed', 'billing_plan'),
       ('ai_model_price.created', 'ai_model_price'),
       ('billing_plan.provider_price_changed', 'billing_plan'),
       ('billing_provider_event.retried', 'billing_provider_event')
     ) THEN
    RAISE EXCEPTION 'record_platform_event does not record % on %', p_action, p_resource_type;
  END IF;
  INSERT INTO audit_logs (actor_user_id, action, resource_type, resource_id, tenant_id, details)
  VALUES (p_actor_id, p_action, p_resource_type, p_resource_id, NULL, COALESCE(p_details, '{}'::jsonb));
END
$$;

RESET ROLE;
