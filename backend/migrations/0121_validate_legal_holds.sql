ALTER TABLE customers
    VALIDATE CONSTRAINT customers_legal_hold_fields_consistent,
    VALIDATE CONSTRAINT customers_legal_hold_membership_fkey;

ALTER TABLE conversations
    VALIDATE CONSTRAINT conversations_legal_hold_fields_consistent,
    VALIDATE CONSTRAINT conversations_legal_hold_membership_fkey;

ALTER TABLE privacy_requests
    VALIDATE CONSTRAINT privacy_requests_status_check;
