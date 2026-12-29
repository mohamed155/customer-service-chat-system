//! Catalog size monitoring must work as app_runtime without exposing tenant rows.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use db::table_size::{monitored_table_sizes, MONITORED_TABLES};
use sqlx::PgPool;
use std::time::Duration;

fn can_run() -> bool {
    if std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1")
        || std::env::var("MIGRATION_DATABASE_URL").is_ok_and(|v| !v.is_empty())
    {
        true
    } else {
        eprintln!("skipping table size test: MIGRATION_DATABASE_URL not set");
        false
    }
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
