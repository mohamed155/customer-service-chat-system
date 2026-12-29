-- no-transaction
-- One CREATE INDEX CONCURRENTLY per file, as in 0069: it neither blocks writers nor can run in a
-- transaction with any other statement.
CREATE INDEX CONCURRENTLY IF NOT EXISTS knowledge_chunks_tsv_idx
  ON knowledge_chunks USING GIN (tsv);
