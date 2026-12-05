//! Real PostgreSQL coverage for notification email's cross-tenant queue functions.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

type Tx = Transaction<'static, Postgres>;

fn require_db() {
    assert_eq!(
        std::env::var("REQUIRE_DB_TESTS").as_deref(),
        Ok("1"),
        "notification email xtenant tests require real PostgreSQL"
    );
}

async fn clear_email_queue() {
    let seed = db::testing::seed_pool();
    sqlx::query("DELETE FROM notification_email_deliveries")
        .execute(&seed)
        .await
        .unwrap();
    sqlx::query("DELETE FROM notification_email_digests")
        .execute(&seed)
        .await
        .unwrap();
}

async fn runtime_pool() -> PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be configured");
    db::lazy_pool(&url, 4, std::time::Duration::from_secs(10))
}

async fn tenant_and_member(conn: &mut PgConnection) -> (Uuid, Uuid) {
    let unique = Uuid::new_v4().simple().to_string();
    let tenant: Uuid =
        sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $2) RETURNING id")
            .bind(format!("Email queue {unique}"))
            .bind(format!("email-{unique}"))
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, display_name) VALUES ($1, 'Email queue test') RETURNING id",
    )
    .bind(format!("{unique}@example.test"))
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let membership: Uuid = sqlx::query_scalar(
        "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, 'agent') RETURNING id",
    )
    .bind(tenant)
    .bind(user)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    (tenant, membership)
}

async fn notification(conn: &mut PgConnection, tenant: Uuid, member: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO notifications \
            (tenant_id, recipient_membership_id, kind, title, subject_type, subject_id, dedupe_key) \
         VALUES ($1, $2, 'escalation.new', 'Test', 'escalation', $3, $4) RETURNING id",
    )
    .bind(tenant)
    .bind(member)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4().to_string())
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

async fn email_delivery(
    conn: &mut PgConnection,
    tenant: Uuid,
    member: Uuid,
    status: &str,
    created_age: &str,
) -> Uuid {
    let notification = notification(conn, tenant, member).await;
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO notification_email_deliveries \
            (tenant_id, notification_id, membership_id, kind, status, skip_reason, created_at, available_at, sent_at) \
         VALUES ($1, $2, $3, 'escalation.new', $4, CASE WHEN $4 = 'skipped' THEN 'item_resolved' END, now() - interval '{created_age}', \
                 now() - interval '1 minute', CASE WHEN $4 = 'sent' THEN now() - interval '{created_age}' END) \
         RETURNING id"
    )))
    .bind(tenant)
    .bind(notification)
    .bind(member)
    .bind(status)
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

