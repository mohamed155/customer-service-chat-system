#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test
use std::time::Duration;

use knowledge::retrieval;
use sqlx::PgPool;
use uuid::Uuid;

static RAG_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn require_db_tests() -> bool {
    std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
}

async fn get_pool_with_max(max_connections: u32) -> Option<PgPool> {
    let url = match std::env::var("DATABASE_URL") {
        Ok(value) => value,
        Err(_) => {
            if require_db_tests() {
                panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is not set");
            }
            eprintln!("skipping rag_recall tests: DATABASE_URL not set");
            return None;
        }
    };
    let pool = db::lazy_pool(&url, max_connections, Duration::from_secs(5));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        if require_db_tests() {
            panic!("REQUIRE_DB_TESTS=1 but DATABASE_URL is unreachable");
        }
        eprintln!("skipping rag_recall tests: DATABASE_URL is unreachable");
        return None;
    }
    Some(pool)
}

async fn setup(_pool: &PgPool) {
    db::testing::migrate().await;
    sqlx::query(
        "TRUNCATE TABLE knowledge_index_state, knowledge_chunks, knowledge_item_tags, \
         knowledge_documents, knowledge_items, knowledge_categories, \
         audit_chain_links, audit_chain_heads, audit_logs, outbox_events, tenant_invitations, tenant_memberships, tenants, users \
         RESTART IDENTITY CASCADE",
    )
    .execute(&db::testing::owner_pool())
    .await
    .expect("failed to reset test tables");
}

