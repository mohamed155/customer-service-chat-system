use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Tenant-defined tool CRUD
// ---------------------------------------------------------------------------

pub struct NewTenantTool {
    pub tenant_id: Uuid,
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub endpoint_url: String,
    pub credential: Option<secrets::StoredSecret>,
    pub classification: String,
    pub created_by_membership_id: Uuid,
}

pub async fn insert_tenant_tool(pool: &sqlx::PgPool, new: NewTenantTool) -> sqlx::Result<Uuid> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, new.tenant_id).await?;
    let result: sqlx::Result<Uuid> = async {
        // Enforce partial-unique (tenant_id, name) WHERE deleted_at IS NULL
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM tenant_tools \
         WHERE tenant_id = $1 AND name = $2 AND deleted_at IS NULL",
        )
        .bind(new.tenant_id)
        .bind(&new.name)
        .fetch_optional(uow.conn())
        .await?;

        if existing.is_some() {
            return Err(sqlx::Error::Protocol(format!(
                "a tool named '{}' already exists in this tenant",
                new.name
            )));
        }

        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO tenant_tools \
         (tenant_id, name, description, input_schema, endpoint_url, \
          credential_ciphertext, classification, created_by_membership_id, \
          credential_wrapped_dek, credential_kek_id, credential_kek_version, \
          credential_algorithm) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         RETURNING id",
        )
        .bind(new.tenant_id)
        .bind(&new.name)
        .bind(&new.description)
        .bind(&new.input_schema)
        .bind(&new.endpoint_url)
        .bind(new.credential.as_ref().map(crate::credential::encode))
        .bind(&new.classification)
        .bind(new.created_by_membership_id)
        .bind(new.credential.as_ref().and_then(|c| c.wrapped_dek()))
        .bind(new.credential.as_ref().and_then(|c| c.kek_id()))
        .bind(new.credential.as_ref().and_then(|c| c.kek_version()))
        .bind(new.credential.as_ref().and_then(|c| c.algorithm()))
        .fetch_one(uow.conn())
        .await?;
        Ok(id)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub struct TenantToolPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub input_schema: Option<serde_json::Value>,
    pub endpoint_url: Option<String>,
    pub credential: Option<secrets::StoredSecret>,
    pub classification: Option<String>,
    pub enabled: Option<bool>,
}

