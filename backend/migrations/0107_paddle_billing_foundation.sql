-- MOH-140 phase 2: Paddle-owned state, normalized webhook events and the dunning outbox.

ALTER TABLE billing_plans
  ADD COLUMN provider_price_id text;

CREATE UNIQUE INDEX billing_plans_provider_price_id_uq
  ON billing_plans (provider_price_id)
  WHERE provider_price_id IS NOT NULL;

ALTER TABLE tenant_subscriptions
  ADD COLUMN source text NOT NULL DEFAULT 'manual',
  ADD COLUMN paddle_subscription_id text,
  ADD COLUMN paddle_customer_id text,
  ADD COLUMN provider_occurred_at timestamptz,
  ADD COLUMN provider_event_id text,
  ADD COLUMN paddle_status text,
  ADD COLUMN past_due_since timestamptz,
  ADD COLUMN next_billed_at timestamptz;

ALTER TABLE tenant_subscriptions
  ADD CONSTRAINT tenant_subscriptions_source_check
    CHECK (source IN ('manual', 'paddle')) NOT VALID,
  ADD CONSTRAINT tenant_subscriptions_past_due_since_check
    CHECK (status <> 'past_due' OR past_due_since IS NOT NULL) NOT VALID;

CREATE UNIQUE INDEX tenant_subscriptions_paddle_subscription_id_uq
  ON tenant_subscriptions (paddle_subscription_id)
  WHERE paddle_subscription_id IS NOT NULL;

-- Existing delinquent accounts may already have served their full grace period. Do not restart
-- their clock when this migration is deployed.
SET LOCAL ROLE app_platform;
UPDATE tenant_subscriptions
   SET past_due_since = LEAST(updated_at, now() - interval '7 days')
 WHERE status = 'past_due';
RESET ROLE;

CREATE TABLE billing_checkouts (
  id uuid PRIMARY KEY DEFAULT uuidv7(),
  tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
  plan_id uuid NOT NULL REFERENCES billing_plans(id) ON DELETE RESTRICT,
  paddle_transaction_id text UNIQUE,
  bound_subscription_id text,
  status text NOT NULL DEFAULT 'open',
  created_at timestamptz NOT NULL DEFAULT now(),
  expires_at timestamptz NOT NULL,
  CONSTRAINT billing_checkouts_status_check
    CHECK (status IN ('open', 'completed', 'conflict', 'expired', 'detached'))
);

CREATE INDEX billing_checkouts_tenant_created_idx
  ON billing_checkouts (tenant_id, created_at DESC, id DESC);

ALTER TABLE billing_checkouts ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing_checkouts FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON billing_checkouts
  USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
  WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

CREATE TABLE billing_transactions (
  id uuid PRIMARY KEY DEFAULT uuidv7(),
  tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
  paddle_transaction_id text NOT NULL UNIQUE,
  paddle_subscription_id text,
  currency_code text NOT NULL,
  total_amount_cents bigint NOT NULL,
  tax_amount_cents bigint NOT NULL DEFAULT 0,
  status text NOT NULL,
  paid_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT billing_transactions_currency_check CHECK (currency_code ~ '^[A-Z]{3}$'),
  CONSTRAINT billing_transactions_amount_check
    CHECK (total_amount_cents >= 0 AND tax_amount_cents >= 0 AND tax_amount_cents <= total_amount_cents),
  CONSTRAINT billing_transactions_status_check CHECK (status = 'completed')
);

CREATE INDEX billing_transactions_tenant_paid_idx
  ON billing_transactions (tenant_id, paid_at DESC, id DESC);

ALTER TABLE billing_transactions ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing_transactions FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON billing_transactions
  USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
  WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

