//! Catalog-only size and row estimates for the append-only tables in ADR-018.

use sqlx::PgPool;

pub const MONITORED_TABLES: [&str; 5] = [
    "messages",
    "audit_logs",
    "ai_generations",
    "ai_usage_records",
    "outbox_events",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSize {
    pub name: String,
    pub total_bytes: i64,
    pub estimated_rows: i64,
}

/// Reads only PostgreSQL catalogs and statistics. No table rows or tenant context are involved.
pub async fn monitored_table_sizes(pool: &PgPool) -> Result<Vec<TableSize>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT c.relname, pg_total_relation_size(c.oid)::bigint, \
         GREATEST(c.reltuples::bigint, COALESCE(s.n_live_tup, 0), 0)::bigint \
         FROM pg_class AS c \
         JOIN pg_namespace AS n ON n.oid = c.relnamespace \
         LEFT JOIN pg_stat_user_tables AS s ON s.relid = c.oid \
         WHERE n.nspname = 'public' AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
         ORDER BY c.relname",
    )
    .bind(MONITORED_TABLES.as_slice())
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(name, total_bytes, estimated_rows)| TableSize {
                name,
                total_bytes,
                estimated_rows,
            })
            .collect()
    })
}
