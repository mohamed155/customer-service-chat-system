#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chrono::{DateTime, Utc};
use std::time::Duration;

use audit::verify::{
    chain_schema_altered, pin_name_resolution, verify_chain_connection,
    verify_chain_connection_with_checkpoints, verify_chains, BrokenLink, ChainCheckpoint,
    CANONICAL_V1_SQL,
};
use sqlx::PgPool;
use uuid::Uuid;

async fn pool() -> Option<PgPool> {
    let url = match std::env::var("DATABASE_URL") {
        Ok(url) => url,
        Err(_) => {
            assert_ne!(
                std::env::var("REQUIRE_DB_TESTS").as_deref(),
                Ok("1"),
                "DATABASE_URL is required for audit verifier tests"
            );
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(10));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        assert_ne!(std::env::var("REQUIRE_DB_TESTS").as_deref(), Ok("1"));
        return None;
    }
    db::testing::migrate().await;
    Some(pool)
}

async fn seed_tenant() -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tenants(name,slug) VALUES ('verify audit','verify-' || $1) RETURNING id",
    )
    .bind(Uuid::new_v4().simple().to_string())
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_row(tenant_id: Uuid, resource: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO audit_logs(action,resource_type,resource_id,tenant_id) VALUES ('verify.test','verify',$1,$2) RETURNING id")
        .bind(resource).bind(tenant_id).fetch_one(&db::testing::seed_pool()).await.unwrap()
}

async fn tamper(sql: &'static str, id: Uuid, chain: Uuid) -> BrokenLink {
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("GRANT UPDATE, DELETE ON audit_chain_links TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query(sql).bind(id).execute(&mut *tx).await.unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    issue
}

async fn verify_after_deleting_row_and_link(chain: Uuid, id: Uuid) -> BrokenLink {
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "ALTER TABLE audit_chain_links DROP CONSTRAINT audit_chain_links_audit_log_id_fkey",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("GRANT DELETE ON audit_logs, audit_chain_links TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("DELETE FROM audit_chain_links WHERE audit_log_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM audit_logs WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    issue
}

fn assert_issue(issue: BrokenLink, chain: Uuid, seq: Option<i64>, row: Option<Uuid>, reason: &str) {
    assert_eq!(issue.chain_key, chain);
    assert_eq!(issue.seq, seq);
    assert_eq!(issue.audit_row_id, row);
    assert_eq!(issue.reason, reason);
}

async fn checkpoint(chain: Uuid) -> ChainCheckpoint {
    let (last_seq, last_hash): (i64, Vec<u8>) =
        sqlx::query_as("SELECT last_seq,last_hash FROM audit_chain_heads WHERE chain_key=$1")
            .bind(chain)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();
    ChainCheckpoint {
        chain_key: chain,
        last_seq,
        last_hash,
    }
}

async fn recalculate_chain(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, chain: Uuid) {
    let links: Vec<(i64, Uuid)> = sqlx::query_as(
        "SELECT seq,audit_log_id FROM audit_chain_links WHERE chain_key=$1 ORDER BY seq",
    )
    .bind(chain)
    .fetch_all(&mut **tx)
    .await
    .unwrap();
    let mut previous: Option<Vec<u8>> = None;
    for (_, id) in links {
        sqlx::query("UPDATE audit_chain_links SET prev_hash=$2 WHERE audit_log_id=$1")
            .bind(id)
            .bind(&previous)
            .execute(&mut **tx)
            .await
            .unwrap();
        let hash: Vec<u8> = sqlx::query_scalar(
            "SELECT sha256(COALESCE(l.prev_hash,''::bytea) || audit_chain_canonical_v1(a,l.chain_key,l.seq)) \
               FROM audit_chain_links l JOIN audit_logs a ON a.id=l.audit_log_id WHERE a.id=$1",
        )
        .bind(id).fetch_one(&mut **tx).await.unwrap();
        sqlx::query("UPDATE audit_chain_links SET hash=$2 WHERE audit_log_id=$1")
            .bind(id)
            .bind(&hash)
            .execute(&mut **tx)
            .await
            .unwrap();
        previous = Some(hash);
    }
    sqlx::query("UPDATE audit_chain_heads SET last_hash=$2 WHERE chain_key=$1")
        .bind(chain)
        .bind(previous)
        .execute(&mut **tx)
        .await
        .unwrap();
}

#[tokio::test]
async fn verifier_accepts_clean_chain() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "clean").await;
    assert!(!verify_chains(&db::testing::owner_pool())
        .await
        .unwrap()
        .iter()
        .any(|issue| issue.chain_key == chain));
}