async fn seed_tenant(pool: &PgPool) -> Uuid {
    let slug = format!("recall-tenant-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind("Recall Test Tenant")
        .bind(&slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_published_item(_pool: &PgPool, tenant_id: Uuid, title: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO knowledge_items (tenant_id, item_type, title, body, status, source, created_by_display) \
         VALUES ($1, 'article', $2, 'body', 'published', 'authored', 'Test User') RETURNING id",
    )
    .bind(tenant_id)
    .bind(title)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

/// Format a 1536‑dim f32 vector as a comma‑separated string for pgvector literal.
fn fmt_vec(v: &[f32; 1536]) -> String {
    let mut s = String::with_capacity(1536 * 6);
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&x.to_string());
    }
    // pgvector literal: `[x,y,...]`
    format!("[{s}]")
}

/// Query vector — points along the first axis.
fn query_vector() -> [f32; 1536] {
    let mut v = [0.0f32; 1536];
    v[0] = 1.0;
    v
}

/// Target tenant's best‑match chunk — direction very close to the query.
fn target_best_vector() -> [f32; 1536] {
    let mut v = [0.0f32; 1536];
    v[0] = 0.90;
    v[1] = 0.10;
    v[2] = 0.08;
    v
}

/// Noise chunk vector — a different direction still above the relevance
/// threshold. Each noise chunk gets a small perturbation so the cluster
/// has internal variety.
fn noise_vector(id: usize) -> [f32; 1536] {
    let mut v = [0.0f32; 1536];
    let a = (id as f64) * 0.017;
    v[0] = 0.65 + (a.sin() * 0.02) as f32;
    v[1] = 0.45 + (a.cos() * 0.03) as f32;
    v[2] = 0.05 + (a * 0.3).sin() as f32 * 0.01;
    v
}

/// Filler vector for the target tenant's other chunks — far from query.
fn filler_vector(id: usize) -> [f32; 1536] {
    let mut v = [0.0f32; 1536];
    v[id % 1536] = 1.0;
    v
}

const NOISE_TENANT_COUNT: usize = 20;
const TOP_K: i32 = 5;
const THRESHOLD: f32 = 0.70;

// ═══════════════════════════════════════════════════════════════════════════════
// Recall test — guards the filtered-ANN recall gap (research.md §1/§9)
//
// The target tenant owns < 5 % of the total knowledge_chunks. Without
// hnsw.iterative_scan and a raised ef_search, a naïve HNSW scan can miss
// the target's best passage because the global candidate list is dominated
// by noise tenants' chunks.
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn recall_target_tenant_chunk_among_noise() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let pool = match get_pool_with_max(4).await {
        Some(p) => p,
        None => return,
    };
    setup(&pool).await;

    // ── Seed noise tenants ──────────────────────────────────────────────
    // Each gets one published item with 3 chunks whose vectors form a
    // dense cluster at moderate cosine similarity to the query.
    for i in 0..NOISE_TENANT_COUNT {
        let t = seed_tenant(&pool).await;
        let item = seed_published_item(&pool, t, &format!("Noise Article {}", i)).await;

        let v = fmt_vec(&noise_vector(i));
        sqlx::query(
            "INSERT INTO knowledge_chunks \
             (tenant_id, item_id, ordinal, content, embedding, content_hash) \
             VALUES ($1, $2, $3, $4, $5::vector, $6)",
        )
        .bind(t)
        .bind(item)
        .bind(0i32)
        .bind("Initial segment of noise content.")
        .bind(&v)
        .bind("noise-hash")
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();

        let v = fmt_vec(&noise_vector(i + 50));
        sqlx::query(
            "INSERT INTO knowledge_chunks \
             (tenant_id, item_id, ordinal, content, embedding, content_hash) \
             VALUES ($1, $2, $3, $4, $5::vector, $6)",
        )
        .bind(t)
        .bind(item)
        .bind(1i32)
        .bind("Middle segment of noise content with additional context.")
        .bind(&v)
        .bind("noise-hash")
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();

        let v = fmt_vec(&noise_vector(i + 100));
        sqlx::query(
            "INSERT INTO knowledge_chunks \
             (tenant_id, item_id, ordinal, content, embedding, content_hash) \
             VALUES ($1, $2, $3, $4, $5::vector, $6)",
        )
        .bind(t)
        .bind(item)
        .bind(2i32)
        .bind("Final segment of noise content concluding the passage.")
        .bind(&v)
        .bind("noise-hash")
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }

    // ── Seed target tenant ──────────────────────────────────────────────
    // One published item with three chunks:
    //   - chunk 0: the *distinctive* best-match passage
    //   - chunks 1‑2: filler with poor similarity (should not appear)
    let target_tenant = seed_tenant(&pool).await;
    let target_item =
        seed_published_item(&pool, target_tenant, "Target — Earth Science Article").await;

    let target_best = fmt_vec(&target_best_vector());
    sqlx::query(
        "INSERT INTO knowledge_chunks \
         (tenant_id, item_id, ordinal, content, embedding, content_hash) \
         VALUES ($1, $2, $3, $4, $5::vector, $6)",
    )
    .bind(target_tenant)
    .bind(target_item)
    .bind(0i32)
    .bind(
        "The Earth orbits the Sun at approximately 149.6 million kilometers, \
         completing one revolution every 365.25 days.",
    )
    .bind(&target_best)
    .bind("target-distinctive-hash")
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let filler_a = fmt_vec(&filler_vector(1));
    sqlx::query(
        "INSERT INTO knowledge_chunks \
         (tenant_id, item_id, ordinal, content, embedding, content_hash) \
         VALUES ($1, $2, $3, $4, $5::vector, $6)",
    )
    .bind(target_tenant)
    .bind(target_item)
    .bind(1i32)
    .bind("This is an unrelated passage about accounting standards.")
    .bind(&filler_a)
    .bind("target-filler-hash")
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    let filler_b = fmt_vec(&filler_vector(2));
    sqlx::query(
        "INSERT INTO knowledge_chunks \
         (tenant_id, item_id, ordinal, content, embedding, content_hash) \
         VALUES ($1, $2, $3, $4, $5::vector, $6)",
    )
    .bind(target_tenant)
    .bind(target_item)
    .bind(2i32)
    .bind("This passage discusses corporate tax policy in detail.")
    .bind(&filler_b)
    .bind("target-filler-hash")
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();

    // Verify the target tenant is < 5 % of total chunks
    let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM knowledge_chunks")
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    let target_count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM knowledge_chunks WHERE tenant_id = $1")
            .bind(target_tenant)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    assert!(
        (target_count.0 as f64) / (total.0 as f64) < 0.05,
        "target tenant must own < 5 % of chunks (got {}/{})",
        target_count.0,
        total.0
    );

    // Exercise the production retrieval path under the runtime role and tenant RLS policy.
    let results = retrieval::search(
        &pool,
        target_tenant,
        "149.6 million kilometers",
        &query_vector(),
        TOP_K,
        THRESHOLD,
    )
    .await
    .unwrap();

    // ── Assert ──────────────────────────────────────────────────────────
    assert!(
        !results.is_empty(),
        "expected at least 1 result for target tenant, got 0"
    );

    let found = results
        .iter()
        .any(|r| r.content.contains("149.6 million kilometers"));
    assert!(
        found,
        "target tenant's distinctive chunk must be in the top-{TOP_K} results \
         (got {} results, all: {:?})",
        results.len(),
        results.iter().map(|r| &r.content).collect::<Vec<_>>()
    );

    // Verify the distinctive chunk has the highest similarity score
    assert_eq!(
        results[0].chunk_id,
        results
            .iter()
            .find(|r| r.content.contains("149.6 million kilometers"))
            .map(|r| r.chunk_id)
            .unwrap(),
        "the distinctive chunk should be the top-ranked result"
    );
}

