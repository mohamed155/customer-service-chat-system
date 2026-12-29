-- The generated column rewrites the table under an exclusive lock. The index is built in 0150.
ALTER TABLE knowledge_chunks
    ADD COLUMN tsv tsvector
    GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, content)) STORED;
