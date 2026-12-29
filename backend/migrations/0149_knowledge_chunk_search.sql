ALTER TABLE knowledge_chunks
    ADD COLUMN tsv tsvector
    GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, content)) STORED;

CREATE INDEX knowledge_chunks_tsv_idx
    ON knowledge_chunks USING GIN (tsv);
