-- Build indexes only after the 0124 backfill transaction releases its table lock.
CREATE INDEX conversations_retention_candidates_idx
    ON conversations (tenant_id, GREATEST(closed_at, last_activity_at), id)
    WHERE status IN ('resolved', 'closed')
      AND closed_at IS NOT NULL
      AND content_expired_at IS NULL;

CREATE INDEX outbox_retention_aggregate_idx
    ON outbox_events (tenant_id, aggregate_type, aggregate_id);
