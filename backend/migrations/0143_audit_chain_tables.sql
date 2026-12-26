-- MOH-143 PR 1: private append-only chain metadata, one head per tenant/platform chain.
CREATE TABLE audit_chain_heads (
    chain_key uuid PRIMARY KEY,
    last_seq bigint NOT NULL DEFAULT 0 CHECK (last_seq >= 0),
    last_hash bytea NULL,
    CONSTRAINT audit_chain_heads_hash_length CHECK (last_hash IS NULL OR octet_length(last_hash) = 32)
);

CREATE TABLE audit_chain_links (
    chain_key uuid NOT NULL,
    seq bigint NOT NULL CHECK (seq > 0),
    audit_log_id uuid NOT NULL UNIQUE REFERENCES audit_logs(id) ON DELETE RESTRICT,
    prev_hash bytea NULL,
    hash bytea NOT NULL CHECK (octet_length(hash) = 32),
    hash_version smallint NOT NULL CHECK (hash_version = 1),
    PRIMARY KEY (chain_key, seq),
    CONSTRAINT audit_chain_links_prev_hash_length CHECK (prev_hash IS NULL OR octet_length(prev_hash) = 32)
);

ALTER TABLE audit_chain_heads ENABLE ROW LEVEL SECURITY;
ALTER TABLE audit_chain_heads FORCE ROW LEVEL SECURITY;
ALTER TABLE audit_chain_links ENABLE ROW LEVEL SECURITY;
ALTER TABLE audit_chain_links FORCE ROW LEVEL SECURITY;

-- app_owner's default privileges grant app_platform broad access to new public tables; clear
-- those inherited object grants before adding the narrow append permissions below.
REVOKE ALL ON TABLE audit_chain_heads, audit_chain_links FROM PUBLIC, app_runtime, app_platform;
GRANT SELECT, INSERT, UPDATE ON TABLE audit_chain_heads TO app_platform;
GRANT SELECT, INSERT ON TABLE audit_chain_links TO app_platform;

CREATE TRIGGER audit_chain_links_append_only
    BEFORE UPDATE OR DELETE ON audit_chain_links
    FOR EACH ROW EXECUTE FUNCTION forbid_mutation();