#[tokio::test]
async fn retrieval_threshold_order_query_settings_and_hnsw_plan() {
    let _guard = RAG_TEST_LOCK.lock().await;
    // A single pooled connection lets this test verify that SET LOCAL values disappear from
    // the exact connection returned by the search transaction.
    let pool = match get_pool_with_max(1).await {
        Some(pool) => pool,
        None => return,
    };
    setup(&pool).await;

    let tenant_id = seed_tenant(&pool).await;
    let item_id = seed_published_item(&pool, tenant_id, "Vector ordering test").await;
    let mut close = [0.0_f32; 1536];
    close[0] = 1.0;
    let mut farther = [0.0_f32; 1536];
    farther[0] = 0.8;
    farther[1] = 0.6;
    let mut weak = [0.0_f32; 1536];
    weak[0] = -1.0;

    for (ordinal, (content, vector)) in [
        ("closest passage", close),
        ("weaker passage", farther),
        ("below-threshold passage", weak),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO knowledge_chunks \
             (tenant_id, item_id, ordinal, content, embedding, content_hash) \
             VALUES ($1, $2, $3, $4, $5::vector, $6)",
        )
        .bind(tenant_id)
        .bind(item_id)
        .bind(ordinal as i32)
        .bind(content)
        .bind(fmt_vec(&vector))
        .bind(format!("retrieval-test-{ordinal}"))
        .execute(&db::testing::seed_pool())
        .await
        .unwrap();
    }

    // The `hnsw.*` settings exist only once pgvector is loaded on the connection.
    sqlx::query("SELECT '[1]'::vector")
        .execute(&pool)
        .await
        .unwrap();
    let baseline: (String, String) = sqlx::query_as(
        "SELECT current_setting('hnsw.iterative_scan'), current_setting('hnsw.ef_search')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let results = retrieval::search(&pool, tenant_id, "", &query_vector(), 3, 0.75)
        .await
        .unwrap();
    assert_eq!(results.len(), 2, "the weak passage should be filtered out");
    assert_eq!(results[0].content, "closest passage");
    assert_eq!(results[1].content, "weaker passage");
    assert!(results[0].similarity > results[1].similarity);

    let after_search: (String, String) = sqlx::query_as(
        "SELECT current_setting('hnsw.iterative_scan'), current_setting('hnsw.ef_search')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        after_search, baseline,
        "query settings must remain transaction-local"
    );

    let mut uow = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    sqlx::query("SET LOCAL hnsw.iterative_scan = 'relaxed_order'")
        .execute(uow.conn())
        .await
        .unwrap();
    sqlx::query("SET LOCAL hnsw.ef_search = 100")
        .execute(uow.conn())
        .await
        .unwrap();
    // Three rows are too few for the planner to choose HNSW on cost, so penalise a sequential
    // scan and an explicit sort. The candidate scan then takes the index if its ORDER BY allows
    // it, while the final sort has no alternative and must still appear.
    for setting in [
        "SET LOCAL enable_seqscan = off",
        "SET LOCAL enable_sort = off",
    ] {
        sqlx::query(setting).execute(uow.conn()).await.unwrap();
    }
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN {}",
        retrieval::SEARCH_SQL
    )))
    .bind(tenant_id)
    .bind(fmt_vec(&query_vector()))
    .bind(Vec::<String>::new())
    .fetch_all(uow.conn())
    .await
    .unwrap();
    uow.commit().await.unwrap();

    assert!(
        plan.iter()
            .any(|line| line.contains("knowledge_chunks_embedding_idx")),
        "expected EXPLAIN to use the HNSW index, got: {plan:?}"
    );
    assert!(
        plan.iter()
            .any(|line| line.contains("Sort Key:") && line.contains("distance + ")),
        "expected a final sort over the relaxed-order candidates, got: {plan:?}"
    );
}

