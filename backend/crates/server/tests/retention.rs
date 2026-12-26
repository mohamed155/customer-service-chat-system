#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;
use storage::ObjectStorage;
use uuid::Uuid;

type UsageScrubRow = (
    Option<String>,
    Option<serde_json::Value>,
    Option<String>,
    Option<i32>,
    Option<i32>,
);
type AttachmentRetryState = (
    Option<chrono::DateTime<Utc>>,
    i32,
    Option<chrono::DateTime<Utc>>,
    Option<Uuid>,
    Option<chrono::DateTime<Utc>>,
);
type AiUsageRetentionRow = (
    Option<String>,
    Option<serde_json::Value>,
    Option<String>,
    i32,
    Option<chrono::DateTime<Utc>>,
);
type PreservedAiUsageFields = (
    String,
    String,
    Option<i32>,
    Option<i32>,
    String,
    bool,
    i32,
    chrono::DateTime<Utc>,
);
type PreservedAiGenerationFields = (
    Option<Uuid>,
    Option<String>,
    Option<String>,
    String,
    i32,
    chrono::DateTime<Utc>,
);
type ErasureFencedUsageRow = (
    Option<String>,
    Option<serde_json::Value>,
    Option<String>,
    Option<i32>,
    Option<i32>,
    Option<i64>,
);
type ErasedFencedUsageRow = (
    Option<String>,
    Option<serde_json::Value>,
    Option<String>,
    Option<i32>,
    Option<i32>,
);

async fn pool() -> Option<PgPool> {
    let required = std::env::var("REQUIRE_DB_TESTS").as_deref() == Ok("1");
    let Ok(url) = std::env::var("DATABASE_URL") else {
        assert!(!required, "DATABASE_URL is required");
        return None;
    };
    let pool = db::lazy_pool(&url, 6, Duration::from_secs(5));
    if let Err(error) = sqlx::query("SELECT 1").execute(&pool).await {
        assert!(!required, "{error}");
        return None;
    }
    db::testing::migrate().await;
    Some(pool)
}

async fn tenant(pool: &PgPool, prefix: &str) -> (Uuid, Uuid, Uuid) {
    let id = db::testing::insert_tenant(
        pool,
        prefix,
        &format!("retention-{}", Uuid::now_v7().simple()),
    )
    .await;
    let user = Uuid::now_v7();
    let member = db::testing::seed_pool();
    sqlx::query("INSERT INTO users (id, email, display_name) VALUES ($1, $2, 'Retention owner')")
        .bind(user)
        .bind(format!("{}@retention.test", Uuid::now_v7().simple()))
        .execute(&member)
        .await
        .unwrap();
    let membership: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, 'owner') RETURNING id",
    )
    .bind(id)
    .bind(user)
    .fetch_one(&member)
    .await
    .unwrap();
    (id, user, membership)
}

async fn seed_customer(tenant: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO customers (tenant_id, display_name) VALUES ($1, $2) RETURNING id",
    )
    .bind(tenant)
    .bind(name)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap()
}

async fn seed_conversation(tenant: Uuid, customer: Uuid, status: &str, old: bool) -> Uuid {
    let owner = db::testing::seed_pool();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status,
            last_activity_at, closed_at)
         VALUES ($1, $2, 'web_chat', $3,
            CASE WHEN $4 THEN now() - interval '60 days' ELSE now() END,
            CASE WHEN $4 AND $3 IN ('resolved','closed') THEN now() - interval '60 days' END)
         RETURNING id",
    )
    .bind(tenant)
    .bind(customer)
    .bind(status)
    .bind(old)
    .fetch_one(&owner)
    .await
    .unwrap();
    if old && matches!(status, "resolved" | "closed") {
        sqlx::query(
            "UPDATE conversations SET closed_at = now() - interval '60 days',
                last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(id)
        .execute(&owner)
        .await
        .unwrap();
    }
    id
}

async fn seed_message(tenant: Uuid, conversation: Uuid, status: &str, body: &str) -> Uuid {
    let owner = db::testing::seed_pool();
    sqlx::query("UPDATE conversations SET status = 'open' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(conversation)
        .execute(&owner)
        .await
        .unwrap();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body)
         VALUES ($1, $2, 'customer', $3) RETURNING id",
    )
    .bind(tenant)
    .bind(conversation)
    .bind(body)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET status = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(conversation)
        .bind(status)
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(conversation)
    .execute(&owner)
    .await
    .unwrap();
    id
}

struct AttachmentStorage {
    inner: storage::InMemoryStorage,
    fail_once: AtomicBool,
    timeout_once: AtomicBool,
    reopen_on_delete: Option<(Uuid, Uuid)>,
}

#[async_trait::async_trait]
impl storage::ObjectStorage for AttachmentStorage {
    async fn put(
        &self,
        key: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<(), storage::StorageError> {
        self.inner.put(key, content_type, bytes).await
    }
    async fn get(&self, key: &str) -> Result<(Vec<u8>, String), storage::StorageError> {
        self.inner.get(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), storage::StorageError> {
        if self.timeout_once.swap(false, Ordering::SeqCst) {
            if let Some((tenant_id, conversation_id)) = self.reopen_on_delete {
                sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
                    .bind(tenant_id)
                    .bind(conversation_id)
                    .execute(&db::testing::seed_pool())
                    .await
                    .map_err(|error| storage::StorageError::Other(error.to_string()))?;
            }
            tokio::time::sleep(Duration::from_secs(11)).await;
            return Ok(());
        }
        if self.fail_once.swap(false, Ordering::SeqCst) {
            if let Some((tenant_id, conversation_id)) = self.reopen_on_delete {
                sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
                    .bind(tenant_id)
                    .bind(conversation_id)
                    .execute(&db::testing::seed_pool())
                    .await
                    .map_err(|error| storage::StorageError::Other(error.to_string()))?;
            }
            return Err(storage::StorageError::Other("injected failure".into()));
        }
        if matches!(
            self.inner.get(key).await,
            Err(storage::StorageError::NotFound)
        ) {
            return Err(storage::StorageError::NotFound);
        }
        self.inner.delete(key).await
    }
    async fn probe(&self) -> Result<(), storage::StorageError> {
        self.inner.probe().await
    }
}

async fn seed_stored_attachment(
    tenant: Uuid,
    conversation: Uuid,
    id: Uuid,
    key: Option<String>,
) -> Uuid {
    let owner = db::testing::seed_pool();
    let message: Uuid = sqlx::query_scalar(
        "INSERT INTO messages (tenant_id,conversation_id,kind,body) VALUES ($1,$2,'customer','attachment') RETURNING id",
    ).bind(tenant).bind(conversation).fetch_one(&owner).await.unwrap();
    sqlx::query(
        "INSERT INTO message_attachments (id,tenant_id,message_id,kind,status,storage_key,mime_type,file_name)
         VALUES ($1,$2,$3,'document','stored',$4,'text/plain','private.txt')",
    ).bind(id).bind(tenant).bind(message).bind(key).execute(&owner).await.unwrap();
    id
}

#[tokio::test]
async fn closed_at_backfill_as_app_owner_bypasses_rls_without_firing_user_triggers() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-backfill").await;
    let customer = seed_customer(tenant_id, "backfill customer").await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let conversation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status)
         VALUES ($1, $2, 'web_chat', 'closed') RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET closed_at = NULL WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(conversation_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let updated_before: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM conversations WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(conversation_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();

    db::testing::become_owner(&mut tx).await;
    sqlx::query("ALTER TABLE conversations NO FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE conversations DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = updated_at
         WHERE tenant_id = $1 AND id = $2 AND status IN ('resolved', 'closed') AND closed_at IS NULL",
    )
    .bind(tenant_id)
    .bind(conversation_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE conversations ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE conversations FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .unwrap();
    db::testing::become_platform(&mut tx).await;
    let (closed_at, updated_after): (Option<chrono::DateTime<Utc>>, chrono::DateTime<Utc>) =
        sqlx::query_as(
            "SELECT closed_at, updated_at FROM conversations WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(conversation_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(closed_at, Some(updated_before));
    assert_eq!(updated_after, updated_before);
}

#[tokio::test]
async fn ai_usage_conversation_backfill_as_app_owner_reaches_forced_rls_rows() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "ai-usage-attribution-backfill").await;
    let customer = seed_customer(tenant_id, "attribution backfill customer").await;
    let conversation = seed_conversation(tenant_id, customer, "open", false).await;
    let trigger = seed_message(tenant_id, conversation, "open", "historic provider call").await;
    let seed = db::testing::seed_pool();
    let usage_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id,provider,model,input_tokens,output_tokens,status,streamed,latency_ms,
             request_content,response_content)
         VALUES ($1,'openai','gpt-test',4,7,'success',false,13,
                 '{\"prompt\":\"historic\"}'::jsonb,'historic response') RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&seed)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ai_generations
            (tenant_id,conversation_id,trigger_message_id,usage_record_id,outcome,latency_ms)
         VALUES ($1,$2,$3,$4,'success',13)",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(trigger)
    .bind(usage_id)
    .execute(&seed)
    .await
    .unwrap();

    let mut tx = db::testing::owner_tx().await;
    let update = "UPDATE ai_usage_records u SET conversation_id = linked.conversation_id
        FROM (SELECT usage_record_id,
                     (array_agg(conversation_id ORDER BY conversation_id))[1] AS conversation_id
                FROM ai_generations
               WHERE tenant_id=$1 AND usage_record_id IS NOT NULL AND conversation_id IS NOT NULL
               GROUP BY usage_record_id
              HAVING count(DISTINCT conversation_id) = 1) linked
       WHERE u.tenant_id=$1 AND u.id = linked.usage_record_id";
    let forced_noop = sqlx::query(update)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        forced_noop.rows_affected(),
        0,
        "forced RLS must reproduce the migration bug"
    );

    let user_update_triggers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_trigger
          WHERE tgrelid IN ('ai_usage_records'::regclass, 'ai_generations'::regclass)
            AND NOT tgisinternal AND (tgtype & 16) = 16",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        user_update_triggers, 0,
        "backfill tables must not have user UPDATE triggers"
    );
    sqlx::query("SELECT set_config('app.tenant_id',$1,true)")
        .bind(tenant_id.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let backfilled = sqlx::query(update)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        backfilled.rows_affected() >= 1,
        "app_owner backfill must reach historic usage"
    );
    let force_state: (bool, bool) = sqlx::query_as(
        "SELECT (SELECT relforcerowsecurity FROM pg_class WHERE oid='ai_usage_records'::regclass),
                (SELECT relforcerowsecurity FROM pg_class WHERE oid='ai_generations'::regclass)",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        force_state,
        (true, true),
        "backfill must preserve forced RLS"
    );
    db::testing::become_platform(&mut tx).await;
    let attributed: Option<Uuid> = sqlx::query_scalar(
        "SELECT conversation_id FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(usage_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(attributed, Some(conversation));
}

