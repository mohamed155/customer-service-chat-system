use std::cmp::Ordering;
use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;

use crate::hybrid::{identifiers, reciprocal_rank_fusion, PassageFeatures};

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

#[derive(Debug, Clone, sqlx::FromRow)]
struct Candidate {
    chunk_id: Uuid,
    item_id: Uuid,
    tenant_id: Uuid,
    content: String,
    content_hash: String,
    similarity: f64,
    item_title: String,
    holds_identifier: bool,
}

/// Vector candidate query. The threshold is applied after vector and lexical ranks are fused.
pub const SEARCH_SQL: &str = "WITH candidates AS MATERIALIZED ( \
         SELECT kc.id AS chunk_id, kc.item_id, kc.tenant_id, kc.content, kc.content_hash, \
                ki.title AS item_title, kc.embedding <=> $2::vector AS distance, kc.tsv \
         FROM knowledge_chunks kc \
         JOIN knowledge_items ki ON ki.id = kc.item_id AND ki.tenant_id = kc.tenant_id \
         WHERE kc.tenant_id = $1 AND ki.status = 'published' \
         ORDER BY kc.embedding <=> $2::vector ASC LIMIT 50 \
     ) \
     SELECT chunk_id, item_id, tenant_id, content, content_hash, \
            GREATEST(1 - distance, 0) AS similarity, item_title, \
            EXISTS (SELECT 1 FROM unnest($3::text[]) AS ident(value) \
                    WHERE candidates.tsv @@ phraseto_tsquery('simple', ident.value)) AS holds_identifier \
     FROM candidates ORDER BY distance + 0";

/// Lexical candidates for any word in the question, with identifier matches first. The `simple`
/// dictionary has no stop words, so words held by more than half of the tenant's passages are
/// left out (in any language), unless that would leave no word at all. Identifiers always stay.
/// Each word costs a count over the tenant's passages and the text is customer-controlled, so only
/// the newest 32 distinct words are searched.
const LEXICAL_SQL: &str = "WITH terms AS ( \
         SELECT word.lexeme \
         FROM regexp_split_to_table($2, '[[:space:],،؛؟!?:;()''\"…]+') WITH ORDINALITY AS token(value, ordinal) \
         CROSS JOIN LATERAL unnest(to_tsvector('simple', token.value)) AS word(lexeme, positions, weights) \
         GROUP BY word.lexeme ORDER BY max(ARRAY[token.ordinal, word.positions[cardinality(word.positions)]]) DESC, word.lexeme LIMIT 32 \
     ), words AS ( \
         SELECT lexeme, phraseto_tsquery('simple', lexeme) AS query FROM terms \
         WHERE numnode(phraseto_tsquery('simple', lexeme)) > 0 \
     ), corpus AS ( \
         SELECT count(*) AS size FROM knowledge_chunks kc \
         JOIN knowledge_items ki ON ki.id = kc.item_id AND ki.tenant_id = kc.tenant_id \
         WHERE kc.tenant_id = $1 AND ki.status = 'published' \
     ), rare AS ( \
         SELECT words.query FROM words CROSS JOIN corpus \
         WHERE (SELECT count(*) FROM knowledge_chunks kc \
                JOIN knowledge_items ki ON ki.id = kc.item_id AND ki.tenant_id = kc.tenant_id \
                WHERE kc.tenant_id = $1 AND ki.status = 'published' \
                      AND kc.tsv @@ words.query) * 2 <= corpus.size \
     ), chosen AS ( \
         SELECT query FROM rare \
         UNION ALL SELECT query FROM words WHERE NOT EXISTS (SELECT 1 FROM rare) \
         UNION ALL SELECT phraseto_tsquery('simple', value) FROM unnest($3::text[]) AS value \
     ), query AS ( \
         SELECT string_agg(query::text, ' | ')::tsquery AS value FROM chosen WHERE numnode(query) > 0 \
    ), identifiers AS (SELECT unnest($3::text[]) AS value), candidates AS MATERIALIZED ( \
         SELECT kc.id AS chunk_id, kc.item_id, kc.tenant_id, kc.content, kc.content_hash, \
                ki.title AS item_title, GREATEST(1 - (kc.embedding <=> $4::vector), 0) AS similarity, \
                EXISTS (SELECT 1 FROM identifiers ident \
                        WHERE kc.tsv @@ phraseto_tsquery('simple', ident.value)) AS holds_identifier, \
                ts_rank_cd(kc.tsv, query.value) AS lexical_rank \
         FROM knowledge_chunks kc \
         JOIN knowledge_items ki ON ki.id = kc.item_id AND ki.tenant_id = kc.tenant_id \
         CROSS JOIN query \
         WHERE kc.tenant_id = $1 AND ki.status = 'published' AND kc.tsv @@ query.value \
         ORDER BY holds_identifier DESC, lexical_rank DESC, similarity DESC, kc.id \
         LIMIT 50 \
     ) \
     SELECT chunk_id, item_id, tenant_id, content, content_hash, similarity, item_title, holds_identifier \
     FROM candidates ORDER BY holds_identifier DESC, lexical_rank DESC, similarity DESC, chunk_id";

const MAX_LEXICAL_TEXT_BYTES: usize = 4 * 1024;