async fn seed_chunk(
    pool: &PgPool,
    tenant: Uuid,
    item: Uuid,
    ordinal: i32,
    content: &str,
    vector: &[f32; 1536],
) {
    sqlx::query(
        "INSERT INTO knowledge_chunks (tenant_id, item_id, ordinal, content, embedding, content_hash) \
         VALUES ($1, $2, $3, $4, $5::vector, $6)",
    )
    .bind(tenant)
    .bind(item)
    .bind(ordinal)
    .bind(content)
    .bind(fmt_vec(vector))
    .bind(format!("hybrid-{ordinal}-{}", Uuid::new_v4()))
    .execute(&db::testing::seed_pool())
    .await
    .unwrap();
    let _ = pool;
}

#[tokio::test]
async fn hybrid_retrieval_admits_identifiers_fuses_ranks_and_preserves_scope() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let other_tenant = seed_tenant(&pool).await;
    let live = seed_published_item(&pool, tenant, "Hybrid live").await;
    let other_live = seed_published_item(&pool, other_tenant, "Hybrid other tenant").await;

    let mut opposite = [0.0_f32; 1536];
    opposite[0] = -1.0;
    let mut middle = [0.0_f32; 1536];
    middle[0] = 0.8;
    middle[1] = 0.6;
    let query = query_vector();
    seed_chunk(
        &pool,
        tenant,
        live,
        0,
        "ordinary shared word and E4042",
        &opposite,
    )
    .await;
    seed_chunk(&pool, tenant, live, 1, "rareword passage", &opposite).await;
    seed_chunk(&pool, tenant, live, 2, "common rareword passage", &middle).await;
    seed_chunk(&pool, tenant, live, 3, "common passage", &query).await;
    seed_chunk(&pool, tenant, live, 6, "2024 costs 100 dollars", &opposite).await;
    seed_chunk(
        &pool,
        other_tenant,
        other_live,
        4,
        "E4042 cross-tenant probe",
        &opposite,
    )
    .await;
    let draft: Uuid = sqlx::query_scalar(
        "INSERT INTO knowledge_items (tenant_id, item_type, title, body, status, source, created_by_display) \
         VALUES ($1, 'article', 'Hybrid draft', 'body', 'draft', 'authored', 'Test User') RETURNING id",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool()).await.unwrap();
    seed_chunk(
        &pool,
        tenant,
        draft,
        5,
        "E4042 unpublished probe",
        &opposite,
    )
    .await;

    let by_identifier = retrieval::search(&pool, tenant, "What about E4042?", &query, 5, 0.75)
        .await
        .unwrap();
    assert!(by_identifier
        .iter()
        .any(|chunk| chunk.content == "ordinary shared word and E4042"));
    assert!(by_identifier.iter().all(|chunk| chunk.tenant_id == tenant));
    assert!(by_identifier
        .iter()
        .all(|chunk| !chunk.content.contains("cross-tenant probe")));
    assert!(by_identifier
        .iter()
        .all(|chunk| !chunk.content.contains("unpublished probe")));

    let ordinary = retrieval::search(&pool, tenant, "ordinary", &query, 5, 0.75)
        .await
        .unwrap();
    assert!(ordinary
        .iter()
        .all(|chunk| !chunk.content.contains("ordinary shared word")));
    let numeric = retrieval::search(&pool, tenant, "2024 costs 100 dollars", &query, 5, 0.75)
        .await
        .unwrap();
    assert!(numeric.iter().all(|chunk| chunk.similarity >= 0.75));
    assert!(numeric
        .iter()
        .all(|chunk| chunk.content != "2024 costs 100 dollars"));

    let reordered = retrieval::search(&pool, tenant, "rareword", &query, 5, 0.0)
        .await
        .unwrap();
    let position = |content: &str| {
        reordered
            .iter()
            .position(|chunk| chunk.content == content)
            .unwrap()
    };
    // The closest vector match has no lexical match, so both matching passages overtake it.
    assert_eq!(position("common rareword passage"), 0);
    assert!(position("rareword passage") < position("common passage"));

    let hostile = retrieval::search(&pool, tenant, r#"' | & ! :* \"#, &query, 5, 0.0).await;
    assert!(
        hostile.is_ok(),
        "hostile full-text syntax must be treated as plain text"
    );
    let clipped = retrieval::search(&pool, tenant, "ordinary", &query, 10, 0.0)
        .await
        .unwrap();
    assert!(clipped.iter().all(|chunk| chunk.similarity >= 0.0));
    assert!(clipped.iter().any(|chunk| chunk.similarity == 0.0));
}