#[tokio::test]
async fn case_1_reports_recomputed_hash_mismatch() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "hash").await;
    let issue = tamper(
        "UPDATE audit_logs SET action='changed' WHERE id=$1",
        id,
        chain,
    )
    .await;
    assert_issue(issue, chain, Some(1), Some(id), "recomputed hash mismatch");
}

#[tokio::test]
async fn case_2_reports_previous_hash_mismatch() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "prev-one").await;
    let id = seed_row(chain, "prev-two").await;
    let issue = tamper("UPDATE audit_chain_links SET prev_hash=decode(repeat('ab',32),'hex') WHERE audit_log_id=$1", id, chain).await;
    assert_issue(issue, chain, Some(2), Some(id), "previous hash mismatch");
}

#[tokio::test]
async fn case_3_reports_chain_not_starting_at_one() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "start-gap").await;
    let issue = tamper(
        "UPDATE audit_chain_links SET seq=2 WHERE audit_log_id=$1",
        id,
        chain,
    )
    .await;
    assert_issue(
        issue,
        chain,
        Some(2),
        Some(id),
        "chain does not start at sequence 1",
    );
}

#[tokio::test]
async fn case_4_reports_head_mismatch() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "head").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query(
        "UPDATE audit_chain_heads SET last_hash=decode(repeat('ab',32),'hex') WHERE chain_key=$1",
    )
    .bind(chain)
    .execute(&mut *tx)
    .await
    .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), None, "chain head mismatch");
}

#[tokio::test]
async fn deleted_middle_row_and_link_reports_the_following_sequence_gap() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "middle-one").await;
    let middle_id = seed_row(chain, "middle-two").await;
    let tail_id = seed_row(chain, "middle-three").await;
    let issue = verify_after_deleting_row_and_link(chain, middle_id).await;
    assert_issue(issue, chain, Some(3), Some(tail_id), "sequence gap");
}

#[tokio::test]
async fn deleted_tail_row_and_link_reports_head_mismatch_at_missing_sequence() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "tail-one").await;
    seed_row(chain, "tail-two").await;
    let tail_id = seed_row(chain, "tail-three").await;
    let issue = verify_after_deleting_row_and_link(chain, tail_id).await;
    assert_issue(issue, chain, Some(3), None, "chain head mismatch");
}

#[tokio::test]
async fn missing_head_row_is_reported() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "missing-head").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("GRANT DELETE ON audit_chain_heads TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("DELETE FROM audit_chain_heads WHERE chain_key=$1")
        .bind(chain)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), None, "chain head missing");
    assert_ne!(id, Uuid::nil());
}

#[tokio::test]
async fn case_5_reports_link_with_missing_audit_row() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "missing-row").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "ALTER TABLE audit_chain_links DROP CONSTRAINT audit_chain_links_audit_log_id_fkey",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("GRANT DELETE ON audit_logs TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("DELETE FROM audit_logs WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), Some(id), "audit row missing");
}

#[tokio::test]
async fn case_6_reports_audit_row_without_link() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "missing-link").await;
    let issue = tamper(
        "DELETE FROM audit_chain_links WHERE audit_log_id=$1",
        id,
        chain,
    )
    .await;
    assert_issue(issue, chain, None, Some(id), "audit row has no link");
}

#[tokio::test]
async fn case_7_reports_unsupported_hash_version() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "version").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query(
        "ALTER TABLE audit_chain_links DROP CONSTRAINT audit_chain_links_hash_version_check",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("GRANT UPDATE ON audit_chain_links TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_chain_links SET hash_version=2 WHERE audit_log_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), Some(id), "unsupported hash version");
}

#[tokio::test]
async fn non_finite_created_at_reports_invalid_timestamp_at_exact_link() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "infinite-timestamp").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_logs SET created_at='infinity'::timestamptz WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(
        issue,
        chain,
        Some(1),
        Some(id),
        "audit row has an invalid timestamp",
    );
}

