-- Allow the platform price API to commit its creation audit record through the
-- audited platform-event function.
SET LOCAL ROLE app_platform;

CREATE OR REPLACE FUNCTION xtenant.record_platform_event(
  p_action        text,
  p_actor_id      uuid,
  p_resource_type text,
  p_resource_id   text,
  p_details       jsonb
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
       ('ai_model_price.created', 'ai_model_price')
     ) THEN
    RAISE EXCEPTION 'record_platform_event does not record % on %', p_action, p_resource_type;
  END IF;
  INSERT INTO audit_logs (actor_user_id, action, resource_type, resource_id, tenant_id, details)
  VALUES (p_actor_id, p_action, p_resource_type, p_resource_id, NULL, COALESCE(p_details, '{}'::jsonb));
END
$$;

RESET ROLE;