async fn delivery_with_claim_state(
    conn: &mut PgConnection,
    tenant: Uuid,
    member: Uuid,
    status: &str,
    attempts: i32,
    lease: &str,
) -> Uuid {
    let notification_id = notification(conn, tenant, member).await;
    sqlx::query_scalar(
        "INSERT INTO notification_email_deliveries \
            (tenant_id, notification_id, membership_id, kind, status, attempts, available_at, claimed_until) \
         VALUES ($1, $2, $3, 'escalation.new', $4, $5, now() - interval '1 minute', \
                 CASE $6 WHEN 'expired' THEN now() - interval '1 minute' \
                         WHEN 'active' THEN now() + interval '1 hour' ELSE NULL END) RETURNING id",
    )
    .bind(tenant)
    .bind(notification_id)
    .bind(member)
    .bind(status)
    .bind(attempts)
    .bind(lease)
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

async fn digest_with_claim_state(
    conn: &mut PgConnection,
    tenant: Uuid,
    member: Uuid,
    status: &str,
    attempts: i32,
    lease: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO notification_email_digests \
            (tenant_id, membership_id, digest_day, status, item_count, attempts, available_at, claimed_until) \
         VALUES ($1, $2, current_date + (SELECT count(*)::int FROM notification_email_digests \
                    WHERE tenant_id = $1 AND membership_id = $2), $3, 1, $4, now() - interval '1 minute', \
                 CASE $5 WHEN 'expired' THEN now() - interval '1 minute' \
                         WHEN 'active' THEN now() + interval '1 hour' ELSE NULL END) RETURNING id",
    )
    .bind(tenant)
    .bind(member)
    .bind(status)
    .bind(attempts)
    .bind(lease)
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

async fn digest_ready(conn: &mut PgConnection, tenant: Uuid, member: Uuid) -> Uuid {
    digest_with_claim_state(conn, tenant, member, "retry", 0, "none").await
}

async fn cleanup(mut tx: Tx, tenants: &[(Uuid, Uuid)]) {
    db::testing::become_platform(&mut tx).await;
    for (tenant, member) in tenants {
        sqlx::query("DELETE FROM notification_email_deliveries WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM notification_email_digests WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM notification_email_preferences WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM notification_email_defaults WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM notification_email_suppressions WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM notifications WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM tenant_memberships WHERE id = $1")
            .bind(member)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM tenants WHERE id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn claim_skips_locked_rows_and_tenant_reads_stay_isolated() {
    require_db();
    db::testing::migrate().await;
    clear_email_queue().await;
    let mut seed_tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut seed_tx).await;
    let (tenant_a, member_a) = tenant_and_member(&mut seed_tx).await;
    let (tenant_b, member_b) = tenant_and_member(&mut seed_tx).await;
    let locked_id = email_delivery(&mut seed_tx, tenant_a, member_a, "pending", "1 day").await;
    let available_id = email_delivery(&mut seed_tx, tenant_b, member_b, "pending", "1 day").await;
    seed_tx.commit().await.unwrap();

    // A real row lock on a separate connection proves SKIP LOCKED instead of relying on timing.
    let mut locker = db::testing::owner_tx().await;
    db::testing::become_platform(&mut locker).await;
    sqlx::query("SELECT id FROM notification_email_deliveries WHERE id = $1 FOR UPDATE")
        .bind(locked_id)
        .fetch_one(&mut *locker)
        .await
        .unwrap();

    let runtime = runtime_pool().await;
    let mut own = db::UnitOfWork::begin_for_tenant(&runtime, tenant_a)
        .await
        .unwrap();
    let visible: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE id = $1")
            .bind(available_id)
            .fetch_one(own.conn())
            .await
            .unwrap();
    assert_eq!(visible, 0, "tenant A must not read tenant B's delivery");
    let own_visible: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE id = $1")
            .bind(locked_id)
            .fetch_one(own.conn())
            .await
            .unwrap();
    assert_eq!(own_visible, 1, "tenant A must read its own delivery");
    let scoped_claims: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
        "SELECT id, tenant_id, kind, row_type FROM xtenant.notification_email_claim()",
    )
    .fetch_all(own.conn())
    .await
    .unwrap();
    assert!(
        scoped_claims.iter().all(|r| r.1 == tenant_a),
        "a tenant-scoped call must not return another tenant's rows: {scoped_claims:?}"
    );
    drop(own);

    let claimed: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
        "SELECT id, tenant_id, kind, row_type FROM xtenant.notification_email_claim()",
    )
    .fetch_all(&runtime)
    .await
    .unwrap();
    assert!(
        claimed
            .iter()
            .any(|r| r.0 == available_id && r.1 == tenant_b),
        "unlocked due delivery should be claimed: {claimed:?}"
    );
    assert!(
        claimed.iter().all(|r| r.0 != locked_id),
        "a locked row must be skipped: {claimed:?}"
    );
    locker.rollback().await.unwrap();
    runtime.close().await;

    let cleanup_tx = db::testing::owner_tx().await;
    cleanup(cleanup_tx, &[(tenant_a, member_a), (tenant_b, member_b)]).await;
}