pub async fn update_tenant_tool(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    id: Uuid,
    patch: TenantToolPatch,
) -> sqlx::Result<bool> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<bool> = async {
        let rows = sqlx::query(
            "UPDATE tenant_tools SET \
         name = COALESCE($3, name), \
         description = COALESCE($4, description), \
         input_schema = COALESCE($5, input_schema), \
         endpoint_url = COALESCE($6, endpoint_url), \
         credential_ciphertext = COALESCE($7, credential_ciphertext), \
         credential_wrapped_dek = CASE WHEN $7::text IS NULL THEN credential_wrapped_dek ELSE $10 END, \
         credential_kek_id = CASE WHEN $7::text IS NULL THEN credential_kek_id ELSE $11 END, \
         credential_kek_version = CASE WHEN $7::text IS NULL THEN credential_kek_version ELSE $12 END, \
         credential_algorithm = CASE WHEN $7::text IS NULL THEN credential_algorithm ELSE $13 END, \
         classification = COALESCE($8, classification), \
         enabled = COALESCE($9, enabled), \
         updated_at = now() \
         WHERE tenant_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(patch.name)
        .bind(patch.description)
        .bind(patch.input_schema)
        .bind(patch.endpoint_url)
        .bind(patch.credential.as_ref().map(crate::credential::encode))
        .bind(patch.classification)
        .bind(patch.enabled)
        .bind(patch.credential.as_ref().and_then(|c| c.wrapped_dek()))
        .bind(patch.credential.as_ref().and_then(|c| c.kek_id()))
        .bind(patch.credential.as_ref().and_then(|c| c.kek_version()))
        .bind(patch.credential.as_ref().and_then(|c| c.algorithm()))
        .execute(uow.conn())
        .await?;
        Ok(rows.rows_affected() > 0)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

pub async fn soft_delete_tenant_tool(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    id: Uuid,
) -> sqlx::Result<bool> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<bool> = async {
        let rows = sqlx::query(
            "UPDATE tenant_tools SET deleted_at = now(), updated_at = now() \
         WHERE tenant_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(tenant_id)
        .bind(id)
        .execute(uow.conn())
        .await?;
        Ok(rows.rows_affected() > 0)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

#[derive(serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TenantToolRow {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub endpoint_url: String,
    pub classification: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub async fn list_tenant_tools(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
) -> sqlx::Result<Vec<TenantToolRow>> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result = list_tenant_tools_on(uow.conn(), tenant_id).await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

/// [`list_tenant_tools`] on a connection the caller already holds (a Unit of Work for
/// `tenant_id`), for callers that must not take a second pooled connection.
pub async fn list_tenant_tools_on(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
) -> sqlx::Result<Vec<TenantToolRow>> {
    sqlx::query_as::<_, TenantToolRow>(
        "SELECT id, tenant_id, name, description, input_schema, endpoint_url, \
         classification, enabled, created_at, updated_at \
         FROM tenant_tools \
         WHERE tenant_id = $1 AND deleted_at IS NULL \
         ORDER BY name ASC",
    )
    .bind(tenant_id)
    .fetch_all(conn)
    .await
}

pub async fn fetch_tenant_tool_with_credential(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<(TenantToolRow, Option<secrets::StoredSecret>)>> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<Option<(TenantToolRow, Option<secrets::StoredSecret>)>> = async {
        #[derive(sqlx::FromRow)]
        struct TenantToolWithCredential {
            id: Uuid,
            tenant_id: Uuid,
            name: String,
            description: String,
            input_schema: serde_json::Value,
            endpoint_url: String,
            classification: String,
            enabled: bool,
            created_at: DateTime<Utc>,
            updated_at: DateTime<Utc>,
            credential_ciphertext: Option<String>,
            credential_wrapped_dek: Option<Vec<u8>>,
            credential_kek_id: Option<String>,
            credential_kek_version: Option<i32>,
            credential_algorithm: Option<String>,
        }

        let row: Option<TenantToolWithCredential> = sqlx::query_as(
            "SELECT id, tenant_id, name, description, input_schema, endpoint_url, \
         classification, enabled, created_at, updated_at, credential_ciphertext, \
         credential_wrapped_dek, credential_kek_id, credential_kek_version, credential_algorithm \
         FROM tenant_tools \
         WHERE tenant_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(uow.conn())
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        let credential = match r.credential_ciphertext.as_deref() {
            Some(text) => Some(
                crate::credential::decode(
                    text,
                    r.credential_wrapped_dek,
                    r.credential_kek_id,
                    r.credential_kek_version,
                    r.credential_algorithm,
                )
                .map_err(sqlx::Error::Protocol)?,
            ),
            None => None,
        };
        Ok(Some({
            let safe = TenantToolRow {
                id: r.id,
                tenant_id: r.tenant_id,
                name: r.name,
                description: r.description,
                input_schema: r.input_schema,
                endpoint_url: r.endpoint_url,
                classification: r.classification,
                enabled: r.enabled,
                created_at: r.created_at,
                updated_at: r.updated_at,
            };
            (safe, credential)
        }))
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

// ---------------------------------------------------------------------------
// Existing code below
// ---------------------------------------------------------------------------

pub async fn upsert_policy(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    tool_name: &str,
    enabled: bool,
    require_approval: bool,
    updated_by_membership_id: Uuid,
) -> sqlx::Result<()> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<()> = async {
        sqlx::query(
            "INSERT INTO tenant_tool_policies \
         (tenant_id, tool_name, enabled, require_approval, updated_by_membership_id) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (tenant_id, tool_name) \
         DO UPDATE SET \
           enabled = EXCLUDED.enabled, \
           require_approval = EXCLUDED.require_approval, \
           updated_by_membership_id = EXCLUDED.updated_by_membership_id, \
           updated_at = now()",
        )
        .bind(tenant_id)
        .bind(tool_name)
        .bind(enabled)
        .bind(require_approval)
        .bind(updated_by_membership_id)
        .execute(uow.conn())
        .await?;
        Ok(())
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PolicyRow {
    pub tool_name: String,
    pub enabled: bool,
    pub require_approval: bool,
    pub updated_at: DateTime<Utc>,
}

pub async fn list_policies(pool: &sqlx::PgPool, tenant_id: Uuid) -> sqlx::Result<Vec<PolicyRow>> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<Vec<PolicyRow>> = async {
        sqlx::query_as::<_, PolicyRow>(
            "SELECT tool_name, enabled, require_approval, updated_at \
         FROM tenant_tool_policies \
         WHERE tenant_id = $1 \
         ORDER BY tool_name ASC",
        )
        .bind(tenant_id)
        .fetch_all(uow.conn())
        .await
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ToolRequestFullRow {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub conversation_id: Uuid,
    pub generation_id: Uuid,
    pub tool_name: String,
    pub tool_source: String,
    pub tenant_tool_id: Option<Uuid>,
    pub arguments: Value,
    pub status: String,
    pub approval_required: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub chain_index: i16,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub decided_by_membership_id: Option<Uuid>,
    pub decided_at: Option<DateTime<Utc>>,
}

pub struct NewToolRequest {
    pub tenant_id: Uuid,
    pub conversation_id: Uuid,
    pub generation_id: Uuid,
    pub tool_name: String,
    pub tool_source: String,
    pub tenant_tool_id: Option<Uuid>,
    pub arguments: Value,
    pub status: String,
    pub approval_required: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub chain_index: i16,
}

pub async fn insert_request(pool: &sqlx::PgPool, req: NewToolRequest) -> sqlx::Result<Uuid> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, req.tenant_id).await?;
    let result = insert_request_in_tx(uow.conn(), req).await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

/// Inserts a tool request in the caller's transaction, so it commits (or rolls back) with whatever
/// else the caller writes: an approval request and the event that tells people about it, say.
pub async fn insert_request_in_tx(
    conn: &mut sqlx::PgConnection,
    req: NewToolRequest,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO tool_requests \
         (tenant_id, conversation_id, generation_id, tool_name, tool_source, \
          tenant_tool_id, arguments, status, approval_required, expires_at, chain_index) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
         RETURNING id",
    )
    .bind(req.tenant_id)
    .bind(req.conversation_id)
    .bind(req.generation_id)
    .bind(&req.tool_name)
    .bind(&req.tool_source)
    .bind(req.tenant_tool_id)
    .bind(&req.arguments)
    .bind(&req.status)
    .bind(req.approval_required)
    .bind(req.expires_at)
    .bind(req.chain_index)
    .fetch_one(conn)
    .await
}

/// One tool request of a tenant, read in the caller's transaction; `None` when the tenant has no
/// such request.
pub async fn find_request_in_tx(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<ToolRequestFullRow>> {
    sqlx::query_as(
        "SELECT id, tenant_id, conversation_id, generation_id, tool_name, \
         tool_source, tenant_tool_id, arguments, status, approval_required, \
         expires_at, chain_index, started_at, finished_at, result, error, \
         created_at, decided_by_membership_id, decided_at \
         FROM tool_requests WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant_id)
    .fetch_optional(conn)
    .await
}

/// Transition a request from `pending` or `approved` to `executing`.
/// Returns `false` if no row matched (race lost, wrong prior state).
pub async fn mark_executing(pool: &sqlx::PgPool, id: Uuid, tenant_id: Uuid) -> sqlx::Result<bool> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<bool> = async {
        let rows = sqlx::query(
            "UPDATE tool_requests \
         SET status = 'executing', started_at = now() \
         WHERE id = $1 AND tenant_id = $2 AND status IN ('pending', 'approved')",
        )
        .bind(id)
        .bind(tenant_id)
        .execute(uow.conn())
        .await?;
        Ok(rows.rows_affected() > 0)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

/// Transition a request from `executing` to a terminal status with an optional
/// result or error. Sets `finished_at = now()`. Returns `false` if no row
/// matched (race lost, wrong prior state).
pub async fn mark_terminal(
    pool: &sqlx::PgPool,
    id: Uuid,
    tenant_id: Uuid,
    status: &str,
    result: Option<Value>,
    error: Option<String>,
) -> sqlx::Result<bool> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let result: sqlx::Result<bool> = async {
        let rows = sqlx::query(
            "UPDATE tool_requests \
         SET status = $3, result = $4, error = $5, finished_at = now() \
         WHERE id = $1 AND tenant_id = $2 AND status = 'executing'",
        )
        .bind(id)
        .bind(tenant_id)
        .bind(status)
        .bind(result)
        .bind(error)
        .execute(uow.conn())
        .await?;
        Ok(rows.rows_affected() > 0)
    }
    .await;
    if result.is_ok() {
        uow.commit().await?;
    }
    result
}

/// Whether this generation has created a tool request in any state.
pub async fn has_request_for_generation(
    pool: &sqlx::PgPool,
    generation_id: Uuid,
    tenant_id: Uuid,
) -> sqlx::Result<bool> {
    let mut uow = db::UnitOfWork::begin_for_tenant(pool, tenant_id).await?;
    let started = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM tool_requests WHERE tenant_id = $1 AND generation_id = $2)",
    )
    .bind(tenant_id)
    .bind(generation_id)
    .fetch_one(uow.conn())
    .await?;
    uow.commit().await?;
    Ok(started)
}