#[tokio::test]
async fn near_duplicate_filter_backfills_only_from_admitted_passages() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let item = seed_published_item(&pool, tenant, "Near duplicate backfill").await;
    let mut best = [0.0_f32; 1536];
    best[0] = 1.0;
    let mut duplicate = [0.0_f32; 1536];
    duplicate[0] = 0.99;
    duplicate[1] = 0.1;
    let mut distinct = [0.0_f32; 1536];
    distinct[0] = 0.9;
    distinct[1] = (1.0_f32 - 0.9 * 0.9).sqrt();
    let mut below_threshold = [0.0_f32; 1536];
    below_threshold[0] = -1.0;

    seed_chunk(
        &pool,
        tenant,
        item,
        0,
        "Copper Finch provides customers with account billing details and clear invoice history through the online dashboard.",
        &best,
    )
    .await;
    seed_chunk(
        &pool,
        tenant,
        item,
        1,
        "COPPER finch provides customers with account billing details and clear invoice history through the online dashboard!",
        &duplicate,
    )
    .await;
    seed_chunk(
        &pool,
        tenant,
        item,
        2,
        "Shipping schedules list delivery windows and package tracking details for every order.",
        &distinct,
    )
    .await;
    seed_chunk(
        &pool,
        tenant,
        item,
        3,
        "Below threshold passage mentions account billing details and customer orders.",
        &below_threshold,
    )
    .await;

    let found = retrieval::search(&pool, tenant, "", &query_vector(), 2, 0.70)
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(
        found[0].content,
        "Copper Finch provides customers with account billing details and clear invoice history through the online dashboard."
    );
    assert_eq!(
        found[1].content,
        "Shipping schedules list delivery windows and package tracking details for every order."
    );
    assert!(found.iter().all(|chunk| chunk.content
        != "Below threshold passage mentions account billing details and customer orders."));
}

#[tokio::test]
async fn words_held_by_most_passages_do_not_reorder_results() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let item = seed_published_item(&pool, tenant, "Common words").await;
    let mut middle = [0.0_f32; 1536];
    middle[0] = 0.8;
    middle[1] = 0.6;
    let query = query_vector();
    seed_chunk(&pool, tenant, item, 0, "alpha passage", &query).await;
    seed_chunk(&pool, tenant, item, 1, "the beta passage", &middle).await;
    seed_chunk(&pool, tenant, item, 2, "the gamma passage", &middle).await;

    let found = retrieval::search(&pool, tenant, "the delta", &query, 3, 0.0)
        .await
        .unwrap();
    assert_eq!(
        found.first().map(|chunk| chunk.content.as_str()),
        Some("alpha passage")
    );
}

