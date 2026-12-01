-- Validate only after 0107 has backfilled existing subscriptions.
ALTER TABLE tenant_subscriptions
  VALIDATE CONSTRAINT tenant_subscriptions_source_check;
ALTER TABLE tenant_subscriptions
  VALIDATE CONSTRAINT tenant_subscriptions_past_due_since_check;
