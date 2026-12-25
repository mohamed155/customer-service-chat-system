use crate::model::{NotificationRow, NotificationState, SubjectType};
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

// ── Cursor helpers (hex-encoded "(ts|id)" tuple) ────────────────────

pub fn encode_cursor(ts: DateTime<Utc>, id: Uuid) -> String {
    let payload = format!("{}|{}", ts.to_rfc3339(), id);
    hex::encode(payload.as_bytes())
}

pub fn decode_cursor(cursor: &str) -> Option<(DateTime<Utc>, Uuid)> {
    let bytes = hex::decode(cursor).ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    let (ts_str, id_str) = decoded.split_once('|')?;
    let ts = DateTime::parse_from_rfc3339(ts_str)
        .ok()?
        .with_timezone(&Utc);
    let id = Uuid::parse_str(id_str).ok()?;
    Some((ts, id))
}

// ── Write paths ─────────────────────────────────────────────────────

pub async fn fan_out(
    pool: &PgPool,
    req: &super::emit::NotificationRequest,
    recipients: &[Uuid],
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, req.tenant_id).await?;
    let result: Result<Vec<(Uuid, Uuid)>, sqlx::Error> = async {
    let conversation = match &req.subject_type {
        SubjectType::Conversation => Some(req.subject_id),
        SubjectType::Escalation => {
            escalations::retention::conversation_for_notification_subject(
                uow.conn(), req.tenant_id, req.subject_id,
            )
            .await?
        }
        SubjectType::ToolRequest => {
            tools::retention::conversation_for_notification_subject(
                uow.conn(), req.tenant_id, req.subject_id,
            )
            .await?
        }
    };
    let content_expired = if let Some(conversation_id) = conversation {
        conversations::retention::lock_content_expired(uow.conn(), req.tenant_id, conversation_id)
            .await?
            .unwrap_or(false)
    } else {
        false
    };
    let title = if content_expired {
        "Conversation update"
    } else {
        req.title.as_str()
    };
    let body = if content_expired { None } else { req.body.as_deref() };
    let rows = sqlx::query(
        "INSERT INTO notifications \
         (tenant_id, recipient_membership_id, kind, state, title, body, subject_type, subject_id, dedupe_key, actor_membership_id) \
         SELECT $1, UNNEST($2::uuid[]), $3, 'unread', $4, $5, $6, $7, $8, $9 \
         ON CONFLICT (recipient_membership_id, dedupe_key) DO NOTHING \
         RETURNING id, recipient_membership_id",
    )
    .bind(req.tenant_id)
    .bind(recipients)
    .bind(req.kind.as_str())
    .bind(title)
    .bind(body)
    .bind(req.subject_type.as_str())
    .bind(req.subject_id)
    .bind(&req.dedupe_key)
    .bind(req.actor_membership_id)
    .fetch_all(uow.conn())
    .await?;

    let inserted: Vec<(Uuid, Uuid)> = rows
        .into_iter()
        .map(|r| (r.get("id"), r.get("recipient_membership_id")))
        .collect();

    if let Some(email_kind) =
        crate::email_channel::domain::kind::EmailKind::parse(req.kind.as_str())
    {
        crate::email_channel::infrastructure::intent::insert_email_intents(
            uow.conn(),
            req.tenant_id,
            &inserted,
            email_kind,
        )
        .await?;
    }

    Ok(inserted)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn resolve_subject(
    pool: &PgPool,
    tenant_id: Uuid,
    subject_type: &SubjectType,
    subject_id: Uuid,
    resolved_by: Option<Uuid>,
    kind: Option<&str>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<Vec<Uuid>, sqlx::Error> = async {
        let rows = sqlx::query(
            "UPDATE notifications SET state = 'resolved', updated_at = now() \
         WHERE tenant_id = $1 AND subject_type = $2 AND subject_id = $3 \
           AND state = 'unread' \
           AND recipient_membership_id IS DISTINCT FROM $4 \
           AND ($5::text IS NULL OR kind = $5) \
         RETURNING recipient_membership_id",
        )
        .bind(tenant_id)
        .bind(subject_type.as_str())
        .bind(subject_id)
        .bind(resolved_by)
        .bind(kind)
        .fetch_all(uow.conn())
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| r.get("recipient_membership_id"))
            .collect())
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

// ── Read paths ──────────────────────────────────────────────────────

pub async fn list(
    pool: &PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
    state: Option<&NotificationState>,
    cursor: Option<&str>,
    limit: i64,
) -> Result<(Vec<NotificationRow>, Option<String>), sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<(Vec<NotificationRow>, Option<String>), sqlx::Error> = async {
        let limit = limit.clamp(1, 50);
        let mut builder = sqlx::QueryBuilder::new(
            "SELECT id, tenant_id, recipient_membership_id, kind, state, title, body, \
                subject_type, subject_id, dedupe_key, actor_membership_id, \
                created_at, updated_at, read_at \
         FROM notifications \
         WHERE tenant_id = ",
        );
        builder.push_bind(tenant_id);
        builder.push(" AND recipient_membership_id = ");
        builder.push_bind(membership_id);

        if let Some(nd_state) = state {
            builder.push(" AND state = ");
            builder.push_bind(nd_state.as_str());
        }

        if let Some(cursor_str) = cursor {
            if let Some((ts, id)) = decode_cursor(cursor_str) {
                builder.push(" AND (created_at, id) < (");
                builder.push_bind(ts);
                builder.push(", ");
                builder.push_bind(id);
                builder.push(")");
            }
        }

        builder.push(" ORDER BY created_at DESC, id DESC LIMIT ");
        builder.push_bind(limit + 1);

        let rows = builder
            .build_query_as::<NotificationRow>()
            .fetch_all(uow.conn())
            .await?;

        let has_more = rows.len() > limit as usize;
        let data: Vec<NotificationRow> = rows.into_iter().take(limit as usize).collect();

        let next_cursor = data
            .last()
            .map(|last| encode_cursor(last.created_at, last.id));

        Ok((data, if has_more { next_cursor } else { None }))
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn unread_count(
    pool: &PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
) -> Result<i64, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<i64, sqlx::Error> = async {
        let row = sqlx::query(
            "SELECT COUNT(*) as count FROM notifications \
         WHERE tenant_id = $1 AND recipient_membership_id = $2 AND state = 'unread'",
        )
        .bind(tenant_id)
        .bind(membership_id)
        .fetch_one(uow.conn())
        .await?;

        Ok(row.get("count"))
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn mark_read(
    pool: &PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
    notification_id: Uuid,
) -> Result<Option<NotificationRow>, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<Option<NotificationRow>, sqlx::Error> = async {
        let result = sqlx::query_as::<_, NotificationRow>(
            "UPDATE notifications SET state = 'read', read_at = now(), updated_at = now() \
         WHERE id = $1 AND tenant_id = $2 AND recipient_membership_id = $3 \
         RETURNING *",
        )
        .bind(notification_id)
        .bind(tenant_id)
        .bind(membership_id)
        .fetch_optional(uow.conn())
        .await?;

        Ok(result)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn mark_all_read(
    pool: &PgPool,
    tenant_id: Uuid,
    membership_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: Result<u64, sqlx::Error> = async {
        let result = sqlx::query(
            "UPDATE notifications SET state = 'read', read_at = now(), updated_at = now() \
         WHERE tenant_id = $1 AND recipient_membership_id = $2 AND state = 'unread'",
        )
        .bind(tenant_id)
        .bind(membership_id)
        .execute(uow.conn())
        .await?;

        Ok(result.rows_affected())
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}