#[tokio::test]
async fn only_the_newest_distinct_words_are_searched() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let item = seed_published_item(&pool, tenant, "Word cap").await;
    let mut middle = [0.0_f32; 1536];
    middle[0] = 0.8;
    middle[1] = 0.6;
    let query = query_vector();
    seed_chunk(&pool, tenant, item, 0, "alpha passage", &query).await;
    seed_chunk(&pool, tenant, item, 1, "zeta note", &middle).await;
    let filler = (0..32)
        .map(|n| format!("filler{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let punctuation_joined_filler = (0..32)
        .map(|n| format!("filler{n}"))
        .collect::<Vec<_>>()
        .join("][");

    for (question, expected) in [
        (format!("{filler} zeta"), "zeta note"),
        (format!("{punctuation_joined_filler}][zeta"), "zeta note"),
        (format!("zeta {filler}"), "alpha passage"),
        (
            format!("{} {filler} zeta", vec!["zeta"; 300].join(" ")),
            "zeta note",
        ),
    ] {
        let found = retrieval::search(&pool, tenant, &question, &query, 2, 0.0)
            .await
            .unwrap();
        assert_eq!(
            found.first().map(|chunk| chunk.content.as_str()),
            Some(expected),
            "{question}"
        );
    }
}

#[tokio::test]
async fn identifier_holders_found_only_by_vector_search_are_admitted() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let item = seed_published_item(&pool, tenant, "Identifier holders").await;
    let mut near = [0.0_f32; 1536];
    near[0] = 0.69;
    near[1] = (1.0_f32 - 0.69 * 0.69).sqrt();
    let mut opposite = [0.0_f32; 1536];
    opposite[0] = -1.0;
    seed_chunk(&pool, tenant, item, 0, "target E4042", &near).await;
    // Enough stronger text matches to push the target out of the lexical top 50.
    for ordinal in 1..=50 {
        seed_chunk(&pool, tenant, item, ordinal, "E4042 E4042 E4042", &opposite).await;
    }

    let found = retrieval::search(&pool, tenant, "E4042", &query_vector(), 60, 0.75)
        .await
        .unwrap();
    assert!(found.iter().any(|chunk| chunk.content == "target E4042"));
}

#[tokio::test]
async fn unpublished_passages_do_not_change_which_words_are_common() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let item = seed_published_item(&pool, tenant, "Published words").await;
    let draft: Uuid = sqlx::query_scalar(
        "INSERT INTO knowledge_items (tenant_id, item_type, title, body, status, source, created_by_display) \
         VALUES ($1, 'article', 'Draft words', 'body', 'draft', 'authored', 'Test User') RETURNING id",
    )
    .bind(tenant)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let mut middle = [0.0_f32; 1536];
    middle[0] = 0.8;
    middle[1] = 0.6;
    let query = query_vector();
    seed_chunk(&pool, tenant, item, 0, "alpha passage", &query).await;
    seed_chunk(&pool, tenant, item, 1, "zeta note", &middle).await;
    for ordinal in 0..3 {
        seed_chunk(&pool, tenant, draft, ordinal, "zeta draft", &middle).await;
    }

    // "delta" is rare, so "zeta" is searched only if it counts as rare among published passages.
    let found = retrieval::search(&pool, tenant, "zeta delta", &query, 2, 0.0)
        .await
        .unwrap();
    assert_eq!(
        found.first().map(|chunk| chunk.content.as_str()),
        Some("zeta note")
    );
}

#[tokio::test]
async fn hyphen_and_underscore_identifiers_admit_only_their_own_passage() {
    let _guard = RAG_TEST_LOCK.lock().await;
    let Some(pool) = get_pool_with_max(2).await else {
        return;
    };
    setup(&pool).await;
    let tenant = seed_tenant(&pool).await;
    let item = seed_published_item(&pool, tenant, "Identifier shapes").await;
    // Orthogonal to the query: no passage clears the threshold, only an identifier admits one.
    let mut far = [0.0_f32; 1536];
    far[1] = 1.0;
    let passages = [
        "fault ERR-4042 shown",
        "part SKU_12 stocked",
        "ERR without a number",
        "invoice 4042 paid",
        "SKU without a number",
        "shelf 12 empty",
    ];
    for (ordinal, content) in (0..).zip(passages) {
        seed_chunk(&pool, tenant, item, ordinal, content, &far).await;
    }

    for (question, expected) in [
        ("What is ERR-4042?", "fault ERR-4042 shown"),
        ("Is SKU_12 available?", "part SKU_12 stocked"),
    ] {
        let found = retrieval::search(&pool, tenant, question, &query_vector(), 10, 0.75)
            .await
            .unwrap();
        let contents: Vec<&str> = found.iter().map(|chunk| chunk.content.as_str()).collect();
        assert_eq!(contents, [expected], "{question}");
    }
}