/// Retrieves tenant-published passages using vector and lexical candidates fused by RRF.
/// Admission happens after fusion: a passage must clear the cosine threshold or contain a
/// code-like identifier from the question. A passage that nearly duplicates a better one is then
/// skipped, so the next one takes its place. Only the end of a very long question is parsed: the
/// newest message is last.
pub async fn search(
    pool: &PgPool,
    tenant_id: Uuid,
    question: &str,
    query_embedding: &[f32],
    top_k: i32,
    threshold: f32,
) -> Result<Vec<RetrievedChunk>, sqlx::Error> {
    if top_k <= 0 {
        return Ok(Vec::new());
    }
    let question = tail_utf8(question, MAX_LEXICAL_TEXT_BYTES);
    let identifiers = identifiers(question);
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
        let vector = format!("[{vec_str}]");
        let vector_candidates = sqlx::query_as::<_, Candidate>(SEARCH_SQL)
            .bind(tenant_id)
            .bind(&vector)
            .bind(&identifiers)
            .fetch_all(uow.conn())
            .await?;
        let mut lexical_candidates = Vec::new();
        if !question.trim().is_empty() {
            lexical_candidates = sqlx::query_as::<_, Candidate>(LEXICAL_SQL)
                .bind(tenant_id)
                .bind(question)
                .bind(&identifiers)
                .bind(&vector)
                .fetch_all(uow.conn())
                .await?;
        }

        let vector_ids: Vec<_> = vector_candidates.iter().map(|row| row.chunk_id).collect();
        let lexical_ids: Vec<_> = lexical_candidates.iter().map(|row| row.chunk_id).collect();
        let fused = reciprocal_rank_fusion(&[&vector_ids, &lexical_ids]);
        let mut rows = HashMap::new();
        for candidate in vector_candidates.into_iter().chain(lexical_candidates) {
            rows.entry(candidate.chunk_id)
                .and_modify(|existing: &mut Candidate| {
                    existing.holds_identifier |= candidate.holds_identifier;
                    existing.similarity = existing.similarity.max(candidate.similarity);
                })
                .or_insert(candidate);
        }

        let mut ranked: Vec<_> = fused
            .into_iter()
            .filter_map(|(id, score)| rows.remove(&id).map(|row| (score, row)))
            .filter(|(_, row)| row.similarity >= f64::from(threshold) || row.holds_identifier)
            .collect();
        ranked.sort_by(|(left_score, left), (right_score, right)| {
            fused_order((*left_score, left), (*right_score, right))
        });

        let capacity = (top_k as usize).min(ranked.len());
        let mut kept = Vec::with_capacity(capacity);
        let mut kept_features = Vec::with_capacity(capacity);
        for (_, row) in ranked {
            let features = PassageFeatures::new(&row.content);
            if kept_features
                .iter()
                .any(|existing: &PassageFeatures| existing.is_near_duplicate(&features))
            {
                continue;
            }
            kept_features.push(features);
            kept.push(RetrievedChunk {
                chunk_id: row.chunk_id,
                item_id: row.item_id,
                tenant_id: row.tenant_id,
                content: row.content,
                content_hash: row.content_hash,
                similarity: row.similarity.max(0.0),
                item_title: row.item_title,
            });
            if kept.len() >= top_k as usize {
                break;
            }
        }
        Ok(kept)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

/// Best first: fused score, then an identifier match, then similarity. Two lists often tie
/// (mirrored ranks), and the chunk id alone would order those differently from seed to seed.
fn fused_order(left: (f64, &Candidate), right: (f64, &Candidate)) -> Ordering {
    right
        .0
        .total_cmp(&left.0)
        .then_with(|| right.1.holds_identifier.cmp(&left.1.holds_identifier))
        .then_with(|| right.1.similarity.total_cmp(&left.1.similarity))
        .then_with(|| left.1.chunk_id.cmp(&right.1.chunk_id))
}

/// The whole words in the last `max_bytes` of `value`. A word cut in two is dropped: the tail of
/// one identifier can be a different identifier.
fn tail_utf8(value: &str, max_bytes: usize) -> &str {
    let mut start = value.len().saturating_sub(max_bytes);
    while !value.is_char_boundary(start) {
        start += 1;
    }
    let (head, tail) = value.split_at(start);
    let is_word = |character: char| character.is_alphanumeric() || matches!(character, '-' | '_');
    if head
        .chars()
        .next_back()
        .is_none_or(|character| !is_word(character))
    {
        return tail;
    }
    tail.char_indices()
        .find(|(_, character)| !is_word(*character))
        .map_or("", |(boundary, _)| &tail[boundary..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: u128, similarity: f64) -> Candidate {
        Candidate {
            chunk_id: Uuid::from_u128(id),
            item_id: Uuid::nil(),
            tenant_id: Uuid::nil(),
            content: String::new(),
            content_hash: String::new(),
            similarity,
            item_title: String::new(),
            holds_identifier: false,
        }
    }

    #[test]
    fn a_fused_tie_goes_to_the_closer_passage_not_the_smaller_id() {
        let (farther, closer) = (candidate(1, 0.2), candidate(2, 0.9));
        assert_eq!(fused_order((0.5, &closer), (0.5, &farther)), Ordering::Less);
    }

    #[test]
    fn a_long_question_keeps_its_end() {
        assert_eq!(tail_utf8("short", 16), "short");
        assert_eq!(tail_utf8("old new", 3), "new");
        assert_eq!(tail_utf8("XE4042 then", 10), " then");
        assert_eq!(tail_utf8("XE4042", 5), "");
        assert_eq!(tail_utf8("ERR-4042", 5), "");
        assert_eq!(tail_utf8("old,new", 4), ",new");
        let punctuation_text = format!("{}E404", "ab,".repeat(1400));
        let punctuation_tail = tail_utf8(&punctuation_text, MAX_LEXICAL_TEXT_BYTES);
        assert!(punctuation_tail.ends_with("E404"));
        // Never splits a character: these Arabic letters are two bytes each.
        assert_eq!(tail_utf8("طلب جديد", 9), " جديد");
        assert_eq!(tail_utf8("طلب", 3), "");
    }
}