#[tokio::test]
async fn claim_reclaims_expired_leases_and_fails_exhausted_rows() {
    require_db();
    db::testing::migrate().await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let (tenant_a, member_a) = tenant_and_member(&mut tx).await;
    let (tenant_b, member_b) = tenant_and_member(&mut tx).await;

    let stale_delivery =
        delivery_with_claim_state(&mut tx, tenant_a, member_a, "sending", 2, "expired").await;
    let active_delivery =
        delivery_with_claim_state(&mut tx, tenant_a, member_a, "sending", 3, "active").await;
    let exhausted_delivery =
        delivery_with_claim_state(&mut tx, tenant_a, member_a, "retry", 5, "none").await;
    let other_exhausted_delivery =
        delivery_with_claim_state(&mut tx, tenant_b, member_b, "retry", 5, "none").await;

    let stale_digest =
        digest_with_claim_state(&mut tx, tenant_a, member_a, "sending", 2, "expired").await;
    let active_digest =
        digest_with_claim_state(&mut tx, tenant_a, member_a, "sending", 3, "active").await;
    let exhausted_digest =
        digest_with_claim_state(&mut tx, tenant_a, member_a, "retry", 5, "none").await;
    let other_exhausted_digest =
        digest_with_claim_state(&mut tx, tenant_b, member_b, "retry", 5, "none").await;

    db::testing::become_runtime(&mut tx).await;
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(tenant_a.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let claimed: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
        "SELECT id, tenant_id, kind, row_type FROM xtenant.notification_email_claim()",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert!(
        claimed
            .iter()
            .any(|row| row.0 == stale_delivery && row.3 == "delivery"),
        "an expired delivery lease must be reclaimed: {claimed:?}"
    );
    assert!(
        claimed
            .iter()
            .any(|row| row.0 == stale_digest && row.3 == "digest"),
        "an expired digest lease must be reclaimed: {claimed:?}"
    );
    assert!(
        claimed.iter().all(|row| {
            row.0 != active_delivery
                && row.0 != active_digest
                && row.0 != exhausted_delivery
                && row.0 != exhausted_digest
                && row.0 != other_exhausted_delivery
                && row.0 != other_exhausted_digest
                && row.1 == tenant_a
        }),
        "active leases, exhausted rows and other tenants must not be claimed: {claimed:?}"
    );

    db::testing::become_platform(&mut tx).await;
    for (table, id, expected_status, expected_attempts, expect_lease_active) in [
        (
            "notification_email_deliveries",
            stale_delivery,
            "sending",
            3,
            true,
        ),
        (
            "notification_email_deliveries",
            active_delivery,
            "sending",
            3,
            true,
        ),
        (
            "notification_email_deliveries",
            exhausted_delivery,
            "failed",
            5,
            false,
        ),
        (
            "notification_email_deliveries",
            other_exhausted_delivery,
            "retry",
            5,
            false,
        ),
        (
            "notification_email_digests",
            stale_digest,
            "sending",
            3,
            true,
        ),
        (
            "notification_email_digests",
            active_digest,
            "sending",
            3,
            true,
        ),
        (
            "notification_email_digests",
            exhausted_digest,
            "failed",
            5,
            false,
        ),
        (
            "notification_email_digests",
            other_exhausted_digest,
            "retry",
            5,
            false,
        ),
    ] {
        let (status, attempts, lease_active): (String, i32, Option<bool>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT status, attempts, claimed_until > now() FROM {table} WHERE id = $1"
            )))
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(status, expected_status, "{table} row {id}");
        assert_eq!(attempts, expected_attempts, "{table} row {id}");
        assert_eq!(
            lease_active.unwrap_or(false),
            expect_lease_active,
            "{table} row {id}"
        );
    }
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn retention_removes_only_old_terminal_deliveries_and_digests() {
    require_db();
    db::testing::migrate().await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let (tenant, member) = tenant_and_member(&mut tx).await;
    let old_sent = email_delivery(&mut tx, tenant, member, "sent", "40 days").await;
    let old_pending = email_delivery(&mut tx, tenant, member, "pending", "40 days").await;
    let recent_sent = email_delivery(&mut tx, tenant, member, "sent", "1 day").await;
    let old_skipped = email_delivery(&mut tx, tenant, member, "skipped", "40 days").await;
    let old_failed = email_delivery(&mut tx, tenant, member, "failed", "40 days").await;
    let old_sent_digest: Uuid = sqlx::query_scalar(
        "INSERT INTO notification_email_digests \
            (tenant_id, membership_id, digest_day, status, item_count, sent_at, available_at) \
         VALUES ($1, $2, current_date - 40, 'sent', 1, now() - interval '40 days', now() - interval '40 days') RETURNING id",
    )
    .bind(tenant)
    .bind(member)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let old_failed_digest: Uuid = sqlx::query_scalar(
        "INSERT INTO notification_email_digests \
            (tenant_id, membership_id, digest_day, status, item_count, available_at) \
         VALUES ($1, $2, current_date - 42, 'failed', 1, now() - interval '40 days') RETURNING id",
    )
    .bind(tenant)
    .bind(member)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let old_retry_digest: Uuid = sqlx::query_scalar(
        "INSERT INTO notification_email_digests \
            (tenant_id, membership_id, digest_day, status, item_count, available_at) \
         VALUES ($1, $2, current_date - 41, 'retry', 1, now() - interval '40 days') RETURNING id",
    )
    .bind(tenant)
    .bind(member)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let (other_tenant, other_member) = tenant_and_member(&mut tx).await;
    let other_old_sent =
        email_delivery(&mut tx, other_tenant, other_member, "sent", "40 days").await;
    db::testing::become_runtime(&mut tx).await;
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let deleted: i64 = sqlx::query_scalar(
        "SELECT xtenant.notification_email_retention(now() - interval '30 days')",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        deleted, 5,
        "old terminal deliveries and digests for the tenant delete"
    );
    db::testing::become_platform(&mut tx).await;
    for (id, expected) in [
        (old_sent, 0),
        (old_pending, 1),
        (recent_sent, 1),
        (old_skipped, 0),
        (old_failed, 0),
        (other_old_sent, 1),
    ] {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(count, expected, "delivery {id}");
    }
    let digest_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_digests WHERE id = $1")
            .bind(old_sent_digest)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(digest_count, 0);
    let retry_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_digests WHERE id = $1")
            .bind(old_retry_digest)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(retry_count, 1, "old retry digest is not terminal");
    let failed_digest_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_email_digests WHERE id = $1")
            .bind(old_failed_digest)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(failed_digest_count, 0, "old failed digest is terminal");
    cleanup(tx, &[(tenant, member), (other_tenant, other_member)]).await;
}

