#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use sqlx::{PgPool, Row};
use uuid::Uuid;

fn require_db_tests() -> bool {
    std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
}

async fn pool() -> Option<PgPool> {
    let url = match std::env::var("DATABASE_URL") {
        Ok(url) => url,
        Err(_) => {
            assert!(
                !require_db_tests(),
                "DATABASE_URL is required for audit chain tests"
            );
            return None;
        }
    };
    let pool = db::lazy_pool(&url, 8, Duration::from_secs(10));
    if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
        assert!(
            !require_db_tests(),
            "DATABASE_URL is unreachable for audit chain tests"
        );
        return None;
    }
    db::testing::migrate().await;
    Some(pool)
}

async fn tenant() -> Uuid {
    let seed = db::testing::seed_pool();
    sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
        .bind("Audit Chain Test")
        .bind(format!("audit-chain-{}", Uuid::new_v4().simple()))
        .fetch_one(&seed)
        .await
        .unwrap()
}

async fn audit_row(pool: &PgPool, tenant_id: Option<Uuid>, action: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) \
         VALUES ($1, 'audit_chain_test', $1, $2) RETURNING id",
    )
    .bind(action)
    .bind(tenant_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn sequence(chain_key: Uuid, audit_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT seq FROM audit_chain_links WHERE chain_key=$1 AND audit_log_id=$2")
        .bind(chain_key)
        .bind(audit_id)
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn concurrent_inserts_serialize_one_tenant_chain() {
    let Some(_pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let seed = db::testing::seed_pool();
    let mut jobs = Vec::new();
    for i in 0..16 {
        let pool = seed.clone();
        jobs.push(tokio::spawn(async move {
            audit_row(&pool, Some(tenant_id), &format!("concurrent-{i}")).await
        }));
    }
    let mut ids = Vec::new();
    for job in jobs {
        ids.push(job.await.unwrap());
    }
    let seed = db::testing::seed_pool();
    let links: Vec<(i64, Option<Vec<u8>>, Vec<u8>)> = sqlx::query_as(
        "SELECT seq, prev_hash, hash FROM audit_chain_links WHERE chain_key=$1 \
         AND audit_log_id=ANY($2) ORDER BY seq",
    )
    .bind(tenant_id)
    .bind(&ids)
    .fetch_all(&seed)
    .await
    .unwrap();
    assert_eq!(links.len(), ids.len());
    assert_eq!(
        links.iter().map(|row| row.0).collect::<Vec<_>>(),
        (1..=16).collect::<Vec<_>>()
    );
    for pair in links.windows(2) {
        assert_eq!(pair[1].1.as_deref(), Some(pair[0].2.as_slice()));
    }
}

#[tokio::test]
async fn tenant_unit_of_work_as_runtime_commits_a_chain_link() {
    let Some(pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let audit_id: Uuid = sqlx::query_scalar(
        "INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) \
         VALUES ('runtime-chain-test','audit_chain_test','runtime-chain-test',$1) RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(work.conn())
    .await
    .unwrap();
    work.commit().await.unwrap();

    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM audit_chain_links WHERE chain_key=$1 AND audit_log_id=$2)",
    )
    .bind(tenant_id)
    .bind(audit_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert!(
        linked,
        "a runtime tenant Unit of Work must append its audit row"
    );
}

#[tokio::test]
async fn opposite_multi_chain_insert_orders_do_not_deadlock() {
    let Some(_pool) = pool().await else { return };
    let tenant_a = tenant().await;
    let tenant_b = tenant().await;
    let pool = db::testing::seed_pool();
    let mut first = pool.begin().await.unwrap();
    let mut second = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) VALUES ('first-a','chain-test','first-a',$1), ('first-b','chain-test','first-b',$2)")
        .bind(tenant_a).bind(tenant_b).execute(&mut *first).await.unwrap();
    sqlx::query("INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) VALUES ('second-b','chain-test','second-b',$1), ('second-a','chain-test','second-a',$2)")
        .bind(tenant_b).bind(tenant_a).execute(&mut *second).await.unwrap();
    let (one, two) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(first.commit(), second.commit())
    })
    .await
    .expect("sorted chain-head locking must avoid a cross-chain deadlock");
    one.unwrap();
    two.unwrap();

    let seed = db::testing::seed_pool();
    for chain in [tenant_a, tenant_b] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_chain_links WHERE chain_key=$1 AND audit_log_id IN \
             (SELECT id FROM audit_logs WHERE resource_id IN ('first-a','first-b','second-a','second-b') \
              AND tenant_id=$1)",
        )
        .bind(chain)
        .fetch_one(&seed)
        .await
        .unwrap();
        assert_eq!(count, 2);
    }
}

