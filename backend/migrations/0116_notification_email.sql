-- MOH-141: tenant-scoped notification email intent, preferences and suppression state.
-- notifications is owned by notifications; this index is the target key needed by the
-- tenant-composite reference below and does not change its data or behavior.
CREATE UNIQUE INDEX notifications_tenant_id_id_uq ON notifications (tenant_id, id);

CREATE TABLE notification_email_preferences (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    membership_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN (
        'escalation.new', 'conversation.assigned', 'ai.response_failed', 'tool.approval_required'
    )),
    enabled boolean NOT NULL,
    mode text NOT NULL CHECK (mode IN ('immediate', 'digest')),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, id),
    UNIQUE (tenant_id, membership_id, kind),
    FOREIGN KEY (tenant_id, membership_id) REFERENCES tenant_memberships (tenant_id, id)
);

CREATE TABLE notification_email_defaults (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    kind text NOT NULL CHECK (kind IN (
        'escalation.new', 'conversation.assigned', 'ai.response_failed', 'tool.approval_required'
    )),
    enabled boolean NOT NULL,
    mode text NOT NULL CHECK (mode IN ('immediate', 'digest')),
    updated_by_membership_id uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, id),
    UNIQUE (tenant_id, kind),
    FOREIGN KEY (tenant_id, updated_by_membership_id) REFERENCES tenant_memberships (tenant_id, id)
);

CREATE TABLE notification_email_digests (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    membership_id uuid NOT NULL,
    digest_day date NOT NULL,
    status text NOT NULL CHECK (status IN ('sending', 'sent', 'retry', 'failed')),
    item_count integer NOT NULL CHECK (item_count >= 0),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    available_at timestamptz NOT NULL DEFAULT now(),
    claimed_until timestamptz,
    sent_at timestamptz,
    UNIQUE (tenant_id, id),
    UNIQUE (tenant_id, membership_id, digest_day),
    FOREIGN KEY (tenant_id, membership_id) REFERENCES tenant_memberships (tenant_id, id)
);
CREATE INDEX notification_email_digests_claim_idx
    ON notification_email_digests (available_at, id)
    WHERE status IN ('sending', 'retry');

CREATE TABLE notification_email_deliveries (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    notification_id uuid NOT NULL,
    membership_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN (
        'escalation.new', 'conversation.assigned', 'ai.response_failed', 'tool.approval_required'
    )),
    status text NOT NULL CHECK (status IN (
        'pending', 'skipped', 'digest_pending', 'sending', 'sent', 'retry', 'failed'
    )),
    skip_reason text CHECK (skip_reason IS NULL OR skip_reason IN (
        'preference_off', 'member_inactive', 'address_invalid', 'address_suppressed', 'item_resolved'
    )),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0 AND attempts <= 5),
    available_at timestamptz NOT NULL DEFAULT now(),
    claimed_until timestamptz,
    sent_at timestamptz,
    digest_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, id),
    UNIQUE (notification_id),
    FOREIGN KEY (tenant_id, notification_id) REFERENCES notifications (tenant_id, id)
        ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, membership_id) REFERENCES tenant_memberships (tenant_id, id),
    FOREIGN KEY (tenant_id, digest_id) REFERENCES notification_email_digests (tenant_id, id)
        ON DELETE SET NULL (digest_id),
    CHECK ((status = 'skipped') = (skip_reason IS NOT NULL))
);
CREATE INDEX notification_email_deliveries_claim_idx
    ON notification_email_deliveries (available_at, id)
    WHERE status IN ('pending', 'retry');
CREATE INDEX notification_email_deliveries_cap_idx
    ON notification_email_deliveries (tenant_id, membership_id, sent_at)
    WHERE sent_at IS NOT NULL;
CREATE INDEX notification_email_deliveries_digest_idx
    ON notification_email_deliveries (tenant_id, membership_id)
    WHERE status = 'digest_pending';

CREATE TABLE notification_email_suppressions (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    membership_id uuid NOT NULL,
    address citext NOT NULL,
    reason text NOT NULL CHECK (reason IN ('permanent_failure')),
    created_at timestamptz NOT NULL DEFAULT now(),
    lifted_at timestamptz,
    lifted_by_membership_id uuid,
    UNIQUE (tenant_id, id),
    FOREIGN KEY (tenant_id, membership_id) REFERENCES tenant_memberships (tenant_id, id),
    FOREIGN KEY (tenant_id, lifted_by_membership_id) REFERENCES tenant_memberships (tenant_id, id)
);
CREATE UNIQUE INDEX notification_email_suppressions_active_uq
    ON notification_email_suppressions (tenant_id, membership_id, address)
    WHERE lifted_at IS NULL;

DO $$
DECLARE
  t text;