#[tokio::test]
async fn ai_usage_insert_for_erasure_pending_customer_keeps_usage_but_scrubs_content() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, user_id, _) = tenant(&pool, "retention-ai-usage-erasure-fence").await;
    let customer = seed_customer(tenant_id, "pending erasure customer").await;
    let conversation = seed_conversation(tenant_id, customer, "open", false).await;
    let owner = db::testing::seed_pool();
    let price_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_model_prices
            (provider,model,input_micro_usd_per_million,output_micro_usd_per_million,effective_from,created_by)
         VALUES ('openai','privacy-fence-model',100,200,now(),$1) RETURNING id",
    )
    .bind(user_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE customers SET erasure_pending_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(customer)
        .execute(&owner)
        .await
        .unwrap();

    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let usage_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id,conversation_id,provider,model,input_tokens,output_tokens,status,streamed,
             latency_ms,request_id,request_content,response_content,cost_micros,cost_currency,price_id,cost_status)
         VALUES ($1,$2,'openai','privacy-fence-model',31,17,'success',false,9,
                 'private-request-id','{\"prompt\":\"private\"}'::jsonb,'private response',456,'USD',$3,'priced')
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(price_id)
    .fetch_one(work.conn())
    .await
    .unwrap();
    work.commit().await.unwrap();

    let (request_id, request_content, response_content, input, output, cost): ErasureFencedUsageRow = sqlx::query_as(
        "SELECT request_id,request_content,response_content,input_tokens,output_tokens,cost_micros
         FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(usage_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(request_id.is_none() && request_content.is_none() && response_content.is_none());
    assert_eq!((input, output, cost), (Some(31), Some(17), Some(456)));
}

#[tokio::test]
async fn ai_usage_insert_for_erased_customer_keeps_usage_but_scrubs_content() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-ai-usage-erased-fence").await;
    let customer = seed_customer(tenant_id, "erased customer").await;
    let conversation = seed_conversation(tenant_id, customer, "open", false).await;
    let owner = db::testing::seed_pool();
    sqlx::query("UPDATE customers SET erased_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(customer)
        .execute(&owner)
        .await
        .unwrap();

    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let usage_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id,conversation_id,provider,model,input_tokens,output_tokens,status,streamed,
             latency_ms,request_id,request_content,response_content)
         VALUES ($1,$2,'openai','erased-fence-model',13,8,'success',false,4,
                 'erased-request-id','{\"prompt\":\"erased\"}'::jsonb,'erased response')
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation)
    .fetch_one(work.conn())
    .await
    .unwrap();
    work.commit().await.unwrap();

    let (request_id, request_content, response_content, input, output): ErasedFencedUsageRow =
        sqlx::query_as(
            "SELECT request_id,request_content,response_content,input_tokens,output_tokens
         FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant_id)
        .bind(usage_id)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert!(request_id.is_none() && request_content.is_none() && response_content.is_none());
    assert_eq!((input, output), (Some(13), Some(8)));
}

#[tokio::test]
async fn inactive_customer_scan_fills_batch_past_ineligible_old_customers() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-inactive-customer-fill").await;
    let owner = db::testing::seed_pool();
    let mut customers: Vec<_> = (0..200).map(|_| Uuid::now_v7()).collect();
    customers.sort_unstable();
    for (index, customer) in customers.iter().copied().enumerate() {
        sqlx::query(
            "INSERT INTO customers (id,tenant_id,display_name,created_at)
             VALUES ($1,$2,'old retention candidate',now()-interval '90 days')",
        )
        .bind(customer)
        .bind(tenant_id)
        .execute(&owner)
        .await
        .unwrap();
        if index == 0 {
            sqlx::query(
                "INSERT INTO conversations (tenant_id,customer_id,channel,status)
                 VALUES ($1,$2,'web_chat','open')",
            )
            .bind(tenant_id)
            .bind(customer)
            .execute(&owner)
            .await
            .unwrap();
        }
    }
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days)
         VALUES ($1,'inactive_customers',true,30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    for _ in 0..2 {
        assert!(
            retention::infrastructure::worker::process_one_for_tenant_with_storage(
                &pool,
                Some(tenant_id),
                &server::retention_ports::NotificationPort,
                &storage::InMemoryStorage::default(),
            )
            .await
            .unwrap()
        );
    }

    let anonymized: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM customers WHERE tenant_id=$1 AND retention_anonymized_at IS NOT NULL",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(anonymized, 199);
    let (marker, name): (Option<chrono::DateTime<Utc>>, String) = sqlx::query_as(
        "SELECT retention_anonymized_at,display_name FROM customers WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customers[1])
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(marker.is_some());
    assert_eq!(name, "[retained customer]");

    let outcomes: Vec<(i32, i32, i32)> = sqlx::query_as(
        "SELECT scanned,anonymized,skipped FROM retention_batch_outcomes
         WHERE tenant_id=$1 AND category='inactive_customers' ORDER BY completed_at",
    )
    .bind(tenant_id)
    .fetch_all(&owner)
    .await
    .unwrap();
    assert_eq!(outcomes, vec![(200, 100, 1), (99, 99, 0)]);
}

#[tokio::test]
async fn policy_defaults_delays_tightening_and_rejects_unavailable_categories() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, actor, _) = tenant(&pool, "retention-policy").await;
    let initial = retention::application::policy::get_policy(&pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(initial.available_categories.len(), 4);
    assert!(!initial.policies[0].enabled);
    assert!(initial.policies[0].period_days.is_none());
    assert!(!initial.policies[1].enabled);
    assert!(initial.policies[1].period_days.is_none());

    let scheduled = retention::application::policy::replace_policy(
        &pool,
        tenant_id,
        actor,
        retention::application::policy::ReplacePolicyRequest {
            policies: vec![
                retention::application::policy::PolicyInput {
                    category: "conversations_messages".into(),
                    enabled: true,
                    period_days: Some(30),
                },
                retention::application::policy::PolicyInput {
                    category: "attachments".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "ai_logs".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "inactive_customers".into(),
                    enabled: false,
                    period_days: None,
                },
            ],
        },
    )
    .await
    .unwrap();
    let effective = scheduled.policies[0].effective_at.unwrap();
    assert!(effective >= Utc::now() + chrono::Duration::hours(23));
    assert!(scheduled.policies[0].pending_change.is_some());
    assert!(!scheduled.policies[0].enabled);
    assert_eq!(scheduled.policies[0].pending_enabled, Some(true));
    assert_eq!(scheduled.policies[0].pending_period_days, Some(30));

    let change_id = scheduled.policies[0].pending_change.unwrap();
    retention::application::policy::cancel_pending(&pool, tenant_id, actor, change_id)
        .await
        .unwrap();
    let unavailable = retention::application::policy::replace_policy(
        &pool,
        tenant_id,
        actor,
        retention::application::policy::ReplacePolicyRequest {
            policies: vec![
                retention::application::policy::PolicyInput {
                    category: "unknown_category".into(),
                    enabled: true,
                    period_days: Some(30),
                },
                retention::application::policy::PolicyInput {
                    category: "conversations_messages".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "attachments".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "ai_logs".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "inactive_customers".into(),
                    enabled: false,
                    period_days: None,
                },
            ],
        },
    )
    .await;
    assert!(matches!(
        unavailable,
        Err(retention::application::policy::ReplaceError::UnavailableCategory)
    ));
    let invalid = retention::application::policy::replace_policy(
        &pool,
        tenant_id,
        actor,
        retention::application::policy::ReplacePolicyRequest {
            policies: vec![
                retention::application::policy::PolicyInput {
                    category: "conversations_messages".into(),
                    enabled: true,
                    period_days: Some(29),
                },
                retention::application::policy::PolicyInput {
                    category: "attachments".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "ai_logs".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "inactive_customers".into(),
                    enabled: false,
                    period_days: None,
                },
            ],
        },
    )
    .await;
    assert!(matches!(
        invalid,
        Err(retention::application::policy::ReplaceError::InvalidPeriod)
    ));

    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE tenant_id = $1 AND action LIKE 'tenant.retention_%'",
    )
    .bind(tenant_id)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    assert_eq!(
        events, 5,
        "all four category changes and cancellation are audited"
    );
}

#[tokio::test]
async fn saving_an_unchanged_pending_policy_preserves_its_deadline_and_audit() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, actor, _) = tenant(&pool, "retention-pending-policy-preserved").await;
    let owner = db::testing::seed_pool();
    let replace =
        |attachments_enabled: bool| retention::application::policy::ReplacePolicyRequest {
            policies: vec![
                retention::application::policy::PolicyInput {
                    category: "conversations_messages".into(),
                    enabled: true,
                    period_days: Some(30),
                },
                retention::application::policy::PolicyInput {
                    category: "attachments".into(),
                    enabled: attachments_enabled,
                    period_days: attachments_enabled.then_some(365),
                },
                retention::application::policy::PolicyInput {
                    category: "ai_logs".into(),
                    enabled: false,
                    period_days: None,
                },
                retention::application::policy::PolicyInput {
                    category: "inactive_customers".into(),
                    enabled: false,
                    period_days: None,
                },
            ],
        };

    let first =
        retention::application::policy::replace_policy(&pool, tenant_id, actor, replace(false))
            .await
            .unwrap();
    let original = &first.policies[0];
    let original_change = original.pending_change.unwrap();
    let original_effective_at = original.effective_at.unwrap();

    let second =
        retention::application::policy::replace_policy(&pool, tenant_id, actor, replace(true))
            .await
            .unwrap();
    let retained = &second.policies[0];
    assert_eq!(retained.pending_change, Some(original_change));
    assert_eq!(retained.effective_at, Some(original_effective_at));
    assert_eq!(retained.pending_enabled, Some(true));
    assert_eq!(retained.pending_period_days, Some(30));

    let matching_audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE tenant_id = $1
         AND action = 'tenant.retention_change_scheduled'
         AND details->>'change_id' = $2",
    )
    .bind(tenant_id)
    .bind(original_change.to_string())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(matching_audits, 1, "the pending change is audited once");
}