#[tokio::test]
async fn rollback_does_not_consume_a_sequence() {
    let Some(_pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let pool = db::testing::seed_pool();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) VALUES ('rolled-back','chain-test','rolled-back',$1)")
        .bind(tenant_id).execute(&mut *tx).await.unwrap();
    tx.rollback().await.unwrap();

    let committed = audit_row(&pool, Some(tenant_id), "after-rollback").await;
    assert_eq!(sequence(tenant_id, committed).await, 1);
}

#[tokio::test]
async fn forcing_constraints_immediate_links_a_new_chain_row() {
    let Some(_pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let seed = db::testing::seed_pool();
    let mut tx = seed.begin().await.unwrap();
    sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let audit_id: Uuid = sqlx::query_scalar(
        "INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) \
         VALUES ('immediate-chain-test','audit_chain_test','immediate-chain-test',$1) RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM audit_chain_links WHERE chain_key=$1 AND audit_log_id=$2)",
    )
    .bind(tenant_id)
    .bind(audit_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(
        linked,
        "the immediate deferred trigger must see its recorded chain key"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn xtenant_sql_function_audit_is_chained() {
    let Some(_pool) = pool().await else { return };
    let marker = format!("audit-chain-{}", Uuid::new_v4());
    let seed = db::testing::seed_pool();
    sqlx::query("SELECT xtenant._audit('audit_chain_test', NULL, NULL, $1, '{}'::jsonb, NULL)")
        .bind(&marker)
        .execute(&seed)
        .await
        .unwrap();
    let row = sqlx::query(
        "SELECT a.id, l.chain_key, l.seq, l.hash FROM audit_logs a \
         JOIN audit_chain_links l ON l.audit_log_id=a.id \
         WHERE a.resource_id=$1 AND a.action='xtenant.audit_chain_test'",
    )
    .bind(&marker)
    .fetch_one(&seed)
    .await
    .unwrap();
    assert_eq!(row.get::<Uuid, _>("chain_key"), Uuid::nil());
    assert!(row.get::<i64, _>("seq") > 0);
    assert_eq!(row.get::<Vec<u8>, _>("hash").len(), 32);
}

#[tokio::test]
async fn runtime_cannot_write_chain_metadata() {
    let Some(pool) = pool().await else { return };
    let tenant_id = tenant().await;
    for statement in [
        "SELECT count(*) FROM audit_chain_heads",
        "SELECT count(*) FROM audit_chain_links",
    ] {
        let error = sqlx::query(statement)
            .execute(&pool)
            .await
            .expect_err("runtime must not read chain metadata");
        assert_eq!(
            error
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref(),
            Some("42501"),
            "unexpected SQLSTATE for {statement}"
        );
    }
    for statement in [
        "INSERT INTO audit_chain_heads (chain_key) VALUES ($1)",
        "INSERT INTO audit_chain_links (chain_key, seq, audit_log_id, hash, hash_version) \
         VALUES ($1, 900, '00000000-0000-0000-0000-000000000001', decode(repeat('00', 32), 'hex'), 1)",
    ] {
        let error = sqlx::query(statement)
            .bind(tenant_id)
            .execute(&pool)
            .await
            .expect_err("runtime must not write chain metadata");
        assert_eq!(
            error.as_database_error().and_then(|error| error.code()).as_deref(),
            Some("42501"),
            "unexpected SQLSTATE for {statement}"
        );
    }
}

#[tokio::test]
async fn chain_links_reject_update_and_delete() {
    let Some(_pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let audit_id = audit_row(
        &db::testing::seed_pool(),
        Some(tenant_id),
        "append-only-link",
    )
    .await;

    for statement in [
        "UPDATE audit_chain_links SET hash=hash WHERE audit_log_id=$1",
        "DELETE FROM audit_chain_links WHERE audit_log_id=$1",
    ] {
        let mut tx = db::testing::owner_pool().begin().await.unwrap();
        sqlx::query("GRANT UPDATE, DELETE ON audit_chain_links TO app_platform")
            .execute(&mut *tx)
            .await
            .unwrap();
        db::testing::become_platform(&mut tx).await;
        let error = sqlx::query(statement)
            .bind(audit_id)
            .execute(&mut *tx)
            .await
            .expect_err("chain link mutation must be rejected by its append-only trigger");
        assert_eq!(
            error.as_database_error().unwrap().message(),
            "audit_logs is append-only; UPDATE and DELETE are not permitted"
        );
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn platform_chain_table_privileges_are_limited_to_append_operations() {
    let Some(_pool) = pool().await else { return };
    let privileges: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege('app_platform','audit_chain_links','UPDATE'), \
                has_table_privilege('app_platform','audit_chain_links','DELETE'), \
                has_table_privilege('app_platform','audit_chain_heads','UPDATE'), \
                has_table_privilege('app_platform','audit_chain_heads','DELETE')",
    )
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(privileges, (false, false, true, false));
}

#[tokio::test]
async fn audit_log_columns_match_the_pinned_hash_contract() {
    let Some(_pool) = pool().await else { return };
    let actual: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns \
         WHERE table_schema='public' AND table_name='audit_logs' ORDER BY ordinal_position",
    )
    .fetch_all(&db::testing::seed_pool())
    .await
    .unwrap();
    let expected = [
        "id",
        "actor_user_id",
        "action",
        "resource_type",
        "resource_id",
        "tenant_id",
        "details",
        "created_at",
        "updated_at",
        "platform_access_session_id",
    ];
    assert_eq!(
        actual.iter().map(String::as_str).collect::<Vec<_>>(),
        expected,
        "a new audit_logs column must be added to the canonical hash and this pinned list; updated_at is deliberately excluded"
    );
}

#[tokio::test]
async fn backfill_covers_seeded_tenant_and_platform_rows_despite_owner_rls() {
    let Some(_pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let owner = db::testing::owner_pool();
    let mut tx = owner.begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    let tenant_id_row: Uuid = sqlx::query_scalar(
        "INSERT INTO audit_logs (action, resource_type, resource_id, tenant_id) \
         VALUES ('historic-tenant','backfill-test','historic-tenant',$1) RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let platform_id: Uuid = sqlx::query_scalar(
        "INSERT INTO audit_logs (action, resource_type, resource_id) \
         VALUES ('historic-platform','backfill-test','historic-platform') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    db::testing::become_owner(&mut tx).await;
    sqlx::query("ALTER TABLE audit_logs ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    let unlinked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_chain_links WHERE audit_log_id = ANY($1)")
            .bind([tenant_id_row, platform_id])
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(unlinked, 0, "seeded historical rows must have no links");

    db::testing::become_owner(&mut tx).await;
    sqlx::raw_sql(include_str!(
        "../../../migrations/0145_audit_chain_backfill.sql"
    ))
    .execute(&mut *tx)
    .await
    .unwrap();
    db::testing::become_platform(&mut tx).await;

    for (chain, id) in [(tenant_id, tenant_id_row), (Uuid::nil(), platform_id)] {
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM audit_chain_links WHERE chain_key=$1 AND audit_log_id=$2)",
        )
        .bind(chain)
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(linked);
    }
    let function_remains: bool =
        sqlx::query_scalar("SELECT to_regprocedure('public.audit_chain_backfill()') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(
        !function_remains,
        "migration must remove its backfill function"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn altered_audit_row_no_longer_matches_its_chain_hash() {
    let Some(_pool) = pool().await else { return };
    let tenant_id = tenant().await;
    let pool = db::testing::seed_pool();
    let audit_id = audit_row(&pool, Some(tenant_id), "tamper-source").await;
    let mut tx = db::testing::owner_pool().begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_logs DISABLE TRIGGER audit_logs_append_only")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    sqlx::query("UPDATE audit_logs SET action='tampered' WHERE id=$1")
        .bind(audit_id)
        .execute(&mut *tx)
        .await
        .unwrap();

    let matches: bool = sqlx::query_scalar(
        "SELECT sha256(COALESCE(l.prev_hash, ''::bytea) || \
                audit_chain_canonical_v1(a, l.chain_key, l.seq)) = l.hash \
           FROM audit_logs a JOIN audit_chain_links l ON l.audit_log_id=a.id WHERE a.id=$1",
    )
    .bind(audit_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(
        !matches,
        "altered row must no longer match its stored SHA-256 link"
    );
    tx.rollback().await.unwrap();
}