#[tokio::test]
async fn finite_timestamp_data_error_does_not_hide_another_broken_chain() {
    let Some(_pool) = pool().await else { return };
    let timestamp_chain = seed_tenant().await;
    let timestamp_id = seed_row(timestamp_chain, "large-timestamp").await;
    let other_chain = seed_tenant().await;
    let other_id = seed_row(other_chain, "other-broken-chain").await;
    let original_created_at: DateTime<Utc> =
        sqlx::query_scalar("SELECT created_at FROM audit_logs WHERE id=$1")
            .bind(timestamp_id)
            .fetch_one(&db::testing::seed_pool())
            .await
            .unwrap();

    let mut tamper_tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tamper_tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tamper_tx).await;
    sqlx::query(
        "UPDATE audit_logs SET created_at='294276-12-31 23:59:59.999999+00'::timestamptz \
         WHERE id=$1",
    )
    .bind(timestamp_id)
    .execute(&mut *tamper_tx)
    .await
    .unwrap();
    sqlx::query("UPDATE audit_logs SET action='tampered' WHERE id=$1")
        .bind(other_id)
        .execute(&mut *tamper_tx)
        .await
        .unwrap();
    tamper_tx.commit().await.unwrap();

    let result = verify_chains(&db::testing::owner_pool()).await;

    let mut cleanup = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *cleanup)
        .await
        .unwrap();
    db::testing::become_platform(&mut cleanup).await;
    sqlx::query("UPDATE audit_logs SET created_at=$2 WHERE id=$1")
        .bind(timestamp_id)
        .bind(original_created_at)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    sqlx::query("UPDATE audit_logs SET action='verify.test' WHERE id=$1")
        .bind(other_id)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    cleanup.commit().await.unwrap();

    let issues = result.unwrap();
    assert!(issues.iter().any(|issue| {
        issue.chain_key == timestamp_chain
            && issue.seq.is_none()
            && issue.audit_row_id.is_none()
            && issue.reason == "chain could not be verified"
    }));
    assert!(issues.iter().any(|issue| {
        issue.chain_key == other_chain
            && issue.seq == Some(1)
            && issue.audit_row_id == Some(other_id)
            && issue.reason == "recomputed hash mismatch"
    }));
}

#[tokio::test]
async fn inline_v1_canonical_expression_matches_the_database_function() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "canonical-equivalence").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    db::testing::become_platform(&mut tx).await;
    let query = format!(
        "SELECT audit_chain_canonical_v1(a,l.chain_key,l.seq) = {CANONICAL_V1_SQL} \
         FROM audit_chain_links l JOIN audit_logs a ON a.id=l.audit_log_id WHERE a.id=$1"
    );
    let equal: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(equal);
}

#[tokio::test]
async fn replacing_canonical_function_does_not_hide_a_tampered_row() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "function-replacement").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("CREATE OR REPLACE FUNCTION audit_chain_canonical_v1(p_row audit_logs,p_chain_key uuid,p_seq bigint) RETURNS bytea LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog,public,pg_temp AS $$ SELECT convert_to('masked','UTF8') $$")
        .execute(&mut *tx).await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_logs SET action='changed-after-replacing-function' WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), Some(id), "recomputed hash mismatch");
}

#[tokio::test]
async fn shadowed_builtin_does_not_hide_a_tampered_row() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "shadowed-builtin").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    db::testing::become_platform(&mut tx).await;
    // The bytes the untouched row hashes to; a shadowing convert_to hands them back forever.
    let original: String = sqlx::query_scalar(
        "SELECT encode(audit_chain_canonical_v1(a,l.chain_key,l.seq),'hex') \
         FROM audit_chain_links l JOIN audit_logs a ON a.id=l.audit_log_id WHERE a.id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    db::testing::become_owner(&mut tx).await;
    // `original` is hex read from the database, so it is safe to splice into the DDL.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION public.convert_to(text, name) RETURNS bytea LANGUAGE sql \
         AS $$ SELECT pg_catalog.decode('{original}', 'hex') $$"
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_logs SET action='changed-behind-a-shadow' WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SET LOCAL search_path = public, pg_catalog")
        .execute(&mut *tx)
        .await
        .unwrap();
    pin_name_resolution(&mut tx).await.unwrap();
    let issue = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), Some(id), "recomputed hash mismatch");
}

