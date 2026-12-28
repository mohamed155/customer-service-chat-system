use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RetrievedChunk {
    pub chunk_id: Uuid,
    pub item_id: Uuid,
    pub tenant_id: Uuid,
    pub content: String,
    pub content_hash: String,
    pub similarity: f64,
    pub item_title: String,
}

pub async fn search(
    pool: &PgPool,
    tenant_id: Uuid,
    query_embedding: &[f32],
    top_k: i32,
    threshold: f32,
) -> Result<Vec<RetrievedChunk>, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<Vec<RetrievedChunk>, sqlx::Error> = async {
        sqlx::query("SET LOCAL hnsw.iterative_scan = 'relaxed_order'")
            .execute(uow.conn())
            .await?;

        sqlx::query("SET LOCAL hnsw.ef_search = 100")
            .execute(uow.conn())
            .await?;

        let vec_str = query_embedding
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(",");

        sqlx::query_as::<_, RetrievedChunk>(
            "SELECT candidates.chunk_id, \
                    candidates.item_id, \
                    candidates.tenant_id, \
                    candidates.content, \
                    candidates.content_hash, \
                    1 - candidates.distance AS similarity, \
                    candidates.item_title \
             FROM ( \
                 SELECT kc.id AS chunk_id, \
                        kc.item_id, \
                        kc.tenant_id, \
                        kc.content, \
                        kc.content_hash, \
                        ki.title AS item_title, \
                        kc.embedding <=> $2::vector AS distance \
                 FROM knowledge_chunks kc \
                 JOIN knowledge_items ki \
                   ON ki.id = kc.item_id \
                  AND ki.tenant_id = kc.tenant_id \
                 WHERE kc.tenant_id = $1 \
                   AND ki.status = 'published' \
                 ORDER BY kc.embedding <=> $2::vector ASC \
                 LIMIT $4 \
             ) AS candidates \
             WHERE 1 - candidates.distance >= $3 \
             ORDER BY candidates.distance ASC",
        )
        .bind(tenant_id)
        .bind(format!("[{vec_str}]"))
        .bind(threshold)
        .bind(top_k)
        .fetch_all(uow.conn())
        .await
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}