#[tokio::test]
async fn ai_log_retention_uses_strict_age_and_preserves_usage_aggregates() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, membership) = tenant(&pool, "retention-ai-logs").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "AI log customer").await;
    let eligible_conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    let trigger = seed_message(
        tenant_id,
        eligible_conversation,
        "closed",
        "private trigger",
    )
    .await;
    let usage: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id,conversation_id,provider,model,input_tokens,output_tokens,status,streamed,latency_ms,
             request_id,request_content,response_content,created_at)
         VALUES ($1,$2,'openai','gpt-test',17,23,'success',true,41,'corr-usage',
                 '{\"prompt\":\"private\"}'::jsonb,'private response',now()-interval '60 days')
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible_conversation)
    .fetch_one(&owner)
    .await
    .unwrap();
    let generation: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id,conversation_id,trigger_message_id,usage_record_id,provider,model,outcome,
             latency_ms,request_id,created_at)
         VALUES ($1,$2,$3,$4,'openai','gpt-test','success',41,'corr-generation',
                 now()-interval '60 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible_conversation)
    .bind(trigger)
    .bind(usage)
    .fetch_one(&owner)
    .await
    .unwrap();
    let active_customer = seed_customer(tenant_id, "active AI customer").await;
    let active_conversation = seed_conversation(tenant_id, active_customer, "open", false).await;
    let active_trigger =
        seed_message(tenant_id, active_conversation, "open", "active trigger").await;
    let active_generation: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id,conversation_id,trigger_message_id,outcome,latency_ms,request_id,created_at)
         VALUES ($1,$2,$3,'success',9,'active-correlation',now()-interval '60 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(active_conversation)
    .bind(active_trigger)
    .fetch_one(&owner)
    .await
    .unwrap();
    let held_customer = seed_customer(tenant_id, "held AI customer").await;
    let held_conversation = seed_conversation(tenant_id, held_customer, "closed", true).await;
    sqlx::query(
        "UPDATE conversations SET legal_hold_at=now(),legal_hold_by_membership_id=$3,
             legal_hold_reason='retention test' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(held_conversation)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    let held_trigger = seed_message(tenant_id, held_conversation, "closed", "held trigger").await;
    let held_generation: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id,conversation_id,trigger_message_id,outcome,latency_ms,request_id,created_at)
         VALUES ($1,$2,$3,'success',7,'held-correlation',now()-interval '60 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(held_conversation)
    .bind(held_trigger)
    .fetch_one(&owner)
    .await
    .unwrap();
    let mut held_usage_ids = Vec::new();
    for round in 0..2 {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO ai_usage_records
                (tenant_id,conversation_id,provider,model,input_tokens,output_tokens,status,streamed,
                 latency_ms,request_id,request_content,response_content,created_at)
             VALUES ($1,$2,'openai','gpt-test',3,4,'success',false,5,$3,
                     '{\"prompt\":\"held round\"}'::jsonb,'held response',now()-interval '60 days')
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(held_conversation)
        .bind(format!("held-round-{round}"))
        .fetch_one(&owner)
        .await
        .unwrap();
        held_usage_ids.push(id);
    }
    let customer_held = seed_customer(tenant_id, "customer held AI customer").await;
    sqlx::query(
        "UPDATE customers SET legal_hold_at=now(),legal_hold_by_membership_id=$3,
             legal_hold_reason='retention test' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customer_held)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    let customer_held_conversation =
        seed_conversation(tenant_id, customer_held, "closed", true).await;
    let customer_held_trigger = seed_message(
        tenant_id,
        customer_held_conversation,
        "closed",
        "customer-held trigger",
    )
    .await;
    let customer_held_generation: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id,conversation_id,trigger_message_id,outcome,latency_ms,request_id,created_at)
         VALUES ($1,$2,$3,'success',8,'customer-held-correlation',now()-interval '60 days')
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(customer_held_conversation)
    .bind(customer_held_trigger)
    .fetch_one(&owner)
    .await
    .unwrap();
    let unattributed_usage: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id,provider,model,input_tokens,output_tokens,status,streamed,latency_ms,
             request_id,request_content,response_content,created_at)
         VALUES ($1,'anthropic','claude-test',5,8,'success',false,12,'unattributed-correlation',
                 '{\"prompt\":\"unattributed\"}'::jsonb,'unattributed response',now()-interval '60 days')
         RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days)
         VALUES ($1,'ai_logs',true,30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    let before: (i64, i64) = sqlx::query_as(
        "SELECT sum(input_tokens)::bigint,sum(output_tokens)::bigint FROM ai_usage_records WHERE tenant_id=$1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let preserved_usage_before: PreservedAiUsageFields = sqlx::query_as(
        "SELECT provider,model,input_tokens,output_tokens,status,streamed,latency_ms,created_at
         FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(usage)
    .fetch_one(&owner)
    .await
    .unwrap();
    let preserved_generation_before: PreservedAiGenerationFields = sqlx::query_as(
        "SELECT usage_record_id,provider,model,outcome,latency_ms,created_at
         FROM ai_generations WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(generation)
    .fetch_one(&owner)
    .await
    .unwrap();
    let aggregate_from = Utc::now() - chrono::Duration::days(100);
    let aggregate_to = Utc::now() + chrono::Duration::days(1);
    let ai_summary_before =
        ai::usage::summary(&pool, tenant_id, Some(aggregate_from), Some(aggregate_to))
            .await
            .unwrap();
    let analytics_tokens_before =
        analytics::queries::token_totals(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap();
    let billing_tokens_before =
        billing::queries::token_usage(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap();
    let billing_conversations_before =
        billing::queries::conversation_usage(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap();
    let platform_usage_before =
        platform::queries::ai_usage_totals(&pool, aggregate_from, aggregate_to)
            .await
            .unwrap();
    let platform_provider_before =
        platform::queries::provider_metrics(&pool, aggregate_from, aggregate_to)
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.provider,
                    row.total,
                    row.successes,
                    row.failures,
                    row.input_tokens,
                    row.output_tokens,
                    row.p50_latency_ms,
                    row.p95_latency_ms,
                )
            })
            .collect::<Vec<_>>();
    let sla_today = Utc::now().date_naive();
    let sla_before = escalations::sla::breach_rate_periods(
        &pool,
        tenant_id,
        sla_today - chrono::Duration::days(100),
        sla_today,
    )
    .await
    .unwrap();
    let mut scan = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let (candidate_records, _candidate_cursor) = ai::retention::retention_candidates(
        scan.conn(),
        tenant_id,
        Utc::now() - chrono::Duration::days(30),
        None,
    )
    .await
    .unwrap();
    assert!(
        candidate_records.len() >= 7,
        "expected linked, unattributed, held, and active AI candidates, got {candidate_records:?}"
    );
    scan.rollback().await.unwrap();
    for _ in 0..2 {
        assert!(
            retention::infrastructure::worker::process_one_for_tenant_with_storage(
                &pool,
                Some(tenant_id),
                &server::retention_ports::NotificationPort,
                &storage::InMemoryStorage::default(),
            )
            .await
            .unwrap()
        );
    }
    let runs: Vec<(String, i32, i32, i32, i32)> = sqlx::query_as(
        "SELECT status,scanned,anonymized,skipped,failed FROM retention_batch_outcomes
         WHERE tenant_id=$1 AND category='ai_logs' ORDER BY started_at",
    )
    .bind(tenant_id)
    .fetch_all(&owner)
    .await
    .unwrap();
    assert_eq!(
        runs.first().map(|row| (row.1, row.2, row.3, row.4)),
        Some((7, 2, 5, 0))
    );
    let (request_id, request_content, response_content, tokens, usage_marker): AiUsageRetentionRow =
        sqlx::query_as(
            "SELECT request_id,request_content,response_content,input_tokens,content_expired_at
         FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant_id)
        .bind(usage)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert!(
        request_id.is_none() && request_content.is_none() && response_content.is_none(),
        "AI row content was not cleared: request_id={request_id:?}, request_content={request_content:?}, response_content={response_content:?}, marker={usage_marker:?}"
    );
    assert_eq!(tokens, 17);
    assert!(usage_marker.is_some());
    let preserved_usage_after: PreservedAiUsageFields = sqlx::query_as(
        "SELECT provider,model,input_tokens,output_tokens,status,streamed,latency_ms,created_at
         FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(usage)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(preserved_usage_before, preserved_usage_after);
    let unattributed_preserved: bool = sqlx::query_scalar(
        "SELECT request_id='unattributed-correlation'
                AND request_content->>'prompt'='unattributed'
                AND response_content='unattributed response' AND content_expired_at IS NULL
         FROM ai_usage_records WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(unattributed_usage)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        unattributed_preserved,
        "unattributed AI content must remain because no conversation or hold can be proven"
    );
    let held_rounds_preserved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ai_usage_records WHERE tenant_id=$1 AND id=ANY($2)
           AND request_id LIKE 'held-round-%' AND request_content->>'prompt'='held round'
           AND response_content='held response' AND content_expired_at IS NULL",
    )
    .bind(tenant_id)
    .bind(&held_usage_ids)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        held_rounds_preserved, 2,
        "every call in a held multi-call generation stays intact"
    );
    let (generation_request, generation_marker): (Option<String>, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            "SELECT request_id,content_expired_at FROM ai_generations WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant_id)
        .bind(generation)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert!(generation_request.is_none() && generation_marker.is_some());
    let preserved_generation_after: PreservedAiGenerationFields = sqlx::query_as(
        "SELECT usage_record_id,provider,model,outcome,latency_ms,created_at
         FROM ai_generations WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(generation)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(preserved_generation_before, preserved_generation_after);
    let active_request: Option<String> =
        sqlx::query_scalar("SELECT request_id FROM ai_generations WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(active_generation)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(active_request.as_deref(), Some("active-correlation"));
    let held_request: Option<String> =
        sqlx::query_scalar("SELECT request_id FROM ai_generations WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(held_generation)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(held_request.as_deref(), Some("held-correlation"));
    let customer_held_request: Option<String> =
        sqlx::query_scalar("SELECT request_id FROM ai_generations WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(customer_held_generation)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(
        customer_held_request.as_deref(),
        Some("customer-held-correlation")
    );
    let after: (i64, i64) = sqlx::query_as(
        "SELECT sum(input_tokens)::bigint,sum(output_tokens)::bigint FROM ai_usage_records WHERE tenant_id=$1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(before, after);
    let ai_summary_after =
        ai::usage::summary(&pool, tenant_id, Some(aggregate_from), Some(aggregate_to))
            .await
            .unwrap();
    assert_eq!(
        (
            ai_summary_before.calls,
            ai_summary_before.input_tokens,
            ai_summary_before.output_tokens,
            ai_summary_before.unreported_calls,
        ),
        (
            ai_summary_after.calls,
            ai_summary_after.input_tokens,
            ai_summary_after.output_tokens,
            ai_summary_after.unreported_calls,
        )
    );
    assert_eq!(
        analytics_tokens_before,
        analytics::queries::token_totals(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap()
    );
    assert_eq!(
        billing_tokens_before,
        billing::queries::token_usage(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap()
    );
    assert_eq!(
        billing_conversations_before,
        billing::queries::conversation_usage(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap()
    );
    assert_eq!(
        platform_usage_before,
        platform::queries::ai_usage_totals(&pool, aggregate_from, aggregate_to)
            .await
            .unwrap()
    );
    let platform_provider_after =
        platform::queries::provider_metrics(&pool, aggregate_from, aggregate_to)
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.provider,
                    row.total,
                    row.successes,
                    row.failures,
                    row.input_tokens,
                    row.output_tokens,
                    row.p50_latency_ms,
                    row.p95_latency_ms,
                )
            })
            .collect::<Vec<_>>();
    assert_eq!(platform_provider_before, platform_provider_after);
    let sla_after = escalations::sla::breach_rate_periods(
        &pool,
        tenant_id,
        sla_today - chrono::Duration::days(100),
        sla_today,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            sla_before.total.first_response.handoffs,
            sla_before.total.first_response.breaches,
            sla_before.total.resolution.handoffs,
            sla_before.total.resolution.breaches,
        ),
        (
            sla_after.total.first_response.handoffs,
            sla_after.total.first_response.breaches,
            sla_after.total.resolution.handoffs,
            sla_after.total.resolution.breaches,
        )
    );
}

#[tokio::test]
async fn ai_log_cutoff_excludes_a_row_at_the_exact_boundary() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-ai-boundary").await;
    let (other_tenant, _, _) = tenant(&pool, "retention-ai-wrong-tenant").await;
    let owner = db::testing::seed_pool();
    let cutoff: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT now()-interval '30 days'")
        .fetch_one(&owner)
        .await
        .unwrap();
    let boundary: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id,provider,model,status,streamed,latency_ms,created_at)
         VALUES ($1,'openai','gpt-test','success',false,1,$2) RETURNING id",
    )
    .bind(tenant_id)
    .bind(cutoff)
    .fetch_one(&owner)
    .await
    .unwrap();
    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let (candidates, _) = ai::retention::retention_candidates(work.conn(), tenant_id, cutoff, None)
        .await
        .unwrap();
    assert!(candidates.iter().all(|candidate| candidate.id != boundary));
    work.rollback().await.unwrap();
    let mut wrong_tenant = db::UnitOfWork::begin_for_tenant(&pool, other_tenant)
        .await
        .unwrap();
    let (candidates, _) =
        ai::retention::retention_candidates(wrong_tenant.conn(), other_tenant, cutoff, None)
            .await
            .unwrap();
    assert!(candidates.iter().all(|candidate| candidate.id != boundary));
    wrong_tenant.rollback().await.unwrap();
}

#[tokio::test]
async fn inactive_customer_retention_uses_customer_message_activity_and_all_guards() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, membership) = tenant(&pool, "retention-inactive-customers").await;
    let owner = db::testing::seed_pool();
    let eligible: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id,display_name,email,phone,created_at)
         VALUES ($1,'stale profile','stale@example.test','555',now()-interval '60 days') RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let identifier: Uuid = sqlx::query_scalar(
        "INSERT INTO customer_channel_identifiers (tenant_id,customer_id,channel,identifier)
         VALUES ($1,$2,'telegram','stale-id') RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    let recent = seed_customer(tenant_id, "recent activity").await;
    sqlx::query(
        "UPDATE customers SET created_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(recent)
    .execute(&owner)
    .await
    .unwrap();
    let recent_conversation = seed_conversation(tenant_id, recent, "closed", true).await;
    let recent_message: Uuid = sqlx::query_scalar(
        "INSERT INTO messages (tenant_id,conversation_id,kind,body,created_at)
         VALUES ($1,$2,'customer','new activity',now()-interval '10 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(recent_conversation)
    .fetch_one(&owner)
    .await
    .unwrap();
    let active = seed_customer(tenant_id, "active conversation").await;
    sqlx::query(
        "UPDATE customers SET created_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(active)
    .execute(&owner)
    .await
    .unwrap();
    seed_conversation(tenant_id, active, "pending", false).await;
    let held = seed_customer(tenant_id, "held conversation").await;
    sqlx::query(
        "UPDATE customers SET created_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(held)
    .execute(&owner)
    .await
    .unwrap();
    let erasure_pending = seed_customer(tenant_id, "erasure pending").await;
    sqlx::query(
        "UPDATE customers SET created_at=now()-interval '60 days',erasure_pending_at=now()
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(erasure_pending)
    .execute(&owner)
    .await
    .unwrap();
    let held_conversation = seed_conversation(tenant_id, held, "closed", true).await;
    sqlx::query(
        "UPDATE conversations SET legal_hold_at=now(),legal_hold_by_membership_id=$3,
             legal_hold_reason='retention test' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(held_conversation)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days)
         VALUES ($1,'inactive_customers',true,30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    let mut filter_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let filtered = conversations::retention::inactive_customer_candidates(
        filter_work.conn(),
        tenant_id,
        &[eligible, recent, active, held],
        Utc::now() - chrono::Duration::days(30),
    )
    .await
    .unwrap();
    assert_eq!(filtered, vec![eligible]);
    filter_work.rollback().await.unwrap();
    let aggregate_from = Utc::now() - chrono::Duration::days(100);
    let aggregate_to = Utc::now() + chrono::Duration::days(1);
    let conversation_counts_before = analytics::queries::conversation_counts(
        &pool,
        tenant_id,
        aggregate_from,
        aggregate_to,
        None,
    )
    .await
    .unwrap();
    let billing_conversations_before =
        billing::queries::conversation_usage(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap();
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let (name, email, phone, metadata, marker): (
        String,
        Option<String>,
        Option<String>,
        serde_json::Value,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        "SELECT display_name,email,phone,metadata,retention_anonymized_at FROM customers
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(name, "[retained customer]");
    assert!(
        email.is_none()
            && phone.is_none()
            && metadata.as_object().is_some_and(serde_json::Map::is_empty)
    );
    assert!(marker.is_some());
    let identifiers_left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM customer_channel_identifiers WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(identifier)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(identifiers_left, 0);
    sqlx::query(
        "UPDATE customers SET display_name='returning customer' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    let rearmed: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT retention_anonymized_at FROM customers WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        rearmed.is_none(),
        "profile update must re-arm inactivity retention"
    );
    let mut rearm_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    assert!(!conversations::retention::customer_retention_eligibility(
        rearm_work.conn(),
        tenant_id,
        eligible,
        Utc::now() - chrono::Duration::days(30),
    )
    .await
    .unwrap());
    rearm_work.rollback().await.unwrap();
    sqlx::query("UPDATE customers SET retention_anonymized_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(eligible)
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO customer_channel_identifiers (tenant_id,customer_id,channel,identifier)
         VALUES ($1,$2,'telegram','returning-id')",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    let (identifier_marker, activity_at): (
        Option<chrono::DateTime<Utc>>,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        "SELECT retention_anonymized_at,retention_activity_at FROM customers
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(identifier_marker.is_none() && activity_at.is_some());
    for protected in [recent, active, held, erasure_pending] {
        let (name, marker): (String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
            "SELECT display_name,retention_anonymized_at FROM customers WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant_id)
        .bind(protected)
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_ne!(name, "[retained customer]");
        assert!(marker.is_none());
    }
    let still_customer_message: String =
        sqlx::query_scalar("SELECT body FROM messages WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(recent_message)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(still_customer_message, "new activity");
    assert_eq!(
        conversation_counts_before,
        analytics::queries::conversation_counts(
            &pool,
            tenant_id,
            aggregate_from,
            aggregate_to,
            None,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        billing_conversations_before,
        billing::queries::conversation_usage(&pool, tenant_id, aggregate_from, aggregate_to)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn inactive_customer_cutoff_is_strict_and_wrong_tenant_stays_ineligible() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-inactive-boundary").await;
    let (other_tenant, _, _) = tenant(&pool, "retention-inactive-wrong-tenant").await;
    let cutoff: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT now()-interval '30 days'")
        .fetch_one(&db::testing::seed_pool())
        .await
        .unwrap();
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (tenant_id,display_name,created_at)
         VALUES ($1,'exact boundary',$2) RETURNING id",
    )
    .bind(tenant_id)
    .bind(cutoff)
    .fetch_one(&db::testing::seed_pool())
    .await
    .unwrap();
    let mut work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    assert!(!conversations::retention::customer_retention_eligibility(
        work.conn(),
        tenant_id,
        customer,
        cutoff
    )
    .await
    .unwrap());
    work.rollback().await.unwrap();
    let mut wrong_tenant = db::UnitOfWork::begin_for_tenant(&pool, other_tenant)
        .await
        .unwrap();
    assert!(!conversations::retention::customer_retention_eligibility(
        wrong_tenant.conn(),
        other_tenant,
        customer,
        cutoff
    )
    .await
    .unwrap());
    wrong_tenant.rollback().await.unwrap();
}

#[tokio::test]
async fn erasure_pending_customer_wins_serialization_against_retention() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-erasure-serialization").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "erasure wins").await;
    sqlx::query(
        "UPDATE customers SET created_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customer)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days)
         VALUES ($1,'inactive_customers',true,30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    let mut erasure = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    assert!(
        customers::retention::lock_for_retention(erasure.conn(), tenant_id, customer)
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query("UPDATE customers SET erasure_pending_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(customer)
        .execute(erasure.conn())
        .await
        .unwrap();

    let worker_pool = pool.clone();
    let mut worker = tokio::spawn(async move {
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &worker_pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut worker)
            .await
            .is_err(),
        "retention should wait for the customer owner lock"
    );
    erasure.commit().await.unwrap();
    assert!(worker.await.unwrap().unwrap());
    let (name, marker, pending): (String, Option<chrono::DateTime<Utc>>, bool) = sqlx::query_as(
        "SELECT display_name,retention_anonymized_at,erasure_pending_at IS NOT NULL
         FROM customers WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customer)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(name, "erasure wins");
    assert!(marker.is_none() && pending);
}

#[tokio::test]
async fn worker_scrubs_only_eligible_content_and_preserves_analytics_and_attachments() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _actor, membership) = tenant(&pool, "retention-worker").await;
    let owner = db::testing::seed_pool();
    let eligible_customer = seed_customer(tenant_id, "eligible customer").await;
    let eligible = seed_conversation(tenant_id, eligible_customer, "resolved", true).await;
    let direct_closed_customer = seed_customer(tenant_id, "directly closed customer").await;
    let direct_closed: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status, last_activity_at)
         VALUES ($1, $2, 'web_chat', 'closed', now() - interval '60 days') RETURNING id",
    )
    .bind(tenant_id)
    .bind(direct_closed_customer)
    .fetch_one(&owner)
    .await
    .unwrap();
    let direct_closed_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT closed_at FROM conversations WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(direct_closed)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert!(
        direct_closed_at.is_some(),
        "direct closed inserts need an anchor"
    );
    let open_customer = seed_customer(tenant_id, "open customer").await;
    let open = seed_conversation(tenant_id, open_customer, "open", true).await;
    let pending_customer = seed_customer(tenant_id, "pending customer").await;
    let pending = seed_conversation(tenant_id, pending_customer, "pending", true).await;
    let recent_customer = seed_customer(tenant_id, "recent customer").await;
    let recent = seed_conversation(tenant_id, recent_customer, "closed", false).await;
    let held_customer = seed_customer(tenant_id, "held customer").await;
    let held = seed_conversation(tenant_id, held_customer, "closed", true).await;
    sqlx::query(
        "UPDATE conversations SET legal_hold_at = now(), legal_hold_by_membership_id = $3
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(held)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    let already_processed_customer = seed_customer(tenant_id, "processed customer").await;
    let processed =
        seed_conversation(tenant_id, already_processed_customer, "resolved", true).await;
    sqlx::query(
        "UPDATE conversations SET content_expired_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(processed)
    .execute(&owner)
    .await
    .unwrap();

    let message = seed_message(tenant_id, eligible, "resolved", "private message").await;
    sqlx::query(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body, sender_membership_id)
         VALUES ($1, $2, 'reply', 'private staff reply', $3)",
    )
    .bind(tenant_id)
    .bind(eligible)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    let late_feedback_customer = seed_customer(tenant_id, "late feedback customer").await;
    let late_feedback_conversation =
        seed_conversation(tenant_id, late_feedback_customer, "closed", true).await;
    let usage_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_usage_records
            (tenant_id, provider, model, input_tokens, output_tokens, status, streamed, latency_ms,
             request_id, request_content, response_content)
         VALUES ($1, 'openai', 'test-model', 17, 9, 'success', false, 25,
            'private-request-id', '{\"prompt\":\"private customer text\"}', 'private answer')
         RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let generation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id, conversation_id, trigger_message_id, usage_record_id, outcome, latency_ms, request_id)
         VALUES ($1, $2, $3, $4, 'success', 25, 'private-generation-request') RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible)
    .bind(message)
    .bind(usage_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let escalation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO escalations (tenant_id, conversation_id, reason, status)
         VALUES ($1, $2, 'private escalation reason', 'queued') RETURNING id",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO notifications
            (tenant_id, recipient_membership_id, kind, title, body, subject_type, subject_id, dedupe_key)
         VALUES ($1, $2, 'escalation.new', 'private escalation title', 'private escalation body',
            'escalation', $3, 'private-escalation-dedupe')",
    )
    .bind(tenant_id)
    .bind(membership)
    .bind(escalation_id)
    .execute(&owner)
    .await
    .unwrap();
    let notification_event = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at)
         VALUES ($1, 'notification', $2, $3, 'notification.requested', '{\"body\":\"private escalation body\"}', now())",
    )
    .bind(notification_event)
    .bind(escalation_id.to_string())
    .bind(tenant_id.to_string())
    .execute(&owner)
    .await
    .unwrap();
    let pending_event = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO outbox_events (id, aggregate_type, aggregate_id, tenant_id, event_type, payload, created_at)
         VALUES ($1, 'message', $2, $3, 'conversation.customer_message', '{\"body\":\"secret\"}', now())",
    )
    .bind(pending_event)
    .bind(message.to_string())
    .bind(tenant_id.to_string())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO message_citations (tenant_id, message_id, knowledge_item_id, item_title, passage_text, relevance_score, ordinal)
         VALUES ($1, $2, $3, 'private title', 'private passage', 0.9, 0)",
    )
    .bind(tenant_id)
    .bind(message)
    .bind(Uuid::now_v7())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO conversation_feedback (tenant_id, conversation_id, channel, rating, comment)
         VALUES ($1, $2, 'web_chat', 5, 'private feedback')",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO whatsapp_message_meta (tenant_id, message_id, conversation_id, direction, wamid, failure_reason)
         VALUES ($1, $2, $3, 'inbound', 'private-provider-id', 'private failure')",
    )
    .bind(tenant_id)
    .bind(message)
    .bind(eligible)
    .execute(&owner)
    .await
    .unwrap();
    let attachment_id = Uuid::now_v7();
    let attachment_key = format!("whatsapp-media/{tenant_id}/{attachment_id}");
    sqlx::query(
        "INSERT INTO message_attachments (id, tenant_id, message_id, kind, status, storage_key, mime_type, file_name)
         VALUES ($1, $2, $3, 'document', 'stored', $4, 'text/plain', 'private-name.txt')",
    )
    .bind(attachment_id)
    .bind(tenant_id)
    .bind(message)
    .bind(&attachment_key)
    .execute(&owner)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    let from = Utc::now() - chrono::Duration::days(1);
    let to = Utc::now() + chrono::Duration::days(1);
    let today = Utc::now().date_naive();
    let aggregate_snapshot = || async {
        let counts = analytics::queries::conversation_counts(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let first =
            analytics::queries::avg_first_response_seconds(&pool, tenant_id, from, to, None)
                .await
                .unwrap();
        let response = analytics::queries::avg_response_seconds(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let satisfaction = analytics::queries::satisfaction(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let tokens = analytics::queries::token_totals(&pool, tenant_id, from, to)
            .await
            .unwrap();
        let channels = analytics::queries::channel_breakdown(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
        let web_tokens =
            analytics::queries::token_totals_for_channel(&pool, tenant_id, from, to, "web_chat")
                .await
                .unwrap();
        let series =
            analytics::queries::daily_series(&pool, tenant_id, today, today, from, to, None)
                .await
                .unwrap();
        let sla = escalations::sla::breach_rate_periods(&pool, tenant_id, today, today)
            .await
            .unwrap();
        let billing_conversations =
            billing::queries::conversation_usage(&pool, tenant_id, from, to)
                .await
                .unwrap();
        let billing_tokens = billing::queries::token_usage(&pool, tenant_id, from, to)
            .await
            .unwrap();
        format!("{counts:?}|{first:?}|{response:?}|{satisfaction:?}|{tokens:?}|{channels:?}|{web_tokens:?}|{series:?}|{sla:?}|{billing_conversations:?}|{billing_tokens:?}")
    };
    let before = aggregate_snapshot().await;
    let first_response_before =
        analytics::queries::avg_first_response_seconds(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
    let response_before =
        analytics::queries::avg_response_seconds(&pool, tenant_id, from, to, None)
            .await
            .unwrap();
    assert!(first_response_before.is_some());
    assert!(response_before.is_some());
    let notification_scrubber = server::retention_ports::NotificationPort;
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notification_scrubber,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let after = aggregate_snapshot().await;
    assert_eq!(
        before, after,
        "conversation content retention must preserve aggregate analytics"
    );

    let late_feedback = feedback::queries::insert_feedback(
        &pool,
        tenant_id,
        late_feedback_conversation,
        Some(Uuid::now_v7()),
        "web_chat",
        None,
        None,
        5,
        Some("late customer comment"),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(late_feedback.comment.is_none());
    assert!(late_feedback.widget_session_id.is_none());

    let late_notification = notifications::emit::NotificationRequest {
        tenant_id,
        kind: notifications::model::NotificationKind::AiResponseFailed,
        subject_type: notifications::model::SubjectType::Conversation,
        subject_id: eligible,
        actor_membership_id: None,
        target_membership_id: None,
        dedupe_key: format!("late-after-retention-{}", Uuid::now_v7()),
        title: "Copied private customer text".into(),
        body: Some("Copied private customer details".into()),
    };
    let inserted_late = notifications::queries::fan_out(&pool, &late_notification, &[membership])
        .await
        .unwrap();
    let late_notification_text: (String, Option<String>) =
        sqlx::query_as("SELECT title, body FROM notifications WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(inserted_late[0].0)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(late_notification_text.0, "Conversation update");
    assert!(late_notification_text.1.is_none());

    let message_body: String =
        sqlx::query_scalar("SELECT body FROM messages WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(message)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(message_body, "[retained content expired]");
    let (usage_request_id, request_content, response_content, input_tokens, output_tokens):
        UsageScrubRow = sqlx::query_as(
        "SELECT request_id, request_content, response_content, input_tokens, output_tokens
         FROM ai_usage_records WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(usage_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(usage_request_id.is_none() && request_content.is_none() && response_content.is_none());
    assert_eq!((input_tokens, output_tokens), (Some(17), Some(9)));
    let generation_request_id: Option<String> = sqlx::query_scalar(
        "SELECT request_id FROM ai_generations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(generation_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(generation_request_id.is_none());
    let (event_type, dead_lettered_at, event_payload): (
        String,
        Option<chrono::DateTime<Utc>>,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT event_type, dead_lettered_at, payload FROM outbox_events WHERE id = $1",
    )
    .bind(pending_event)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(event_type, "retention.expired");
    assert!(
        dead_lettered_at.is_none(),
        "retention must not create false dead letters"
    );
    assert_eq!(event_payload, serde_json::json!({}));
    let (notification_title, notification_body, notification_dedupe): (
        String,
        Option<String>,
        String,
    ) = sqlx::query_as(
        "SELECT title, body, dedupe_key FROM notifications WHERE tenant_id = $1 AND subject_id = $2",
    )
    .bind(tenant_id)
    .bind(escalation_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(notification_title, "Conversation update");
    assert!(notification_body.is_none());
    assert!(notification_dedupe.starts_with("retention-expired-"));
    let (notification_event_type, notification_event_dead_letter): (
        String,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as("SELECT event_type, dead_lettered_at FROM outbox_events WHERE id = $1")
        .bind(notification_event)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(notification_event_type, "retention.expired");
    assert!(notification_event_dead_letter.is_none());
    let citation_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM message_citations WHERE tenant_id = $1 AND message_id = $2",
    )
    .bind(tenant_id)
    .bind(message)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(citation_count, 0);
    let (marker, status): (Option<chrono::DateTime<Utc>>, String) = sqlx::query_as(
        "SELECT content_expired_at, status FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(marker.is_some());
    assert_eq!(status, "resolved");
    let feedback_comment: Option<String> = sqlx::query_scalar(
        "SELECT comment FROM conversation_feedback WHERE tenant_id = $1 AND conversation_id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(feedback_comment.is_none());
    let (wamid, failure): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT wamid, failure_reason FROM whatsapp_message_meta WHERE tenant_id = $1 AND message_id = $2",
    ).bind(tenant_id).bind(message).fetch_one(&owner).await.unwrap();
    assert!(wamid.is_none() && failure.is_none());
    let (storage_key, file_name): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT storage_key, file_name FROM message_attachments WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(storage_key.as_deref(), Some(attachment_key.as_str()));
    assert_eq!(file_name.as_deref(), Some("private-name.txt"));
    for (conversation, expected) in [
        (open, "open"),
        (pending, "pending"),
        (recent, "closed"),
        (held, "closed"),
        (processed, "resolved"),
    ] {
        let (status, marker): (String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
            "SELECT status, content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(conversation)
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(status, expected);
        if conversation == processed {
            assert!(marker.is_some());
        } else {
            assert!(marker.is_none());
        }
    }
    assert!(
        !retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notification_scrubber,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let repeat_marker: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        repeat_marker, marker,
        "a second batch must not reprocess content"
    );
    let outcome_count: i64 = sqlx::query_scalar("SELECT count(*) FROM retention_batch_outcomes WHERE tenant_id = $1 AND status = 'completed'")
        .bind(tenant_id).fetch_one(&owner).await.unwrap();
    assert_eq!(outcome_count, 1);
    let run_page = retention::application::policy::list_runs(&pool, tenant_id, None, 20)
        .await
        .unwrap();
    assert_eq!(run_page.items.len(), 1);

    let activity_before_append: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT last_activity_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    let mut tenant_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO messages (tenant_id, conversation_id, kind, body)
         VALUES ($1, $2, 'customer', 'late message refreshes retention age')",
    )
    .bind(tenant_id)
    .bind(eligible)
    .execute(tenant_work.conn())
    .await
    .expect("tenant-scoped message insert and trigger update should pass RLS");
    tenant_work.commit().await.unwrap();
    let (refreshed_marker, refreshed_activity): (
        Option<chrono::DateTime<Utc>>,
        chrono::DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT content_expired_at, last_activity_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(refreshed_marker.is_none());
    assert!(refreshed_activity > activity_before_append);
    assert!(refreshed_activity > Utc::now() - chrono::Duration::minutes(1));

    sqlx::query("UPDATE conversations SET status = 'open' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(eligible)
        .execute(&owner)
        .await
        .unwrap();
    let (reopened_marker, closed_at, activity): (
        Option<chrono::DateTime<Utc>>,
        Option<chrono::DateTime<Utc>>,
        chrono::DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT content_expired_at, closed_at, last_activity_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(reopened_marker.is_none() && closed_at.is_none());
    assert!(activity > Utc::now() - chrono::Duration::minutes(1));

    let (other_tenant, _, _) = tenant(&pool, "retention-other").await;
    let mut other = db::UnitOfWork::begin_for_tenant(&pool, other_tenant)
        .await
        .unwrap();
    let invisible: i64 =
        sqlx::query_scalar("SELECT count(*) FROM retention_batch_outcomes WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(other.conn())
            .await
            .unwrap();
    assert_eq!(invisible, 0);
    let invisible_policy: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tenant_retention_policies WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(other.conn())
            .await
            .unwrap();
    assert_eq!(invisible_policy, 0);
}

#[tokio::test]
async fn attachment_worker_activates_due_policy_and_audits_without_policy_read() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-attachment-activation").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "activation customer").await;
    let conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    let attachment_id = Uuid::now_v7();
    let key = format!("whatsapp-media/{tenant_id}/{attachment_id}");
    seed_stored_attachment(tenant_id, conversation, attachment_id, Some(key.clone())).await;
    sqlx::query(
        "UPDATE conversations SET closed_at=now()-interval '60 days',
         last_activity_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(conversation)
    .execute(&owner)
    .await
    .unwrap();
    let change_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO tenant_retention_policies
            (tenant_id,category,enabled,period_days,pending_enabled,pending_period_days,
             pending_change_id,pending_effective_at,next_run_at)
         VALUES ($1,'attachments',false,NULL,true,30,$2,now()-interval '1 second',now())",
    )
    .bind(tenant_id)
    .bind(change_id)
    .execute(&owner)
    .await
    .unwrap();
    let storage = AttachmentStorage {
        inner: storage::InMemoryStorage::default(),
        fail_once: AtomicBool::new(false),
        timeout_once: AtomicBool::new(false),
        reopen_on_delete: None,
    };
    storage
        .inner
        .put(&key, "text/plain", b"scheduled media".to_vec())
        .await
        .unwrap();

    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage,
        )
        .await
        .unwrap()
    );
    let activated: (bool, Option<i32>, Option<Uuid>) = sqlx::query_as(
        "SELECT enabled,period_days,pending_change_id FROM tenant_retention_policies
         WHERE tenant_id=$1 AND category='attachments'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(activated, (true, Some(30), None));
    let activation_audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE tenant_id=$1
         AND action='tenant.retention_change_activated'
         AND details->>'change_id'=$2",
    )
    .bind(tenant_id)
    .bind(change_id.to_string())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(activation_audits, 1);
    assert!(matches!(
        storage.inner.get(&key).await,
        Err(storage::StorageError::NotFound)
    ));
}

#[tokio::test]
async fn attachment_retention_deletes_objects_before_locators_and_retries_safely() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, actor, membership) = tenant(&pool, "retention-attachments").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "attachment customer").await;
    let conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days,next_run_at)
         VALUES ($1,'attachments',true,30,now())",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    let storage = AttachmentStorage {
        inner: storage::InMemoryStorage::default(),
        fail_once: AtomicBool::new(true),
        timeout_once: AtomicBool::new(false),
        reopen_on_delete: None,
    };
    let mut foreign_key = None;
    let mut foreign_id = None;
    for index in 0..4 {
        let id = Uuid::now_v7();
        let key = if index == 3 {
            format!("whatsapp-media/{}/{}", Uuid::now_v7(), id)
        } else {
            format!("whatsapp-media/{tenant_id}/{id}")
        };
        let attachment =
            seed_stored_attachment(tenant_id, conversation, id, Some(key.clone())).await;
        if index == 3 {
            foreign_key = Some(key.clone());
            foreign_id = Some(id);
        }
        assert_eq!(id, attachment);
        if index != 2 {
            storage
                .inner
                .put(&key, "text/plain", b"private bytes".to_vec())
                .await
                .unwrap();
        }
    }
    let held_customer = seed_customer(tenant_id, "held attachment customer").await;
    let held_conversation = seed_conversation(tenant_id, held_customer, "closed", true).await;
    let held_id = Uuid::now_v7();
    let held_key = format!("whatsapp-media/{tenant_id}/{held_id}");
    seed_stored_attachment(
        tenant_id,
        held_conversation,
        held_id,
        Some(held_key.clone()),
    )
    .await;
    sqlx::query("UPDATE customers SET legal_hold_at=now(),legal_hold_by_membership_id=$3 WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id).bind(held_customer).bind(membership)
        .execute(&owner)
        .await
        .unwrap();
    storage
        .inner
        .put(&held_key, "text/plain", b"held bytes".to_vec())
        .await
        .unwrap();
    let reopened_customer = seed_customer(tenant_id, "reopened attachment customer").await;
    let reopened_conversation =
        seed_conversation(tenant_id, reopened_customer, "closed", true).await;
    let reopened_id = Uuid::now_v7();
    let reopened_key = format!("whatsapp-media/{tenant_id}/{reopened_id}");
    seed_stored_attachment(
        tenant_id,
        reopened_conversation,
        reopened_id,
        Some(reopened_key.clone()),
    )
    .await;
    sqlx::query("UPDATE message_attachments SET retention_delete_intent_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id).bind(reopened_id).execute(&owner).await.unwrap();
    sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(reopened_conversation)
        .execute(&owner)
        .await
        .unwrap();
    storage
        .inner
        .put(&reopened_key, "text/plain", b"reopened bytes".to_vec())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at=now()-interval '60 days',last_activity_at=now()-interval '60 days'
         WHERE tenant_id=$1 AND status='closed'",
    ).bind(tenant_id).execute(&owner).await.unwrap();
    let mut candidate_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let candidate_page = conversations::retention::attachment_candidates(
        candidate_work.conn(),
        tenant_id,
        Utc::now() - chrono::Duration::days(30),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        candidate_page.scanned, 5,
        "expected all five attachments to be eligible candidates"
    );
    candidate_work.rollback().await.unwrap();
    let notifications = server::retention_ports::NotificationPort;
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notifications,
            &storage,
        )
        .await
        .unwrap()
    );
    let remaining: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM message_attachments WHERE tenant_id=$1 ORDER BY id")
            .bind(tenant_id)
            .fetch_all(&owner)
            .await
            .unwrap();
    let first_outcome: (i32, i32, i32, i32) = sqlx::query_as(
        "SELECT scanned,deleted,skipped,failed FROM retention_batch_outcomes
         WHERE tenant_id=$1 AND category='attachments' ORDER BY started_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        remaining.len(),
        4,
        "two failed items, one held attachment, and one reopened attachment remain; outcome={first_outcome:?}"
    );
    let reopened_intent: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT retention_delete_intent_at FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(reopened_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        reopened_intent.is_none(),
        "reopen cancels an intent before object deletion"
    );
    let failure_count: i32 = sqlx::query_scalar(
        "SELECT failed FROM retention_batch_outcomes WHERE tenant_id=$1 AND category='attachments' ORDER BY started_at DESC LIMIT 1",
    ).bind(tenant_id).fetch_one(&owner).await.unwrap();
    assert_eq!(failure_count, 2);
    let foreign_key = foreign_key.unwrap();
    let foreign_id = foreign_id.unwrap();
    assert!(
        storage.inner.get(&foreign_key).await.is_ok(),
        "unverifiable foreign object must remain"
    );
    let foreign_retry: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT retention_delete_next_attempt_at FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    ).bind(tenant_id).bind(foreign_id).fetch_one(&owner).await.unwrap();
    assert!(foreign_retry >= Utc::now() + chrono::Duration::hours(23));
    let pending_intents: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM message_attachments WHERE tenant_id=$1 AND retention_delete_intent_at IS NOT NULL",
    ).bind(tenant_id).fetch_all(&owner).await.unwrap();
    assert_eq!(pending_intents.len(), 2);
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_next_attempt_at=now(),
             retention_delete_lease_until=CASE WHEN retention_delete_lease_token IS NULL
               THEN NULL ELSE now()-interval '1 second' END
         WHERE tenant_id=$1 AND id=ANY($2)",
    )
    .bind(tenant_id)
    .bind(&pending_intents)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE tenant_retention_policies SET next_run_at=now() WHERE tenant_id=$1 AND category='attachments'")
        .bind(tenant_id).execute(&owner).await.unwrap();
    // Correct the malformed locator; the foreign object remains untouched and missing keys are safe.
    for id in &pending_intents {
        let expected = format!("whatsapp-media/{tenant_id}/{id}");
        sqlx::query("UPDATE message_attachments SET storage_key=$3 WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(id)
            .bind(expected)
            .execute(&owner)
            .await
            .unwrap();
    }
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notifications,
            &storage,
        )
        .await
        .unwrap()
    );
    let remaining_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM message_attachments WHERE tenant_id=$1")
            .bind(tenant_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(
        remaining_count, 2,
        "held and reopened attachments and objects are preserved"
    );
    assert!(storage.inner.get(&held_key).await.is_ok());
    assert!(storage.inner.get(&reopened_key).await.is_ok());
    let intent_id = Uuid::now_v7();
    let intent_key = format!("whatsapp-media/{tenant_id}/{intent_id}");
    seed_stored_attachment(tenant_id, conversation, intent_id, Some(intent_key.clone())).await;
    let intent_token = Uuid::now_v7();
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=now(),
            retention_delete_lease_token=$3,retention_delete_lease_until=now()+interval '5 minutes'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(intent_id)
    .bind(intent_token)
    .execute(&owner)
    .await
    .unwrap();
    let mut hold_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    let hold = customers::customer_privacy::set_legal_hold(
        hold_work.conn(),
        tenant_id,
        customer,
        actor,
        true,
        None,
    )
    .await;
    assert!(hold
        .unwrap_err()
        .to_string()
        .contains("attachment_deletion_in_progress"));
    drop(hold_work);
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_lease_until=now()-interval '1 second'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(intent_id)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE tenant_retention_policies SET enabled=false,period_days=NULL,next_run_at=now()
         WHERE tenant_id=$1 AND category='attachments'",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    // A committed intent is completed even after the category has been disabled.
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notifications,
            &storage,
        )
        .await
        .unwrap()
    );
    let intent_remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM message_attachments WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(intent_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(intent_remaining, 0);
    assert!(matches!(
        storage.inner.get(&intent_key).await,
        Err(storage::StorageError::NotFound)
    ));
    assert!(
        !retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notifications,
            &storage,
        )
        .await
        .unwrap(),
        "completed attachments are not selected again"
    );
}

#[tokio::test]
async fn unknown_delete_after_reopen_keeps_hold_fence_until_lease_expiry() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, membership) = tenant(&pool, "retention-unknown-reopen").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "unknown delete customer").await;
    let conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days,next_run_at)
         VALUES ($1,'attachments',true,30,now())",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    let attachment_id = Uuid::now_v7();
    let key = format!("whatsapp-media/{tenant_id}/{attachment_id}");
    seed_stored_attachment(tenant_id, conversation, attachment_id, Some(key.clone())).await;
    sqlx::query(
        "UPDATE conversations SET closed_at=now()-interval '60 days',
         last_activity_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(conversation)
    .execute(&owner)
    .await
    .unwrap();
    let storage = AttachmentStorage {
        inner: storage::InMemoryStorage::default(),
        fail_once: AtomicBool::new(false),
        timeout_once: AtomicBool::new(true),
        reopen_on_delete: Some((tenant_id, conversation)),
    };
    storage
        .inner
        .put(&key, "text/plain", b"media".to_vec())
        .await
        .unwrap();

    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage,
        )
        .await
        .unwrap()
    );

    let retained: AttachmentRetryState = sqlx::query_as(
        "SELECT retention_delete_intent_at,retention_delete_attempts,
                retention_delete_next_attempt_at,retention_delete_lease_token,
                retention_delete_lease_until
         FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        retained.0.is_some(),
        "ambiguous deletion keeps its intent: {retained:?}"
    );
    assert_eq!(retained.1, 1);
    assert!(
        retained.2 > retained.4,
        "retry waits through post-lease backoff"
    );
    assert!(retained.3.is_some() && retained.4.is_some());

    let hold_error = sqlx::query(
        "UPDATE customers SET legal_hold_at=now(),legal_hold_by_membership_id=$3
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customer)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap_err();
    assert!(hold_error
        .to_string()
        .contains("attachment_deletion_in_progress"));

    sqlx::query(
        "UPDATE message_attachments SET retention_delete_lease_until=clock_timestamp()-interval '1 second'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE customers SET legal_hold_at=now(),legal_hold_by_membership_id=$3
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customer)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    let cancelled: (
        Option<chrono::DateTime<Utc>>,
        Option<Uuid>,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        "SELECT retention_delete_intent_at,retention_delete_lease_token,
                    retention_delete_next_attempt_at
             FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(attachment_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(cancelled, (None, None, None));
}

#[tokio::test]
async fn attachment_holds_cancel_backoff_reopens_never_block_and_live_leases_finish() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, actor, membership) = tenant(&pool, "retention-attachment-fences").await;
    let owner = db::testing::seed_pool();

    let hold_customer = seed_customer(tenant_id, "backoff hold customer").await;
    let hold_conversation = seed_conversation(tenant_id, hold_customer, "closed", true).await;
    let backoff_id = Uuid::now_v7();
    let backoff_key = format!("whatsapp-media/{tenant_id}/{backoff_id}");
    seed_stored_attachment(tenant_id, hold_conversation, backoff_id, Some(backoff_key)).await;
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=now(),
            retention_delete_attempts=4,
            retention_delete_next_attempt_at=now()+interval '1 hour'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(backoff_id)
    .execute(&owner)
    .await
    .unwrap();
    let mut hold_work = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    customers::customer_privacy::set_legal_hold(
        hold_work.conn(),
        tenant_id,
        hold_customer,
        actor,
        true,
        Some("preserve attachment"),
    )
    .await
    .unwrap();
    hold_work.commit().await.unwrap();
    let backoff_state: (
        Option<chrono::DateTime<Utc>>,
        i32,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        "SELECT retention_delete_intent_at,retention_delete_attempts,
                    retention_delete_next_attempt_at
             FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(backoff_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(backoff_state, (None, 0, None));

    let live_customer = seed_customer(tenant_id, "live hold customer").await;
    let live_conversation = seed_conversation(tenant_id, live_customer, "closed", true).await;
    let live_hold_id = Uuid::now_v7();
    let live_hold_key = format!("whatsapp-media/{tenant_id}/{live_hold_id}");
    seed_stored_attachment(
        tenant_id,
        live_conversation,
        live_hold_id,
        Some(live_hold_key),
    )
    .await;
    let live_hold_token = Uuid::now_v7();
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=now(),
            retention_delete_lease_token=$3,retention_delete_lease_until=now()+interval '5 minutes'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(live_hold_id)
    .bind(live_hold_token)
    .execute(&owner)
    .await
    .unwrap();
    let hold_error = sqlx::query(
        "UPDATE conversations SET legal_hold_at=now(),legal_hold_by_membership_id=$3
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(live_conversation)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap_err();
    assert!(hold_error
        .to_string()
        .contains("attachment_deletion_in_progress"));

    let reopen_customer = seed_customer(tenant_id, "reopen customer").await;
    let expired_conversation = seed_conversation(tenant_id, reopen_customer, "closed", true).await;
    let expired_id = Uuid::now_v7();
    let expired_key = format!("whatsapp-media/{tenant_id}/{expired_id}");
    seed_stored_attachment(
        tenant_id,
        expired_conversation,
        expired_id,
        Some(expired_key.clone()),
    )
    .await;
    let expired_token = Uuid::now_v7();
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=now(),
            retention_delete_lease_token=$3,retention_delete_lease_until=now()-interval '1 second'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(expired_id)
    .bind(expired_token)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(expired_conversation)
        .execute(&owner)
        .await
        .unwrap();
    let expired_state: (
        Option<chrono::DateTime<Utc>>,
        Option<Uuid>,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        "SELECT retention_delete_intent_at,retention_delete_lease_token,
                    retention_delete_lease_until
             FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(expired_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(expired_state, (None, None, None));

    let reopen_leased_conversation =
        seed_conversation(tenant_id, reopen_customer, "closed", true).await;
    let reopen_leased_id = Uuid::now_v7();
    let reopen_leased_key = format!("whatsapp-media/{tenant_id}/{reopen_leased_id}");
    seed_stored_attachment(
        tenant_id,
        reopen_leased_conversation,
        reopen_leased_id,
        Some(reopen_leased_key.clone()),
    )
    .await;
    let reopen_leased_token = Uuid::now_v7();
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=now(),
            retention_delete_lease_token=$3,retention_delete_lease_until=now()+interval '5 minutes'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(reopen_leased_id)
    .bind(reopen_leased_token)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(reopen_leased_conversation)
        .execute(&owner)
        .await
        .unwrap();
    let reopened_intent_at: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT retention_delete_intent_at FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(reopen_leased_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let reopened_lease = conversations::retention::AttachmentDeletionIntent {
        attachment_id: reopen_leased_id,
        message_id: Uuid::nil(),
        conversation_id: reopen_leased_conversation,
        customer_id: Some(reopen_customer),
        storage_key: reopen_leased_key,
        intent_at: reopened_intent_at,
        lease_token: reopen_leased_token,
    };
    let mut reopened_finish = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    assert!(conversations::retention::lock_current_attachment_deletion(
        reopened_finish.conn(),
        tenant_id,
        &reopened_lease,
    )
    .await
    .unwrap());
    let renewed_until: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT retention_delete_lease_until FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(reopen_leased_id)
    .fetch_one(reopened_finish.conn())
    .await
    .unwrap();
    assert!(renewed_until > Utc::now() + chrono::Duration::minutes(4));
    assert!(conversations::retention::complete_attachment_deletion(
        reopened_finish.conn(),
        tenant_id,
        &reopened_lease,
    )
    .await
    .unwrap());
    reopened_finish.commit().await.unwrap();

    let live_conversation = seed_conversation(tenant_id, reopen_customer, "closed", true).await;
    let live_id = Uuid::now_v7();
    let live_key = format!("whatsapp-media/{tenant_id}/{live_id}");
    seed_stored_attachment(
        tenant_id,
        live_conversation,
        live_id,
        Some(live_key.clone()),
    )
    .await;
    let live_token = Uuid::now_v7();
    sqlx::query(
        "UPDATE message_attachments SET retention_delete_intent_at=now(),
            retention_delete_lease_token=$3,retention_delete_lease_until=now()+interval '5 minutes'
         WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(live_id)
    .bind(live_token)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET status='open' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(live_conversation)
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("UPDATE conversations SET status='closed' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id)
        .bind(live_conversation)
        .execute(&owner)
        .await
        .unwrap();
    let live_intent_at: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT retention_delete_intent_at FROM message_attachments WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(live_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let live_intent = conversations::retention::AttachmentDeletionIntent {
        attachment_id: live_id,
        message_id: Uuid::nil(),
        conversation_id: live_conversation,
        customer_id: Some(reopen_customer),
        storage_key: live_key,
        intent_at: live_intent_at,
        lease_token: live_token,
    };
    let mut finish = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    assert!(!conversations::retention::lock_current_attachment_deletion(
        finish.conn(),
        tenant_id,
        &live_intent,
    )
    .await
    .unwrap());
    finish.commit().await.unwrap();
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM message_attachments WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(live_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(remaining, 1, "reopen then close invalidates the old intent");
    let cancelled_intent = conversations::retention::AttachmentDeletionIntent {
        attachment_id: expired_id,
        message_id: Uuid::nil(),
        conversation_id: expired_conversation,
        customer_id: Some(reopen_customer),
        storage_key: expired_key,
        intent_at: Utc::now() - chrono::Duration::seconds(1),
        lease_token: expired_token,
    };
    let mut cancelled = db::UnitOfWork::begin_for_tenant(&pool, tenant_id)
        .await
        .unwrap();
    assert!(!conversations::retention::lock_current_attachment_deletion(
        cancelled.conn(),
        tenant_id,
        &cancelled_intent,
    )
    .await
    .unwrap());
    cancelled.rollback().await.unwrap();
}

#[tokio::test]
async fn two_attachment_workers_fence_the_same_tenant_batch() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-attachment-workers").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "worker customer").await;
    let conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days,next_run_at)
         VALUES ($1,'attachments',true,30,now())",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    let id = Uuid::now_v7();
    let key = format!("whatsapp-media/{tenant_id}/{id}");
    seed_stored_attachment(tenant_id, conversation, id, Some(key.clone())).await;
    sqlx::query(
        "UPDATE conversations SET closed_at=now()-interval '60 days',last_activity_at=now()-interval '60 days'
         WHERE tenant_id=$1 AND id=$2",
    ).bind(tenant_id).bind(conversation).execute(&owner).await.unwrap();
    let storage = AttachmentStorage {
        inner: storage::InMemoryStorage::default(),
        fail_once: AtomicBool::new(false),
        timeout_once: AtomicBool::new(false),
        reopen_on_delete: None,
    };
    storage
        .inner
        .put(&key, "text/plain", b"media".to_vec())
        .await
        .unwrap();
    let notifications = server::retention_ports::NotificationPort;
    let (first, second) = tokio::join!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notifications,
            &storage
        ),
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &notifications,
            &storage
        ),
    );
    assert!(
        first.unwrap() ^ second.unwrap(),
        "exactly one worker claims the attachment policy lease"
    );
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM message_attachments WHERE tenant_id=$1 AND id=$2")
            .bind(tenant_id)
            .bind(id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn reclaimed_retention_lease_fails_abandoned_running_outcome() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-abandoned-outcome").await;
    let owner = db::testing::seed_pool();
    let old_lease = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO tenant_retention_policies
            (tenant_id,category,enabled,period_days,next_run_at,lease_token,lease_until)
         VALUES ($1,'conversations_messages',true,30,now(),$2,now()-interval '1 second')",
    )
    .bind(tenant_id)
    .bind(old_lease)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO retention_batch_outcomes
            (tenant_id,category,cutoff,status,lease_token)
         VALUES ($1,'conversations_messages',now()-interval '30 days','running',$2)",
    )
    .bind(tenant_id)
    .bind(old_lease)
    .execute(&owner)
    .await
    .unwrap();

    let new_lease = Uuid::now_v7();
    let claimed: Option<Uuid> =
        sqlx::query_scalar("SELECT lease_token FROM xtenant.retention_claim($1,$2)")
            .bind(new_lease)
            .bind(tenant_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(claimed, Some(new_lease));
    let (status, error_code, failed): (String, Option<String>, i32) = sqlx::query_as(
        "SELECT status,error_code,failed FROM retention_batch_outcomes
         WHERE tenant_id=$1 AND lease_token=$2",
    )
    .bind(tenant_id)
    .bind(old_lease)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(status, "failed");
    assert_eq!(error_code.as_deref(), Some("retention_run_abandoned"));
    assert_eq!(failed, 1);
}

#[tokio::test]
async fn worker_records_one_conversation_failure_and_continues_the_batch() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-failures").await;
    let owner = db::testing::seed_pool();
    let customer_a = seed_customer(tenant_id, "failure customer").await;
    let failed = seed_conversation(tenant_id, customer_a, "closed", true).await;
    let customer_b = seed_customer(tenant_id, "success customer").await;
    let good = seed_conversation(tenant_id, customer_b, "closed", true).await;
    let failed_message = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO messages (id, tenant_id, conversation_id, kind, body)
         VALUES ($1, $2, $3, 'customer', 'retention fail sentinel')",
    )
    .bind(failed_message)
    .bind(tenant_id)
    .bind(failed)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(failed)
    .execute(&owner)
    .await
    .unwrap();
    let good_message = seed_message(tenant_id, good, "closed", "good body is scrubbed").await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    let mut setup = db::testing::owner_tx().await;
    sqlx::query("ALTER TABLE messages DROP CONSTRAINT IF EXISTS retention_test_fail_message_scrub")
        .execute(&mut *setup)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE messages ADD CONSTRAINT retention_test_fail_message_scrub
         CHECK (id <> '{failed_message}' OR body <> '[retained content expired]') NOT VALID"
    )))
    .execute(&mut *setup)
    .await
    .unwrap();
    setup.commit().await.unwrap();
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let (failed_body, good_body): (String, String) = sqlx::query_as(
        "SELECT
            (SELECT body FROM messages WHERE tenant_id = $1 AND id = $2),
            (SELECT body FROM messages WHERE tenant_id = $1 AND id = $3)",
    )
    .bind(tenant_id)
    .bind(failed_message)
    .bind(good_message)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(failed_body, "retention fail sentinel");
    assert_eq!(good_body, "[retained content expired]");
    let (status, failed_count, anonymized): (String, i32, i32) = sqlx::query_as(
        "SELECT status, failed, anonymized FROM retention_batch_outcomes
         WHERE tenant_id = $1 ORDER BY started_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), failed_count, anonymized),
        ("completed", 1, 1)
    );
    let mut cleanup = db::testing::owner_tx().await;
    sqlx::query("ALTER TABLE messages DROP CONSTRAINT retention_test_fail_message_scrub")
        .execute(&mut *cleanup)
        .await
        .unwrap();
    cleanup.commit().await.unwrap();
}

#[tokio::test]
async fn customer_held_candidate_scan_is_bounded_and_resumes_immediately() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, membership) = tenant(&pool, "retention-held-page").await;
    let owner = db::testing::seed_pool();
    let held_customer = seed_customer(tenant_id, "held page customer").await;
    sqlx::query(
        "UPDATE customers SET legal_hold_at = now(), legal_hold_by_membership_id = $3,
            legal_hold_reason = 'batch candidate coverage'
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(held_customer)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO conversations (tenant_id, customer_id, channel, status)
         SELECT $1, $2, 'web_chat', 'closed' FROM generate_series(1, 101)",
    )
    .bind(tenant_id)
    .bind(held_customer)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE conversations SET closed_at = now() - interval '60 days',
            last_activity_at = now() - interval '60 days'
         WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant_id)
    .bind(held_customer)
    .execute(&owner)
    .await
    .unwrap();
    let eligible_customer = seed_customer(tenant_id, "eligible page customer").await;
    let eligible = seed_conversation(tenant_id, eligible_customer, "closed", true).await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let marker: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        marker.is_none(),
        "the first bounded scan must not reach rows after its held-candidate limit"
    );
    let (scanned, skipped): (i32, i32) = sqlx::query_as(
        "SELECT scanned, skipped FROM retention_batch_outcomes WHERE tenant_id = $1
         ORDER BY started_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!((scanned, skipped), (100, 100));
    let (cursor, next_run_at): (Option<Uuid>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT scan_cursor, next_run_at FROM tenant_retention_policies
         WHERE tenant_id = $1 AND category = 'conversations_messages'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        cursor.is_some(),
        "bounded partial scans must retain their keyset cursor"
    );
    assert_eq!(
        next_run_at, None,
        "partial scans must be claimable immediately"
    );

    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let marker: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT content_expired_at FROM conversations WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(eligible)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(
        marker.is_some(),
        "the resumed scan must reach eligible rows"
    );
}

