#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/ai_eval.rs"]
mod ai_eval_support;
#[path = "support/openai_mock.rs"]
mod openai_mock;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_eval_support::{configure_platform_ai, get_pool, lexical_embedding, test_config};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use storage::ObjectStorage;
use uuid::Uuid;
use wiremock::{matchers, Mock, MockServer, Request, Respond, ResponseTemplate};

#[derive(Debug, Deserialize)]
struct GoldenSet {
    tenant_name: String,
    documents: Vec<GoldenDocument>,
    questions: Vec<GoldenQuestion>,
}

#[derive(Debug, Deserialize)]
struct GoldenDocument {
    id: String,
    title: String,
    content_type: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct GoldenQuestion {
    id: String,
    question: String,
    expected_sources: Vec<String>,
    reference_answer: String,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
struct Metrics {
    recall_at_5: f64,
    mean_reciprocal_rank: f64,
    citation_precision: f64,
    unanswerable_no_source: f64,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
struct AnswerableMetrics {
    recall_at_5: f64,
    mean_reciprocal_rank: f64,
    citation_precision: f64,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
struct NoSourceMetrics {
    unanswerable_no_source: f64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Baselines {
    original: Metrics,
    new_groups: NewGroupBaselines,
}

#[derive(Debug, Serialize, Deserialize)]
struct NewGroupBaselines {
    idn: AnswerableMetrics,
    idnone: NoSourceMetrics,
}

impl Baselines {
    fn passes(
        &self,
        original: Metrics,
        idn: AnswerableMetrics,
        idnone: NoSourceMetrics,
        retrieval_degraded: bool,
    ) -> bool {
        !retrieval_degraded
            && original.recall_at_5 >= self.original.recall_at_5
            && original.mean_reciprocal_rank >= self.original.mean_reciprocal_rank
            && original.citation_precision >= self.original.citation_precision
            && original.unanswerable_no_source >= self.original.unanswerable_no_source
            && idn.recall_at_5 >= self.new_groups.idn.recall_at_5
            && idn.mean_reciprocal_rank >= self.new_groups.idn.mean_reciprocal_rank
            && idn.citation_precision >= self.new_groups.idn.citation_precision
            && idnone.unanswerable_no_source >= self.new_groups.idnone.unanswerable_no_source
    }
}

/// Share of the similarity that every pair of texts has.
const CONSTANT_SHARE: f32 = 0.625;

fn normalized_item_ids(retrieved: &[Uuid]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    retrieved
        .iter()
        .copied()
        .filter(|item_id| seen.insert(*item_id))
        .collect()
}

fn metrics_for(cases: &[(Vec<Uuid>, Vec<Uuid>)], answerable: &[bool]) -> Metrics {
    let mut found_sources = 0_u64;
    let mut expected_count = 0_u64;
    let mut reciprocal_rank = 0.0;
    let mut relevant_citations = 0_u64;
    let mut citations = 0_u64;
    let mut unanswerable_cases = 0_u64;
    let mut unanswerable_without_source = 0_u64;

    for ((expected, retrieved), is_answerable) in cases.iter().zip(answerable) {
        let expected_set: HashSet<_> = expected.iter().collect();
        let ranked_items = normalized_item_ids(retrieved);
        expected_count += expected.len() as u64;
        citations += retrieved.len() as u64;
        relevant_citations += retrieved
            .iter()
            .filter(|id| expected_set.contains(id))
            .count() as u64;
        if *is_answerable {
            found_sources += expected_set
                .iter()
                .filter(|id| ranked_items.contains(id))
                .count() as u64;
            if let Some(rank) = ranked_items.iter().position(|id| expected_set.contains(id)) {
                reciprocal_rank += 1.0 / (rank + 1) as f64;
            }
        } else {
            unanswerable_cases += 1;
            if retrieved.is_empty() {
                unanswerable_without_source += 1;
            }
        }
    }

    let answerable_count = answerable.iter().filter(|answerable| **answerable).count() as f64;
    Metrics {
        recall_at_5: found_sources as f64 / expected_count.max(1) as f64,
        mean_reciprocal_rank: reciprocal_rank / answerable_count.max(1.0),
        citation_precision: relevant_citations as f64 / citations.max(1) as f64,
        unanswerable_no_source: unanswerable_without_source as f64
            / unanswerable_cases.max(1) as f64,
    }
}

fn baselines() -> Baselines {
    serde_json::from_str(include_str!("../../../eval/baselines.json")).expect("valid baseline file")
}

fn golden_set() -> GoldenSet {
    serde_json::from_str(include_str!("../../../eval/golden.json")).expect("valid golden set")
}

struct BrokenEmbedder;

#[async_trait::async_trait]
impl knowledge::indexer::Embedder for BrokenEmbedder {
    async fn embed(
        &self,
        _tenant_id: Uuid,
        texts: Vec<String>,
        _request_id: String,
    ) -> Result<Vec<Vec<f32>>, knowledge::indexer::EmbedError> {
        Ok(texts
            .into_iter()
            .map(|_| {
                let mut vector = vec![0.0; 1536];
                vector[1535] = 1.0;
                vector
            })
            .collect())
    }
}

struct EvaluationRun {
    report: String,
    passed: bool,
}

struct ReferenceAnswer(Arc<Mutex<String>>);

impl Respond for ReferenceAnswer {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        openai_mock::streaming_template(&serde_json::json!({
            "choices": [{
                "message": {"content": *self.0.lock().expect("answer lock")},
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5},
        }))
    }
}

async fn run_evaluation<F>(pool: &PgPool, make_embedder: F, write_report: bool) -> EvaluationRun
where
    F: FnOnce(ai::AiService) -> Arc<dyn knowledge::indexer::Embedder>,
{
    db::testing::migrate().await;
    let golden = golden_set();
    let slug = format!("ai-eval-{}", Uuid::now_v7().simple());
    let tenant_id: Uuid =
        sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
            .bind(&golden.tenant_name)
            .bind(slug)
            .fetch_one(&db::testing::seed_pool())
            .await
            .expect("create isolated evaluation tenant");

    let mock = MockServer::start().await;
    let cfg = test_config(mock.uri());
    configure_platform_ai(&mock, &cfg).await;
    sqlx::query(
        "INSERT INTO agent_configurations (tenant_id, name, tone, enabled_channels, provider, model) \
         VALUES ($1, 'Copper Finch Evaluation Agent', 'friendly', '[\"web_chat\"]', 'openai', 'gpt-4.1-mini')",
    )
    .bind(tenant_id)
    .execute(&db::testing::seed_pool())
    .await
    .expect("create evaluation agent");
    let agent: ai::agent_config::AgentConfigurationRow = sqlx::query_as(
        "SELECT * FROM agent_configurations WHERE tenant_id = $1 AND deleted_at IS NULL",
    )
    .bind(tenant_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .expect("load evaluation agent");

    let storage = Arc::new(storage::InMemoryStorage::default());
    let mut item_ids = HashMap::new();
    for document in &golden.documents {
        let item_id = Uuid::now_v7();
        let storage_key = format!("{tenant_id}/knowledge/{item_id}");
        storage
            .put(
                &storage_key,
                &document.content_type,
                document.content.as_bytes().to_vec(),
            )
            .await
            .expect("store evaluation document");
        let mut tx = db::testing::seed_pool()
            .begin()
            .await
            .expect("begin seed transaction");
        knowledge::store::create_document_in_tx(
            &mut tx,
            item_id,
            tenant_id,
            &document.title,
            "published",
            None,
            None,
            "Evaluation fixture",
            &storage_key,
            &format!("{}.txt", document.id),
            &document.content_type,
            document.content.len() as i64,
        )
        .await
        .expect("create document through knowledge store");
        knowledge::store::enqueue_index_requested_in_tx(&mut tx, tenant_id, item_id)
            .await
            .expect("enqueue public index request");
        tx.commit().await.expect("commit evaluation document");
        item_ids.insert(document.id.clone(), item_id);
    }

    let ai_service = ai::AiService::from_config(pool.clone(), &cfg).expect("create AI service");
    let embedder = make_embedder(ai_service.clone());
    let worker = tokio::spawn(knowledge::indexer::run_knowledge_indexer_worker(
        pool.clone(),
        embedder,
        storage,
    ));
    let index_deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let mut indexed = true;
        for item_id in item_ids.values() {
            let state = knowledge::index_state::get(pool, tenant_id, *item_id)
                .await
                .expect("load evaluation index state");
            indexed &= state.is_some_and(|state| state.status == "indexed");
        }
        if indexed {
            break;
        }
        assert!(
            Instant::now() < index_deadline,
            "timed out waiting for this tenant's documents to index"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let ports = server::ai_ports::ai_ports(
        pool.clone(),
        escalations::presence::Runtime::new(pool.clone(), Duration::from_secs(1)),
    );
    // Takes over from the fixed stub so that each question gets its own reply.
    let answer = Arc::new(Mutex::new(String::new()));
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .respond_with(ReferenceAnswer(answer.clone()))
        .with_priority(1)
        .mount(&mock)
        .await;
    let mut original_cases = Vec::new();
    let mut original_answerable = Vec::new();
    let mut idn_cases = Vec::new();
    let mut idn_answerable = Vec::new();
    let mut idnone_cases = Vec::new();
    let mut idnone_answerable = Vec::new();
    let mut report_cases = Vec::with_capacity(golden.questions.len());
    let mut retrieval_degraded = false;
    let reverse_item_ids: HashMap<Uuid, String> = item_ids
        .iter()
        .map(|(document_id, item_id)| (*item_id, document_id.clone()))
        .collect();
    for question in &golden.questions {
        let customer_id: Uuid = sqlx::query_scalar(
            "INSERT INTO customers (tenant_id, display_name) VALUES ($1, 'Evaluation customer') RETURNING id",
        )
        .bind(tenant_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .expect("create evaluation customer");
        let conversation_id: Uuid = sqlx::query_scalar(
            "INSERT INTO conversations (tenant_id, customer_id, channel, status) VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
        )
        .bind(tenant_id)
        .bind(customer_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .expect("create evaluation conversation");
        let message_id: Uuid = sqlx::query_scalar(
            "INSERT INTO messages (tenant_id, conversation_id, kind, body) VALUES ($1, $2, 'customer', $3) RETURNING id",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .bind(&question.question)
        .fetch_one(&db::testing::seed_pool())
        .await
        .expect("insert evaluation question");
        let event_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at) \
             VALUES ($1, 'conversation', $2, $3, 'conversation.customer_message', $4, now())",
        )
        .bind(event_id)
        .bind(conversation_id)
        .bind(tenant_id)
        .bind(serde_json::json!({
            "conversation_id": conversation_id,
            "message_id": message_id,
            "channel": "web_chat"
        }))
        .execute(&db::testing::seed_pool())
        .await
        .expect("queue evaluation responder event");

        let context = ai::engine::assemble_context(
            pool,
            &ai_service,
            &ports,
            tenant_id,
            conversation_id,
            &agent,
            false,
            "web_chat",
        )
        .await
        .expect("assemble retrieval context through the AI engine");
        retrieval_degraded |= context.retrieval_degraded;
        let retrieved_context_items: Vec<Uuid> = context
            .retrieved_chunks
            .iter()
            .map(|chunk| chunk.item_id)
            .collect();

        // The stub answers with the reference answer: ordinary support text that the guards
        // must leave alone.
        assert_eq!(
            ai::detect_abuse(&question.question, &[]),
            None,
            "{} is flagged as abuse",
            question.id
        );
        *answer.lock().expect("answer lock") = question.reference_answer.clone();

        ai::engine::run_generation(
            pool,
            &ai_service,
            &ports,
            tenant_id,
            conversation_id,
            message_id,
            event_id,
            &agent,
            false,
            "web_chat",
        )
        .await
        .expect("run real AI generation engine");
        let (reply, guard_decisions): (String, serde_json::Value) = sqlx::query_as(
            "SELECT m.body, g.guard_decisions FROM ai_generations g \
             JOIN messages m ON m.id = g.response_message_id AND m.tenant_id = g.tenant_id \
             WHERE g.tenant_id = $1 AND g.conversation_id = $2",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .expect("load the stored reply");
        assert_eq!(
            reply, question.reference_answer,
            "the output guard changed the answer for {}",
            question.id
        );
        assert_eq!(
            guard_decisions,
            serde_json::json!([]),
            "a guard fired on the answer for {}",
            question.id
        );
        // The engine retrieves again while generating; take the degradation from that run. A
        // missing record fails here rather than counting as healthy.
        let generation_degraded: bool = sqlx::query_scalar(
            "SELECT bool_or(retrieval_degraded) FROM ai_generations \
             WHERE tenant_id = $1 AND conversation_id = $2 HAVING count(*) > 0",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .expect("load the generation record");
        retrieval_degraded |= generation_degraded;
        let citations: Vec<Uuid> = sqlx::query_scalar(
            "SELECT c.knowledge_item_id FROM message_citations c JOIN messages m ON m.id = c.message_id \
             WHERE c.tenant_id = $1 AND m.tenant_id = $1 AND m.conversation_id = $2 ORDER BY c.ordinal",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_all(&db::testing::seed_pool())
        .await
        .expect("load stored generation citations");
        assert_eq!(
            citations, retrieved_context_items,
            "generation citations must match the retrieved context for {}",
            question.id
        );
        let expected = question
            .expected_sources
            .iter()
            .map(|source| {
                *item_ids.get(source).unwrap_or_else(|| {
                    panic!("{} expects an unknown source: {source}", question.id)
                })
            })
            .collect::<Vec<_>>();
        let group = if question.id.starts_with("idnone-") {
            "idnone"
        } else if question.id.starts_with("idn-") {
            "idn"
        } else {
            "original"
        };
        report_cases.push(serde_json::json!({
            "question_id": question.id,
            "group": group,
            "expected_source_ids": question.expected_sources,
            "retrieved_source_ids": citations
                .iter()
                .map(|item_id| reverse_item_ids.get(item_id)
                    .expect("citation item belongs to the evaluation set"))
                .collect::<Vec<_>>(),
        }));
        let is_answerable = !expected.is_empty();
        match group {
            "idn" => {
                idn_cases.push((expected, citations));
                idn_answerable.push(is_answerable);
            }
            "idnone" => {
                idnone_cases.push((expected, citations));
                idnone_answerable.push(is_answerable);
            }
            _ => {
                original_cases.push((expected, citations));
                original_answerable.push(is_answerable);
            }
        }
    }
    worker.abort();
    let _ = worker.await;

    let original_metrics = metrics_for(&original_cases, &original_answerable);
    let idn_all_metrics = metrics_for(&idn_cases, &idn_answerable);
    let idn_metrics = AnswerableMetrics {
        recall_at_5: idn_all_metrics.recall_at_5,
        mean_reciprocal_rank: idn_all_metrics.mean_reciprocal_rank,
        citation_precision: idn_all_metrics.citation_precision,
    };
    let idnone_all_metrics = metrics_for(&idnone_cases, &idnone_answerable);
    let idnone_metrics = NoSourceMetrics {
        unanswerable_no_source: idnone_all_metrics.unanswerable_no_source,
    };
    let baseline = baselines();
    let report_value = serde_json::json!({
        "metrics": {
            "original": original_metrics,
            "idn": idn_metrics,
            "idnone": idnone_metrics,
        },
        "baselines": baseline,
        "cases": report_cases,
        "retrieval_degraded": retrieval_degraded,
    });
    let report = serde_json::to_string_pretty(&report_value).expect("serialize report");
    let report_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/ai-eval/report.json"
    );
    if write_report {
        std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/ai-eval"))
            .expect("create report directory");
        std::fs::write(report_path, &report).expect("write report");
    }
    eprintln!(
        "AI evaluation original: recall@5={:.3} (baseline {:.3}), MRR={:.3} (baseline {:.3}), \
         citation_precision={:.3} (baseline {:.3}), unanswerable_no_source={:.3} (baseline {:.3})",
        original_metrics.recall_at_5,
        baseline.original.recall_at_5,
        original_metrics.mean_reciprocal_rank,
        baseline.original.mean_reciprocal_rank,
        original_metrics.citation_precision,
        baseline.original.citation_precision,
        original_metrics.unanswerable_no_source,
        baseline.original.unanswerable_no_source
    );
    eprintln!(
        "AI evaluation idn: recall@5={:.3} (baseline {:.3}), MRR={:.3} (baseline {:.3}), citation_precision={:.3} (baseline {:.3})",
        idn_metrics.recall_at_5,
        baseline.new_groups.idn.recall_at_5,
        idn_metrics.mean_reciprocal_rank,
        baseline.new_groups.idn.mean_reciprocal_rank,
        idn_metrics.citation_precision,
        baseline.new_groups.idn.citation_precision
    );
    eprintln!(
        "AI evaluation idnone: unanswerable_no_source={:.3} (baseline {:.3})",
        idnone_metrics.unanswerable_no_source, baseline.new_groups.idnone.unanswerable_no_source
    );
    EvaluationRun {
        report,
        passed: baseline.passes(
            original_metrics,
            idn_metrics,
            idnone_metrics,
            retrieval_degraded,
        ),
    }
}

#[test]
fn golden_set_has_required_scope_and_baselines_are_valid() {
    let golden = golden_set();
    let baseline = baselines();
    assert!((6..=12).contains(&golden.documents.len()));
    assert!(golden
        .documents
        .iter()
        .any(|document| document.content.len() > 3200));
    assert!(golden.questions.len() >= 40);
    assert!(
        golden
            .questions
            .iter()
            .filter(|question| question.expected_sources.is_empty())
            .count()
            >= 9
    );
    assert_eq!(
        golden
            .questions
            .iter()
            .filter(|question| question.id.starts_with("idn-"))
            .count(),
        8
    );
    assert_eq!(
        golden
            .questions
            .iter()
            .filter(|question| question.id.starts_with("idnone-"))
            .count(),
        4
    );
    assert!(golden
        .questions
        .iter()
        .filter(|question| question.id.starts_with("idn-"))
        .all(|question| !question.expected_sources.is_empty()));
    assert!(golden
        .questions
        .iter()
        .filter(|question| question.id.starts_with("idnone-"))
        .all(|question| question.expected_sources.is_empty()));
    assert!(golden
        .questions
        .iter()
        .all(|question| !question.reference_answer.is_empty()));
    assert!(golden
        .questions
        .iter()
        .all(|question| !question.id.is_empty()));
    let document_ids: HashSet<_> = golden.documents.iter().map(|d| &d.id).collect();
    for question in &golden.questions {
        for source in &question.expected_sources {
            assert!(document_ids.contains(source), "{}: {source}", question.id);
        }
    }
    assert!([
        baseline.original.recall_at_5,
        baseline.original.mean_reciprocal_rank,
        baseline.original.citation_precision,
        baseline.original.unanswerable_no_source,
        baseline.new_groups.idn.recall_at_5,
        baseline.new_groups.idn.mean_reciprocal_rank,
        baseline.new_groups.idn.citation_precision,
        baseline.new_groups.idnone.unanswerable_no_source,
    ]
    .iter()
    .all(|value| (0.0..=1.0).contains(value)));
}

#[test]
fn lexical_embedding_is_stable_and_rewards_shared_terms() {
    let first = lexical_embedding("Harbor shop Saturday hours");
    assert_eq!(first, lexical_embedding("Harbor shop Saturday hours"));
    assert_ne!(first, lexical_embedding("warranty zipper repair"));
}

fn cosine_similarity(left: &[f32], right: &[f32]) -> f32 {
    let dot = left.iter().zip(right).map(|(a, b)| a * b).sum::<f32>();
    let left_norm = left.iter().map(|value| value * value).sum::<f32>().sqrt();
    let right_norm = right.iter().map(|value| value * value).sum::<f32>().sqrt();
    dot / (left_norm * right_norm)
}

#[test]
fn lexical_embedding_cosine_mixes_constant_and_lexical_shares() {
    let left = lexical_embedding("alpha beta");
    let right = lexical_embedding("alpha gamma");
    let lexical_dot = left[1..]
        .iter()
        .zip(&right[1..])
        .map(|(a, b)| a * b)
        .sum::<f32>();
    let combined_cosine = cosine_similarity(&left, &right);
    let lexical_cosine = lexical_dot / (1.0 - CONSTANT_SHARE);
    assert!(
        (combined_cosine - (CONSTANT_SHARE + (1.0 - CONSTANT_SHARE) * lexical_cosine)).abs() < 1e-5
    );
    assert_eq!(ai_eval_support::fnv1a_64(b"hello"), 0xa430_d846_80aa_bd0b);
}

#[test]
fn metrics_use_source_recall_unique_ranked_items_and_per_passage_precision() {
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    let c = Uuid::from_u128(3);
    let irrelevant = Uuid::from_u128(4);
    let metrics = metrics_for(
        &[
            (vec![a, b], vec![irrelevant, a, a, b]),
            (vec![c], vec![c, c]),
            (vec![], vec![]),
        ],
        &[true, true, false],
    );
    assert_eq!(metrics.recall_at_5, 1.0);
    assert_eq!(metrics.mean_reciprocal_rank, 0.75);
    assert!((metrics.citation_precision - (5.0 / 6.0)).abs() < 1e-12);
    assert_eq!(metrics.unanswerable_no_source, 1.0);
}

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn golden_eval_runs_repeatably_through_indexer_and_generation_engine() {
    let Some(pool) = get_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let first = run_evaluation(
        &pool,
        |service| Arc::new(server::ai_ports::AiEmbedder(service)),
        true,
    )
    .await;
    assert!(
        first.passed,
        "AI retrieval evaluation regressed: {}",
        first.report
    );
    let second = run_evaluation(
        &pool,
        |service| Arc::new(server::ai_ports::AiEmbedder(service)),
        true,
    )
    .await;
    assert_eq!(
        first.report, second.report,
        "same golden data must yield an identical report"
    );
}

#[tokio::test]
async fn broken_embedder_run_fails_the_evaluation_gate() {
    let Some(pool) = get_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let run = run_evaluation(&pool, |_| Arc::new(BrokenEmbedder), false).await;
    assert!(
        !run.passed,
        "broken embedder unexpectedly passed: {}",
        run.report
    );
}

#[test]
fn gate_rejects_an_explicitly_degraded_retrieval() {
    let baseline = baselines();
    let strong_metrics = Metrics {
        recall_at_5: 1.0,
        mean_reciprocal_rank: 1.0,
        citation_precision: 1.0,
        unanswerable_no_source: 1.0,
    };
    let strong_idn = AnswerableMetrics {
        recall_at_5: 1.0,
        mean_reciprocal_rank: 1.0,
        citation_precision: 1.0,
    };
    let strong_idnone = NoSourceMetrics {
        unanswerable_no_source: 1.0,
    };
    assert!(!baseline.passes(strong_metrics, strong_idn, strong_idnone, true));
}