CREATE TABLE billing_provider_events (
  id uuid PRIMARY KEY DEFAULT uuidv7(),
  paddle_event_id text NOT NULL UNIQUE,
  event_type text NOT NULL,
  occurred_at timestamptz NOT NULL,
  paddle_subscription_id text,
  paddle_transaction_id text,
  paddle_customer_id text,
  price_ids text[] NOT NULL DEFAULT '{}',
  subscription_status text,
  currency_code text,
  total_amount_cents bigint,
  tax_amount_cents bigint,
  period_starts_at timestamptz,
  period_ends_at timestamptz,
  state text NOT NULL DEFAULT 'pending',
  attempts integer NOT NULL DEFAULT 0,
  available_at timestamptz NOT NULL DEFAULT now(),
  claimed_at timestamptz,
  applied_at timestamptz,
  error_code text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT billing_provider_events_type_check
    CHECK (length(event_type) BETWEEN 1 AND 100),
  CONSTRAINT billing_provider_events_price_ids_check
    CHECK (cardinality(price_ids) <= 100),
  CONSTRAINT billing_provider_events_state_check
    CHECK (state IN ('pending', 'applied', 'ignored', 'unmatched', 'conflict', 'unknown_price', 'failed')),
  CONSTRAINT billing_provider_events_attempts_check CHECK (attempts >= 0),
  CONSTRAINT billing_provider_events_amount_check
    CHECK ((total_amount_cents IS NULL OR total_amount_cents >= 0)
       AND (tax_amount_cents IS NULL OR tax_amount_cents >= 0))
);

CREATE INDEX billing_provider_events_claim_idx
  ON billing_provider_events (available_at, id)
  WHERE state IN ('pending', 'failed');
CREATE INDEX billing_provider_events_issue_idx
  ON billing_provider_events (created_at DESC, id DESC)
  WHERE state IN ('failed', 'unmatched', 'conflict', 'unknown_price');
CREATE INDEX billing_provider_events_subscription_order_idx
  ON billing_provider_events (paddle_subscription_id, occurred_at DESC, id DESC)
  WHERE paddle_subscription_id IS NOT NULL;

CREATE TABLE billing_emails (
  id uuid PRIMARY KEY DEFAULT uuidv7(),
  tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
  kind text NOT NULL,
  period_started_at timestamptz NOT NULL,
  available_at timestamptz NOT NULL,
  status text NOT NULL DEFAULT 'pending',
  attempts integer NOT NULL DEFAULT 0,
  claimed_at timestamptz,
  sent_at timestamptz,
  last_error text,
  delivered_user_ids uuid[] NOT NULL DEFAULT '{}',
  created_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT billing_emails_kind_check
    CHECK (kind IN ('past_due_started', 'past_due_day_3', 'past_due_day_6', 'paused', 'canceled')),
  CONSTRAINT billing_emails_status_check CHECK (status IN ('pending', 'sending', 'sent')),
  CONSTRAINT billing_emails_attempts_check CHECK (attempts >= 0),
  CONSTRAINT billing_emails_period_kind_uq UNIQUE (tenant_id, kind, period_started_at)
);

-- Existing past-due tenants were backfilled as already beyond the grace boundary; enqueue the
-- corresponding paused notice once so deployment does not silently suppress it.
GRANT SELECT, INSERT, UPDATE, DELETE ON billing_checkouts, billing_transactions, billing_emails,
  billing_provider_events TO app_runtime;
GRANT SELECT, INSERT, UPDATE, DELETE ON billing_checkouts, billing_transactions, billing_emails,
  billing_provider_events TO app_platform;

SET LOCAL ROLE app_platform;
INSERT INTO billing_emails (tenant_id,kind,period_started_at,available_at)
SELECT tenant_id,'paused',past_due_since,now()
  FROM tenant_subscriptions
 WHERE status='past_due' AND past_due_since + interval '7 days' <= now()
ON CONFLICT (tenant_id,kind,period_started_at) DO NOTHING;
RESET ROLE;

CREATE INDEX billing_emails_due_idx
  ON billing_emails (available_at, id)
  WHERE status IN ('pending', 'sending');

ALTER TABLE billing_emails ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing_emails FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON billing_emails
  USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
  WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

-- Refuse an operator's manual overwrite of a live Paddle assignment. Once Paddle has canceled it,
-- an operator can make a manual assignment; the detached Paddle ID can no longer resolve events.
SET LOCAL ROLE app_platform;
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
       SET status='conflict'
     WHERE tenant_id=p_tenant_id
       AND status IN ('open','completed');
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

RESET ROLE;