#[tokio::test]
async fn altered_chain_tables_are_reported() {
    let Some(_pool) = pool().await else { return };
    for statements in [
        &["CREATE TABLE public.heads_child () INHERITS (public.audit_chain_heads)"][..],
        &[
            "CREATE DOMAIN public.sneaky_text AS text",
            "ALTER TABLE audit_logs ALTER COLUMN action TYPE public.sneaky_text",
        ][..],
        &[
            "ALTER TABLE audit_chain_heads RENAME TO heads_real",
            "CREATE VIEW audit_chain_heads AS SELECT * FROM heads_real",
        ][..],
    ] {
        let mut tx = db::testing::owner_pool().begin().await.unwrap();
        assert!(!chain_schema_altered(&mut tx).await.unwrap());
        for statement in statements {
            sqlx::query(*statement).execute(&mut *tx).await.unwrap();
        }
        assert!(
            chain_schema_altered(&mut tx).await.unwrap(),
            "{statements:?}"
        );
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn off_host_checkpoint_catches_fully_recomputed_chain() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "recomputed-checkpoint-head").await;
    let id = seed_row(chain, "recomputed-checkpoint").await;
    seed_row(chain, "recomputed-checkpoint-tail").await;
    let saved = checkpoint(chain).await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("GRANT UPDATE ON audit_chain_links,audit_chain_heads TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_logs SET action='recomputed' WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    recalculate_chain(&mut tx, chain).await;
    let issue = verify_chain_connection_with_checkpoints(&mut tx, chain, &[&saved])
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(3), None, "checkpoint hash mismatch");
}

#[tokio::test]
async fn off_host_checkpoint_catches_removed_tail_with_rewritten_head() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    seed_row(chain, "checkpoint-tail-one").await;
    let tail_id = seed_row(chain, "checkpoint-tail-two").await;
    let saved = checkpoint(chain).await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "ALTER TABLE audit_chain_links DROP CONSTRAINT audit_chain_links_audit_log_id_fkey",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("GRANT DELETE,UPDATE ON audit_chain_links,audit_chain_heads TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("GRANT DELETE ON audit_logs TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("DELETE FROM audit_chain_links WHERE audit_log_id=$1")
        .bind(tail_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM audit_logs WHERE id=$1")
        .bind(tail_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE audit_chain_heads SET last_seq=1,last_hash=(SELECT hash FROM audit_chain_links WHERE chain_key=$1 AND seq=1) WHERE chain_key=$1").bind(chain).execute(&mut *tx).await.unwrap();
    let issue = verify_chain_connection_with_checkpoints(&mut tx, chain, &[&saved])
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(2), None, "checkpoint tail is missing");
}

#[tokio::test]
async fn off_host_checkpoint_catches_wholly_deleted_chain() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "deleted-checkpoint-chain").await;
    let saved = checkpoint(chain).await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "ALTER TABLE audit_chain_links DROP CONSTRAINT audit_chain_links_audit_log_id_fkey",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("GRANT DELETE ON audit_logs,audit_chain_links,audit_chain_heads TO app_platform")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("DELETE FROM audit_chain_links WHERE chain_key=$1")
        .bind(chain)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM audit_chain_heads WHERE chain_key=$1")
        .bind(chain)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM audit_logs WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let issue = verify_chain_connection_with_checkpoints(&mut tx, chain, &[&saved])
        .await
        .unwrap()
        .unwrap();
    let zero_sequence = ChainCheckpoint {
        chain_key: chain,
        last_seq: 0,
        last_hash: Vec::new(),
    };
    let zero_issue = verify_chain_connection_with_checkpoints(&mut tx, chain, &[&zero_sequence])
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), None, "checkpoint chain is missing");
    assert_issue(
        zero_issue,
        chain,
        Some(0),
        None,
        "checkpoint chain is missing",
    );
}