#[tokio::test]
async fn executable_tool_requests_defer_scrubbing_until_they_end() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-tools").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "tool customer").await;
    let conversation = seed_conversation(tenant_id, customer, "closed", true).await;
    let trigger_message = seed_message(tenant_id, conversation, "closed", "tool trigger").await;
    let generation: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_generations
            (tenant_id, conversation_id, trigger_message_id, outcome, latency_ms)
         VALUES ($1, $2, $3, 'success', 1) RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(trigger_message)
    .fetch_one(&owner)
    .await
    .unwrap();
    let request: Uuid = sqlx::query_scalar(
        "INSERT INTO tool_requests
            (tenant_id, conversation_id, generation_id, tool_name, tool_source, arguments,
             status, approval_required, expires_at, chain_index)
         VALUES ($1, $2, $3, 'lookup', 'builtin', jsonb_build_object('private', 'argument'),
                 'awaiting_approval', true, now() - interval '1 minute', 0)
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(generation)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id, category, enabled, period_days)
         VALUES ($1, 'conversations_messages', true, 30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();

    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let (marker, arguments): (Option<chrono::DateTime<Utc>>, serde_json::Value) = sqlx::query_as(
        "SELECT c.content_expired_at, tr.arguments FROM conversations c
         JOIN tool_requests tr ON tr.tenant_id = c.tenant_id AND tr.conversation_id = c.id
         WHERE c.tenant_id = $1 AND c.id = $2 AND tr.id = $3",
    )
    .bind(tenant_id)
    .bind(conversation)
    .bind(request)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(marker.is_none());
    assert_eq!(arguments, serde_json::json!({"private":"argument"}));

    assert!(tools::approval::sweep_expired(&pool).await.unwrap() >= 1);
    let status: String =
        sqlx::query_scalar("SELECT status FROM tool_requests WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(request)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(status, "expired");
    sqlx::query(
        "UPDATE tenant_retention_policies SET next_run_at = now()
         WHERE tenant_id = $1 AND category = 'conversations_messages'",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let arguments: serde_json::Value =
        sqlx::query_scalar("SELECT arguments FROM tool_requests WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(request)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(arguments, serde_json::json!({}));
}

#[tokio::test]
async fn inactive_customer_filtered_scan_records_skipped_outcome() {
    let Some(pool) = pool().await else { return };
    let (tenant_id, _, _) = tenant(&pool, "retention-inactive-empty-page").await;
    let owner = db::testing::seed_pool();
    let customer = seed_customer(tenant_id, "active customer").await;
    sqlx::query(
        "UPDATE customers SET created_at=now()-interval '60 days' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant_id)
    .bind(customer)
    .execute(&owner)
    .await
    .unwrap();
    seed_conversation(tenant_id, customer, "pending", false).await;
    sqlx::query(
        "INSERT INTO tenant_retention_policies (tenant_id,category,enabled,period_days)
         VALUES ($1,'inactive_customers',true,30)",
    )
    .bind(tenant_id)
    .execute(&owner)
    .await
    .unwrap();
    assert!(
        retention::infrastructure::worker::process_one_for_tenant_with_storage(
            &pool,
            Some(tenant_id),
            &server::retention_ports::NotificationPort,
            &storage::InMemoryStorage::default(),
        )
        .await
        .unwrap()
    );
    let outcome_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM retention_batch_outcomes
         WHERE tenant_id=$1 AND category='inactive_customers'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(outcome_count, 1);
    let (scanned, anonymized, skipped): (i32, i32, i32) = sqlx::query_as(
        "SELECT scanned,anonymized,skipped FROM retention_batch_outcomes
         WHERE tenant_id=$1 AND category='inactive_customers'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!((scanned, anonymized, skipped), (1, 0, 1));
}
