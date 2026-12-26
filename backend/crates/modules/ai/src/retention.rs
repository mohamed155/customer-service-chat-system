//! AI owner operations for conversation and policy retention.

use sqlx::PgConnection;
use uuid::Uuid;

/// Removes request/response content and correlation IDs while retaining usage metrics.
pub async fn scrub_conversation(
    conn: &mut PgConnection,
    tenant: Uuid,
    conversation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE ai_usage_records SET request_content = NULL, response_content = NULL, request_id = NULL,
             content_expired_at = COALESCE(content_expired_at, now())
         WHERE tenant_id = $1 AND id IN (
            SELECT usage_record_id FROM ai_generations
             WHERE tenant_id = $1 AND conversation_id = $2 AND usage_record_id IS NOT NULL
         ) OR (tenant_id = $1 AND conversation_id = $2)",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE ai_generations SET request_id = NULL, content_expired_at = COALESCE(content_expired_at, now())
         WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetentionRecordKind {
    Generation,
    Usage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetentionRecord {
    pub id: Uuid,
    pub kind: RetentionRecordKind,
}

/// Lists a bounded, keyset page from AI-owned tables. Policy and subject eligibility are
/// rechecked by the caller before each mutation; the cursor advances across ineligible rows.
pub async fn retention_candidates(
    conn: &mut PgConnection,
    tenant: Uuid,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
    after: Option<Uuid>,
) -> sqlx::Result<(Vec<RetentionRecord>, Option<Uuid>)> {
    let rows: Vec<(Uuid, i16)> = sqlx::query_as(
        "SELECT id, kind FROM (
            SELECT id, 0::smallint AS kind FROM ai_generations
             WHERE tenant_id=$1 AND created_at<$2 AND content_expired_at IS NULL
               AND id>COALESCE($3,'00000000-0000-0000-0000-000000000000'::uuid)
            UNION ALL
            SELECT id, 1::smallint AS kind FROM ai_usage_records
             WHERE tenant_id=$1 AND created_at<$2 AND content_expired_at IS NULL
               AND conversation_id IS NOT NULL
               AND id>COALESCE($3,'00000000-0000-0000-0000-000000000000'::uuid)
         ) records ORDER BY id LIMIT 100",
    )
    .bind(tenant)
    .bind(cutoff)
    .bind(after)
    .fetch_all(&mut *conn)
    .await?;
    let cursor = rows.last().map(|(id, _)| *id);
    let records = rows
        .into_iter()
        .map(|(id, kind)| RetentionRecord {
            id,
            kind: if kind == 0 {
                RetentionRecordKind::Generation
            } else {
                RetentionRecordKind::Usage
            },
        })
        .collect();
    Ok((records, cursor))
}

/// Scrubs one expired row while preserving usage, model/provider, status, timestamps and links.
pub async fn scrub_record(
    conn: &mut PgConnection,
    tenant: Uuid,
    record: RetentionRecord,
    cutoff: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>,
) -> sqlx::Result<bool> {
    let result = match record.kind {
        RetentionRecordKind::Generation => sqlx::query(
            "UPDATE ai_generations SET request_id=NULL, content_expired_at=now()
             WHERE tenant_id=$1 AND id=$2 AND created_at<$3 AND content_expired_at IS NULL",
        )
        .bind(tenant).bind(record.id).bind(cutoff).execute(&mut *conn).await?,
        RetentionRecordKind::Usage => sqlx::query(
            "UPDATE ai_usage_records SET request_content=NULL, response_content=NULL, request_id=NULL,
                 content_expired_at=now()
             WHERE tenant_id=$1 AND id=$2 AND created_at<$3 AND content_expired_at IS NULL
               AND (conversation_id IS NOT NULL OR EXISTS (
                   SELECT 1 FROM ai_generations g WHERE g.tenant_id=$1 AND g.usage_record_id=$2
               ))",
        )
        .bind(tenant).bind(record.id).bind(cutoff).execute(&mut *conn).await?,
    };
    Ok(result.rows_affected() == 1)
}

/// Returns conversation links owned by this AI record. An empty list means it is unattributed.
pub async fn record_conversation_ids(
    conn: &mut PgConnection,
    tenant: Uuid,
    record: RetentionRecord,
) -> sqlx::Result<Vec<Uuid>> {
    match record.kind {
        RetentionRecordKind::Generation => sqlx::query_scalar(
            "SELECT conversation_id FROM ai_generations WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant)
        .bind(record.id)
        .fetch_optional(&mut *conn)
        .await
        .map(|row: Option<Uuid>| row.into_iter().collect()),
        RetentionRecordKind::Usage => {
            sqlx::query_scalar(
                "SELECT conversation_id FROM (
                    SELECT conversation_id FROM ai_usage_records
                     WHERE tenant_id=$1 AND id=$2 AND conversation_id IS NOT NULL
                    UNION
                    SELECT conversation_id FROM ai_generations
                     WHERE tenant_id=$1 AND usage_record_id=$2 AND conversation_id IS NOT NULL
                 ) linked ORDER BY conversation_id",
            )
            .bind(tenant)
            .bind(record.id)
            .fetch_all(conn)
            .await
        }
    }
}