#[tokio::test]
async fn checkpoint_allows_growth_and_checks_older_checkpoints_too() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let id = seed_row(chain, "checkpoint-growth-one").await;
    let first = checkpoint(chain).await;
    seed_row(chain, "checkpoint-growth-two").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    db::testing::become_platform(&mut tx).await;
    assert!(
        verify_chain_connection_with_checkpoints(&mut tx, chain, &[&first])
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();

    let mut tamper_tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tamper_tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_chain_links DISABLE TRIGGER audit_chain_links_append_only")
        .execute(&mut *tamper_tx)
        .await
        .unwrap();
    sqlx::query("GRANT UPDATE ON audit_chain_links,audit_chain_heads TO app_platform")
        .execute(&mut *tamper_tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tamper_tx).await;
    sqlx::query("UPDATE audit_logs SET action='newest-checkpoint' WHERE id=$1")
        .bind(id)
        .execute(&mut *tamper_tx)
        .await
        .unwrap();
    recalculate_chain(&mut tamper_tx, chain).await;
    // The older checkpoint remains evidence even if a newer checkpoint matches the rewritten chain.
    let (newest_seq, newest_hash): (i64, Vec<u8>) =
        sqlx::query_as("SELECT last_seq,last_hash FROM audit_chain_heads WHERE chain_key=$1")
            .bind(chain)
            .fetch_one(&mut *tamper_tx)
            .await
            .unwrap();
    let newest = ChainCheckpoint {
        chain_key: chain,
        last_seq: newest_seq,
        last_hash: newest_hash,
    };
    let issue = verify_chain_connection_with_checkpoints(&mut tamper_tx, chain, &[&first, &newest])
        .await
        .unwrap()
        .unwrap();
    tamper_tx.rollback().await.unwrap();
    assert_issue(issue, chain, Some(1), None, "checkpoint hash mismatch");
}

#[tokio::test]
async fn reports_first_failure_per_chain_and_continues() {
    let Some(_pool) = pool().await else { return };
    let first_chain = seed_tenant().await;
    let first_id = seed_row(first_chain, "two-broken-a").await;
    let second_chain = seed_tenant().await;
    let second_id = seed_row(second_chain, "two-broken-b").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_logs SET action='tampered' WHERE id=ANY($1)")
        .bind(vec![first_id, second_id])
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let issues = verify_chains(&db::testing::owner_pool()).await.unwrap();
    let mut cleanup = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *cleanup)
        .await
        .unwrap();
    db::testing::become_platform(&mut cleanup).await;
    sqlx::query("UPDATE audit_logs SET action='verify.test' WHERE id=ANY($1)")
        .bind(vec![first_id, second_id])
        .execute(&mut *cleanup)
        .await
        .unwrap();
    cleanup.commit().await.unwrap();

    assert!(issues.iter().any(|issue| issue.chain_key == first_chain
        && issue.seq == Some(1)
        && issue.reason == "recomputed hash mismatch"));
    assert!(issues.iter().any(|issue| issue.chain_key == second_chain
        && issue.seq == Some(1)
        && issue.reason == "recomputed hash mismatch"));
}

#[tokio::test]
async fn verification_during_concurrent_appends_has_no_false_break() {
    let Some(_pool) = pool().await else { return };
    let chain = seed_tenant().await;
    let writer = tokio::spawn(async move {
        for n in 0..8 {
            let _ = seed_row(chain, &format!("concurrent-{n}")).await;
            tokio::task::yield_now().await;
        }
    });
    for _ in 0..8 {
        assert!(!verify_chain_connection_for_pool(chain).await);
        tokio::task::yield_now().await;
    }
    writer.await.unwrap();
    assert!(!verify_chain_connection_for_pool(chain).await);
}

#[test]
fn wrapper_exit_codes_distinguish_clean_broken_and_unavailable() {
    assert_eq!(audit::verify::exit_code(Some(0)), 0);
    assert_eq!(audit::verify::exit_code(Some(2)), 1);
    assert_eq!(audit::verify::exit_code(None), 2);
}

async fn verify_chain_connection_for_pool(chain: Uuid) -> bool {
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    let result = verify_chain_connection(&mut tx, chain)
        .await
        .unwrap()
        .is_some();
    tx.commit().await.unwrap();
    result
}
