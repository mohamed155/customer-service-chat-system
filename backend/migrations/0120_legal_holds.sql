ALTER TABLE customers
    ADD COLUMN legal_hold_at TIMESTAMPTZ,
    ADD COLUMN legal_hold_by_membership_id UUID,
    ADD COLUMN legal_hold_reason TEXT,
    ADD CONSTRAINT customers_legal_hold_fields_consistent CHECK (
        (legal_hold_at IS NULL AND legal_hold_by_membership_id IS NULL AND legal_hold_reason IS NULL)
        OR (legal_hold_at IS NOT NULL AND legal_hold_by_membership_id IS NOT NULL
            AND (legal_hold_reason IS NULL OR length(legal_hold_reason) <= 500))
    ),
    ADD CONSTRAINT customers_legal_hold_membership_fkey
        FOREIGN KEY (tenant_id, legal_hold_by_membership_id)
        REFERENCES tenant_memberships (tenant_id, id);

ALTER TABLE conversations
    ADD COLUMN legal_hold_at TIMESTAMPTZ,
    ADD COLUMN legal_hold_by_membership_id UUID,
    ADD COLUMN legal_hold_reason TEXT,
    ADD CONSTRAINT conversations_legal_hold_fields_consistent CHECK (
        (legal_hold_at IS NULL AND legal_hold_by_membership_id IS NULL AND legal_hold_reason IS NULL)
        OR (legal_hold_at IS NOT NULL AND legal_hold_by_membership_id IS NOT NULL
            AND (legal_hold_reason IS NULL OR length(legal_hold_reason) <= 500))
    ),
    ADD CONSTRAINT conversations_legal_hold_membership_fkey
        FOREIGN KEY (tenant_id, legal_hold_by_membership_id)
        REFERENCES tenant_memberships (tenant_id, id);

CREATE INDEX customers_held_tenant_idx
    ON customers (tenant_id, id) WHERE legal_hold_at IS NOT NULL;

CREATE INDEX conversations_held_tenant_idx
    ON conversations (tenant_id, id) WHERE legal_hold_at IS NOT NULL;

ALTER TABLE privacy_requests DROP CONSTRAINT privacy_requests_status_check;
ALTER TABLE privacy_requests ADD CONSTRAINT privacy_requests_status_check
    CHECK (status IN ('queued', 'running', 'completed', 'failed', 'expired', 'held'));
