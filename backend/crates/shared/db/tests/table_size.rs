//! Catalog size monitoring must work as app_runtime without exposing tenant rows.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use db::table_size::{monitored_table_sizes, table_sizes, MONITORED_TABLES};
use sqlx::PgPool;
use std::time::Duration;

fn can_run() -> bool {
    if std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1") {
        return true;
    }

    let has_database_url = std::env::var("DATABASE_URL").is_ok_and(|value| !value.is_empty());
    let has_migration_url =
        std::env::var("MIGRATION_DATABASE_URL").is_ok_and(|value| !value.is_empty());
    if has_database_url && has_migration_url {
        true
    } else {
        eprintln!(
            "skipping table size test: both DATABASE_URL and MIGRATION_DATABASE_URL must be set"
        );
        false
    }
}

#[tokio::test]
async fn partitioned_table_size_sums_partitions_without_double_counting_parent_rows() {
    if !can_run() {
        return;
    }

    let owner = db::lazy_pool(&db::testing::owner_url(), 1, Duration::from_secs(10));
    sqlx::query(
        "CREATE TEMP TABLE partitioned_size_test (id bigint NOT NULL, payload text NOT NULL, \
         PRIMARY KEY (id)) PARTITION BY RANGE (id)",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TEMP TABLE partitioned_size_test_low PARTITION OF partitioned_size_test \
         FOR VALUES FROM (0) TO (300)",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TEMP TABLE partitioned_size_test_high PARTITION OF partitioned_size_test \
         FOR VALUES FROM (300) TO (500)",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO partitioned_size_test \
         SELECT id, repeat('x', 128) FROM generate_series(0, 499) AS id",
    )
    .execute(&owner)
    .await
    .unwrap();
    // Without this the insert counters can reach the statistics after ANALYZE and count twice.
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("ANALYZE partitioned_size_test_low")
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("ANALYZE partitioned_size_test_high")
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("ANALYZE partitioned_size_test")
        .execute(&owner)
        .await
        .unwrap();

    let schema_name: String =
        sqlx::query_scalar("SELECT nspname FROM pg_namespace WHERE oid = pg_my_temp_schema()")
            .fetch_one(&owner)
            .await
            .unwrap();
    let expected_bytes: i64 = sqlx::query_scalar(
        "SELECT SUM(pg_total_relation_size(c.oid))::bigint \
         FROM pg_class AS c \
         WHERE c.relnamespace = pg_my_temp_schema() \
           AND c.relname IN ('partitioned_size_test_low', 'partitioned_size_test_high')",
    )
    .fetch_one(&owner)
    .await
    .unwrap();

    let sizes = table_sizes(&owner, &schema_name, &["partitioned_size_test"])
        .await
        .unwrap();
    let size = sizes.first().expect("one monitored table size");
    assert_eq!(sizes.len(), 1);
    assert!(size.total_bytes > 0);
    assert_eq!(size.total_bytes, expected_bytes);
    assert_eq!(size.estimated_rows, 500);
    owner.close().await;
}

#[tokio::test]
async fn a_locked_table_times_out_instead_of_blocking_the_collector() {
    if !can_run() {
        return;
    }

    // A temp table keeps the exclusive lock away from tables other tests use.
    let owner_url = db::testing::owner_url();
    let holder = db::lazy_pool(&owner_url, 1, Duration::from_secs(10));
    sqlx::query("CREATE TEMP TABLE locked_size_test (id bigint)")
        .execute(&holder)
        .await
        .unwrap();
    let schema_name: String =
        sqlx::query_scalar("SELECT nspname FROM pg_namespace WHERE oid = pg_my_temp_schema()")
            .fetch_one(&holder)
            .await
            .unwrap();
    let mut lock = holder.begin().await.unwrap();
    sqlx::query("LOCK TABLE locked_size_test IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();

    let reader = db::lazy_pool(&owner_url, 1, Duration::from_secs(10));
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        table_sizes(&reader, &schema_name, &["locked_size_test"]),
    )
    .await
    .expect("the database must cancel the wait")
    .unwrap_err();
    let code = error.as_database_error().and_then(|db| db.code());
    assert_eq!(code.as_deref(), Some("55P03"), "lock timeout, got {error}");

    lock.rollback().await.unwrap();
    reader.close().await;
    holder.close().await;
}

fn runtime_pool() -> PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    db::lazy_pool(&url, 3, Duration::from_secs(10))
}

#[tokio::test]
async fn returns_catalog_sizes_without_tenant_context_and_preserves_rls() {
    if !can_run() {
        return;
    }
    db::testing::migrate().await;
    let seed = db::testing::seed_pool();
    let runtime = runtime_pool();

    let before = monitored_table_sizes(&runtime).await.unwrap();
    let names: Vec<_> = before.iter().map(|table| table.name.as_str()).collect();
    let mut expected = MONITORED_TABLES.to_vec();
    expected.sort_unstable();
    assert_eq!(names, expected);
    assert!(before.iter().all(|table| table.total_bytes > 0));
    assert!(before.iter().all(|table| table.estimated_rows >= 0));

    let tenant = db::testing::insert_tenant(
        &seed,
        "Table size test",
        &format!("size-{}", uuid::Uuid::new_v4()),
    )
    .await;
    let customer: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) \
         VALUES ($1, 'Table size test') RETURNING id",
    )
    .bind(tenant)
    .fetch_one(&seed)
    .await
    .unwrap();
    let conversation: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status) \
         VALUES ($1, $2, 'web_chat', 'open') RETURNING id",
    )
    .bind(tenant)
    .bind(customer)
    .fetch_one(&seed)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body) \
         SELECT $1, $2, 'customer', 'table size test' FROM generate_series(1, 500)",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(&seed)
    .await
    .unwrap();
    // ANALYZE needs the table owner; any other role is skipped with only a warning.
    let owner = db::testing::owner_pool();
    sqlx::query("ANALYZE public.messages")
        .execute(&owner)
        .await
        .unwrap();
    owner.close().await;

    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM public.messages")
        .fetch_one(&runtime)
        .await
        .unwrap();
    assert_eq!(
        visible, 0,
        "runtime must not see tenant message rows without context"
    );

    let after = monitored_table_sizes(&runtime).await.unwrap();
    let messages = after.iter().find(|table| table.name == "messages").unwrap();
    assert!(
        messages.estimated_rows >= 500,
        "ANALYZE estimate should include the inserted rows"
    );
    runtime.close().await;
}
