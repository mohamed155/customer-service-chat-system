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
    table_sizes(pool, "public", &MONITORED_TABLES).await
}

/// Reads catalog sizes and estimates for the named tables in a schema, including partitions.
pub async fn table_sizes(
    pool: &PgPool,
    schema_name: &str,
    table_names: &[&str],
) -> Result<Vec<TableSize>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64, i64)>(
        "WITH roots AS ( \
             SELECT c.oid, c.relname, c.relkind \
             FROM pg_class AS c \
             JOIN pg_namespace AS n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = ANY($2) AND c.relkind IN ('r', 'p') \
         ), relations AS ( \
             SELECT root.relname AS name, root.oid AS relid \
             FROM roots AS root \
             UNION \
             SELECT root.relname AS name, tree.relid \
             FROM roots AS root \
             CROSS JOIN LATERAL pg_partition_tree(root.oid) AS tree \
         ), size_estimates AS ( \
             SELECT relations.name, \
                    SUM(pg_total_relation_size(relations.relid))::bigint AS total_bytes, \
                    COALESCE(SUM(CASE WHEN c.relkind <> 'p' \
                        THEN GREATEST(c.reltuples::bigint, COALESCE(s.n_live_tup, 0), 0) \
                        END), 0)::bigint AS estimated_rows \
             FROM relations \
             JOIN pg_class AS c ON c.oid = relations.relid \
             LEFT JOIN pg_stat_user_tables AS s ON s.relid = c.oid \
             GROUP BY relations.name \
         ) \
         SELECT name, total_bytes, estimated_rows FROM size_estimates ORDER BY name",
    )
    .bind(schema_name)
    .bind(table_names)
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