BEGIN
  FOREACH t IN ARRAY ARRAY[
    'notification_email_preferences',
    'notification_email_defaults',
    'notification_email_deliveries',
    'notification_email_digests',
    'notification_email_suppressions'
  ] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
    EXECUTE format(
      'CREATE POLICY tenant_isolation ON %I '
      'USING (tenant_id = NULLIF(current_setting(''app.tenant_id'', true), '''')::uuid) '
      'WITH CHECK (tenant_id = NULLIF(current_setting(''app.tenant_id'', true), '''')::uuid)',
      t);
  END LOOP;
END
$$;

GRANT SELECT, INSERT, UPDATE, DELETE ON notification_email_preferences,
    notification_email_defaults, notification_email_deliveries,
    notification_email_digests, notification_email_suppressions TO app_runtime;

SET LOCAL ROLE app_platform;

CREATE FUNCTION xtenant.notification_email_claim(p_lease interval DEFAULT interval '5 minutes')
RETURNS TABLE (id uuid, tenant_id uuid, kind text, row_type text)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  v_now timestamptz := clock_timestamp();
  v_lease interval := GREATEST(interval '30 seconds', LEAST(p_lease, interval '15 minutes'));
  v_count bigint;
BEGIN
  UPDATE notification_email_deliveries d
     SET status = 'failed', claimed_until = NULL
   WHERE d.status IN ('pending', 'retry', 'sending') AND d.attempts >= 5
     AND (d.status <> 'sending' OR d.claimed_until <= v_now)
     AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
          OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

  UPDATE notification_email_digests d
     SET status = 'failed', claimed_until = NULL
   WHERE d.status IN ('sending', 'retry') AND d.attempts >= 5
     AND (d.status <> 'sending' OR d.claimed_until <= v_now)
     AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
          OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

  RETURN QUERY
  WITH delivery_due AS (
    SELECT d.id FROM notification_email_deliveries d
     WHERE (d.status IN ('pending', 'retry')
            OR (d.status = 'sending' AND d.claimed_until <= v_now))
       AND d.attempts < 5 AND d.available_at <= v_now
       AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
            OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
       AND (d.claimed_until IS NULL OR d.claimed_until <= v_now)
     ORDER BY d.available_at, d.id LIMIT 100 FOR UPDATE SKIP LOCKED
  ), claimed_deliveries AS (
    UPDATE notification_email_deliveries d
       SET status = 'sending', claimed_until = v_now + v_lease, attempts = d.attempts + 1
      FROM delivery_due due WHERE d.id = due.id
    RETURNING d.id, d.tenant_id, d.kind, 'delivery'::text AS row_type, d.available_at
  ), digest_due AS (
    SELECT d.id FROM notification_email_digests d
     WHERE d.status IN ('sending', 'retry') AND d.attempts < 5 AND d.available_at <= v_now
       AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
            OR d.tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
       AND (d.claimed_until IS NULL OR d.claimed_until <= v_now)
     ORDER BY d.available_at, d.id LIMIT 100 FOR UPDATE SKIP LOCKED
  ), claimed_digests AS (
    UPDATE notification_email_digests d
       SET claimed_until = v_now + v_lease, attempts = d.attempts + 1
      FROM digest_due due WHERE d.id = due.id
    RETURNING d.id, d.tenant_id, 'digest'::text AS kind, 'digest'::text AS row_type, d.available_at
  )
  SELECT c.id, c.tenant_id, c.kind, c.row_type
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

CREATE FUNCTION xtenant.notification_email_retention(p_before timestamptz)
RETURNS bigint
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  n_deliveries bigint;
  n_digests bigint;
  v_before timestamptz := LEAST(p_before, now() - interval '1 day');
BEGIN
  DELETE FROM notification_email_deliveries
   WHERE created_at < v_before AND status IN ('sent', 'skipped', 'failed')
     AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
          OR tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);
  GET DIAGNOSTICS n_deliveries = ROW_COUNT;
  DELETE FROM notification_email_digests
   WHERE COALESCE(sent_at, available_at) < v_before AND status IN ('sent', 'failed')
     AND (NULLIF(current_setting('app.tenant_id', true), '') IS NULL
          OR tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);
  GET DIAGNOSTICS n_digests = ROW_COUNT;
  IF n_deliveries + n_digests > 0 THEN
    PERFORM xtenant._audit('notification_email_retention', NULL, NULL,
                           'notification_email_retention',
                           jsonb_build_object('deliveries', n_deliveries, 'digests', n_digests));
  END IF;
  RETURN n_deliveries + n_digests;
END
$$;
REVOKE ALL ON FUNCTION xtenant.notification_email_retention(timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION xtenant.notification_email_retention(timestamptz) TO app_runtime;

RESET ROLE;
