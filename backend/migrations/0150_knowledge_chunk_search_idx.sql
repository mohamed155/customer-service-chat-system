-- no-transaction
-- One CREATE INDEX CONCURRENTLY per file, as in 0069: it neither blocks writers nor can run in a
-- transaction with any other statement.
-- If a build is interrupted, drop the invalid index with DROP INDEX CONCURRENTLY knowledge_chunks_tsv_idx, then rerun.
CREATE INDEX CONCURRENTLY knowledge_chunks_tsv_idx
  ON knowledge_chunks USING GIN (tsv);
