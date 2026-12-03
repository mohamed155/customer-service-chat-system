-- MOH-140 slice C1: durable tenant intents for plan changes and scheduled cancellation.
ALTER TABLE tenant_subscriptions
  ADD COLUMN pending_plan_id uuid,
  ADD COLUMN pending_plan_requested_at timestamptz,
  ADD COLUMN pending_plan_effective_at timestamptz,
  ADD COLUMN pending_plan_confirmed_at timestamptz,
  ADD COLUMN pending_plan_undo_requested_at timestamptz,
  ADD COLUMN cancel_scheduled_at timestamptz,
  ADD COLUMN cancel_requested_at timestamptz,
  ADD COLUMN cancel_requested_effective_at timestamptz,
  ADD COLUMN cancel_undo_requested_at timestamptz;

ALTER TABLE billing_provider_events
  ADD COLUMN scheduled_change_known boolean NOT NULL DEFAULT false,
  ADD COLUMN scheduled_cancel_at timestamptz;

ALTER TABLE tenant_subscriptions
  ADD CONSTRAINT tenant_subscriptions_pending_plan_fk
    FOREIGN KEY (pending_plan_id) REFERENCES billing_plans(id) NOT VALID,
  ADD CONSTRAINT tenant_subscriptions_pending_plan_state_check
    CHECK ((pending_plan_id IS NULL) = (pending_plan_effective_at IS NULL)
       AND (pending_plan_id IS NULL) = (pending_plan_requested_at IS NULL)) NOT VALID,
  ADD CONSTRAINT tenant_subscriptions_pending_plan_confirmation_check
    CHECK (pending_plan_confirmed_at IS NULL OR pending_plan_id IS NOT NULL) NOT VALID;
ALTER TABLE tenant_subscriptions
  ADD CONSTRAINT tenant_subscriptions_cancel_request_state_check
    CHECK ((cancel_requested_at IS NULL) = (cancel_requested_effective_at IS NULL)) NOT VALID;
ALTER TABLE billing_provider_events
  ADD CONSTRAINT billing_provider_events_scheduled_change_check
    CHECK (scheduled_change_known OR scheduled_cancel_at IS NULL) NOT VALID;

CREATE INDEX tenant_subscriptions_pending_plan_due_idx
  ON tenant_subscriptions (pending_plan_effective_at, tenant_id)
  WHERE pending_plan_id IS NOT NULL;

SET LOCAL ROLE app_platform;
CREATE FUNCTION xtenant.billing_pending_plan_sweep()
RETURNS integer
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  v_row record;
  v_count integer := 0;
  v_cutoff timestamptz := clock_timestamp();
BEGIN
  FOR v_row IN
    SELECT tenant_id,id,plan_id,pending_plan_id,pending_plan_confirmed_at,pending_plan_effective_at
      FROM tenant_subscriptions
     WHERE pending_plan_id IS NOT NULL
       AND ((pending_plan_confirmed_at IS NOT NULL
             AND pending_plan_effective_at <= v_cutoff)
         OR (pending_plan_confirmed_at IS NULL
             AND pending_plan_effective_at <= v_cutoff - interval '24 hours'))
     ORDER BY pending_plan_effective_at,tenant_id
     LIMIT 100
     FOR UPDATE SKIP LOCKED
  LOOP
    UPDATE tenant_subscriptions
       SET plan_id=CASE WHEN v_row.pending_plan_confirmed_at IS NOT NULL
                        THEN v_row.pending_plan_id ELSE plan_id END,
           pending_plan_id=NULL,
           pending_plan_requested_at=NULL,
           pending_plan_effective_at=NULL,
           pending_plan_confirmed_at=NULL,
           pending_plan_undo_requested_at=NULL
     WHERE tenant_id=v_row.tenant_id AND id=v_row.id;

    INSERT INTO audit_logs(actor_user_id,action,resource_type,resource_id,tenant_id,details)
    VALUES (NULL,
            CASE WHEN v_row.pending_plan_confirmed_at IS NOT NULL
                 THEN 'billing_plan.pending_change_applied'
                 ELSE 'billing_plan.pending_change_unconfirmed' END,
            'billing_subscription',v_row.id::text,v_row.tenant_id,
            jsonb_build_object('previous_plan_id',v_row.plan_id,
                               'pending_plan_id',v_row.pending_plan_id,
                               'effective_at',v_row.pending_plan_effective_at));
    v_count := v_count + 1;
  END LOOP;
  RETURN v_count;
END
$$;
REVOKE ALL ON FUNCTION xtenant.billing_pending_plan_sweep() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.billing_pending_plan_sweep() TO app_runtime, app_platform;
RESET ROLE;