#[tokio::test]
async fn notification_retention_sweep_cascades_email_deliveries() {
    require_db();
    db::testing::migrate().await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let (tenant, member) = tenant_and_member(&mut tx).await;
    let expired_notification = notification(&mut tx, tenant, member).await;
    sqlx::query("UPDATE notifications SET created_at = now() - interval '91 days' WHERE id = $1")
        .bind(expired_notification)
        .execute(&mut *tx)
        .await
        .unwrap();
    let expired_delivery: Uuid = sqlx::query_scalar(
        "INSERT INTO notification_email_deliveries \
            (tenant_id, notification_id, membership_id, kind, status) \
         VALUES ($1, $2, $3, 'escalation.new', 'pending') RETURNING id",
    )
    .bind(tenant)
    .bind(expired_notification)
    .bind(member)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let fresh_notification = notification(&mut tx, tenant, member).await;
    let fresh_delivery: Uuid = sqlx::query_scalar(
        "INSERT INTO notification_email_deliveries \
            (tenant_id, notification_id, membership_id, kind, status) \
         VALUES ($1, $2, $3, 'escalation.new', 'pending') RETURNING id",
    )
    .bind(tenant)
    .bind(fresh_notification)
    .bind(member)
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    db::testing::become_runtime(&mut tx).await;
    let _: i64 = sqlx::query_scalar("SELECT xtenant.notification_retention_sweep()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();

    db::testing::become_platform(&mut tx).await;
    for (table, id, expected) in [
        ("notifications", expired_notification, 0),
        ("notification_email_deliveries", expired_delivery, 0),
        ("notifications", fresh_notification, 1),
        ("notification_email_deliveries", fresh_delivery, 1),
    ] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE id = $1"
        )))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            count, expected,
            "unexpected retention result for {table} {id}"
        );
    }
    cleanup(tx, &[(tenant, member)]).await;
}

#[tokio::test]
async fn notification_email_retention_clamps_future_cutoff_to_one_day() {
    require_db();
    db::testing::migrate().await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let (tenant, member) = tenant_and_member(&mut tx).await;
    let recent = email_delivery(&mut tx, tenant, member, "sent", "1 hour").await;
    let old = email_delivery(&mut tx, tenant, member, "sent", "2 days").await;

    db::testing::become_runtime(&mut tx).await;
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let deleted: i64 = sqlx::query_scalar(
        "SELECT xtenant.notification_email_retention(now() + interval '1 year')",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        deleted, 1,
        "only the row older than one day should be deleted"
    );

    db::testing::become_platform(&mut tx).await;
    for (id, expected) in [(recent, 1), (old, 0)] {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM notification_email_deliveries WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(count, expected, "delivery {id}");
    }
    cleanup(tx, &[(tenant, member)]).await;
}

#[tokio::test]
async fn notification_email_claim_clamps_delivery_and_digest_leases() {
    require_db();
    db::testing::migrate().await;
    clear_email_queue().await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let (tenant, member) = tenant_and_member(&mut tx).await;
    let long_delivery =
        delivery_with_claim_state(&mut tx, tenant, member, "pending", 0, "none").await;
    let long_digest = digest_ready(&mut tx, tenant, member).await;

    db::testing::become_runtime(&mut tx).await;
    let long_claims: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM xtenant.notification_email_claim(interval '10 years')",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(long_claims, 2);
    db::testing::become_platform(&mut tx).await;
    for (table, id) in [
        ("notification_email_deliveries", long_delivery),
        ("notification_email_digests", long_digest),
    ] {
        let within_lease: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT claimed_until > clock_timestamp() + interval '14 minutes' \
             AND claimed_until <= clock_timestamp() + interval '15 minutes' FROM {table} WHERE id = $1"
        )))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(
            within_lease,
            "long lease for {table} row {id} must be capped at 15 minutes"
        );
    }

    let short_delivery =
        delivery_with_claim_state(&mut tx, tenant, member, "pending", 0, "none").await;
    let short_digest = digest_ready(&mut tx, tenant, member).await;
    db::testing::become_runtime(&mut tx).await;
    let short_claims: i64 =
        sqlx::query_scalar("SELECT count(*) FROM xtenant.notification_email_claim(interval '0')")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(short_claims, 2);
    db::testing::become_platform(&mut tx).await;
    for (table, id) in [
        ("notification_email_deliveries", short_delivery),
        ("notification_email_digests", short_digest),
    ] {
        let at_least_minimum: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT claimed_until >= clock_timestamp() + interval '29 seconds' \
             FROM {table} WHERE id = $1"
        )))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(
            at_least_minimum,
            "short lease for {table} row {id} must be at least 30 seconds"
        );
    }
    cleanup(tx, &[(tenant, member)]).await;
}

#[tokio::test]
async fn notification_email_queue_stats_returns_due_aggregate_and_is_audited() {
    require_db();
    db::testing::migrate().await;
    clear_email_queue().await;
    let mut tx = db::testing::owner_tx().await;
    db::testing::become_platform(&mut tx).await;
    let (tenant, member) = tenant_and_member(&mut tx).await;
    delivery_with_claim_state(&mut tx, tenant, member, "pending", 0, "none").await;

    db::testing::become_runtime(&mut tx).await;
    let (depth, oldest_due_at): (i64, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT queue_depth, oldest_due_at FROM xtenant.notification_email_queue_stats()",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(depth >= 1);
    assert!(oldest_due_at.is_some_and(|available_at| available_at <= chrono::Utc::now()));
    db::testing::become_platform(&mut tx).await;
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action='xtenant.notification_email_queue_stats' \
         AND resource_type='cross_tenant_access' AND resource_id='notification_email_queue'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(
        audit_count >= 1,
        "queue stats call must leave an audit record"
    );
    cleanup(tx, &[(tenant, member)]).await;
}
