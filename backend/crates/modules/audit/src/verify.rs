//! Read-only verification for the versioned audit hash chains.

use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;

/// Canonical hash-v1 JSON bytes, kept here so verification cannot call a replaceable SQL function.
pub const CANONICAL_V1_SQL: &str = "convert_to(jsonb_build_array( \
    a.id, a.actor_user_id, a.action, a.resource_type, a.resource_id, a.tenant_id, \
    a.platform_access_session_id, a.details, \
    (extract(epoch FROM a.created_at) * 1000000)::bigint, l.chain_key, l.seq)::text, 'UTF8')";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenLink {
    pub chain_key: Uuid,
    pub seq: Option<i64>,
    pub audit_row_id: Option<Uuid>,
    pub reason: &'static str,
}

#[derive(Debug)]
pub struct VerificationError {
    pub broken: Vec<BrokenLink>,
    pub source: sqlx::Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainCheckpoint {
    pub chain_key: Uuid,
    pub last_seq: i64,
    pub last_hash: Vec<u8>,
}

/// Breaks were found but the scan stopped early, so it does not count as a completed run.
pub const EXIT_BROKEN_INCOMPLETE: i32 = 3;

/// Command exit contract: 0 clean, 1 broken, 2 could not run, 3 broken and incomplete.
pub fn exit_code(broken_count: Option<usize>) -> i32 {
    match broken_count {
        Some(0) => 0,
        Some(_) => 1,
        None => 2,
    }
}

/// Verifies every chain key present in any of the three chain data sets.
/// Each chain uses its own repeatable-read, read-only snapshot and bounded pages.
pub async fn verify_chains(pool: &PgPool) -> Result<Vec<BrokenLink>, VerificationError> {
    verify_with_checkpoints(pool, &[]).await
}

/// Verifies current chains and compares them with off-host chain-head checkpoints.
pub async fn verify_with_checkpoints(
    pool: &PgPool,
    checkpoints: &[ChainCheckpoint],
) -> Result<Vec<BrokenLink>, VerificationError> {
    let mut broken = Vec::new();
    let mut discovery = pool.begin().await.map_err(|source| VerificationError {
        broken: broken.clone(),
        source,
    })?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *discovery)
        .await
        .map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?;
    sqlx::query("SET LOCAL ROLE app_platform")
        .execute(&mut *discovery)
        .await
        .map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?;
    pin_name_resolution(&mut discovery)
        .await
        .map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?;
    if chain_schema_altered(&mut discovery)
        .await
        .map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?
    {
        broken.push(schema_altered());
        return Ok(broken);
    }
    let chain_keys: Vec<Uuid> = sqlx::query_scalar(
        "SELECT chain_key FROM ONLY audit.audit_chain_heads \
         UNION SELECT chain_key FROM ONLY audit.audit_chain_links \
         UNION SELECT tenant_id FROM ONLY public.audit_logs WHERE tenant_id IS NOT NULL \
         UNION SELECT '00000000-0000-0000-0000-000000000000'::uuid \
           FROM ONLY public.audit_logs WHERE tenant_id IS NULL \
         UNION SELECT unnest($1::uuid[]) ORDER BY 1",
    )
    .bind(
        checkpoints
            .iter()
            .map(|checkpoint| checkpoint.chain_key)
            .collect::<Vec<_>>(),
    )
    .fetch_all(&mut *discovery)
    .await
    .map_err(|source| VerificationError {
        broken: broken.clone(),
        source,
    })?;
    discovery
        .commit()
        .await
        .map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?;

    for chain_key in chain_keys {
        let mut tx = pool.begin().await.map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|source| VerificationError {
                broken: broken.clone(),
                source,
            })?;
        sqlx::query("SET LOCAL ROLE app_platform")
            .execute(&mut *tx)
            .await
            .map_err(|source| VerificationError {
                broken: broken.clone(),
                source,
            })?;
        pin_name_resolution(&mut tx)
            .await
            .map_err(|source| VerificationError {
                broken: broken.clone(),
                source,
            })?;
        if chain_schema_altered(&mut tx)
            .await
            .map_err(|source| VerificationError {
                broken: broken.clone(),
                source,
            })?
        {
            broken.push(schema_altered());
            return Ok(broken);
        }
        let chain_checkpoints = checkpoints
            .iter()
            .filter(|entry| entry.chain_key == chain_key)
            .collect::<Vec<_>>();
        match verify_chain_connection_with_checkpoints(&mut tx, chain_key, &chain_checkpoints).await
        {
            Ok(Some(issue)) => broken.push(issue),
            Ok(None) => {}
            Err(source) if is_chain_data_error(&source) => {
                tx.rollback().await.map_err(|source| VerificationError {
                    broken: broken.clone(),
                    source,
                })?;
                broken.push(BrokenLink {
                    chain_key,
                    seq: None,
                    audit_row_id: None,
                    reason: "chain could not be verified",
                });
                continue;
            }
            Err(source) => {
                let _ = tx.rollback().await;
                return Err(VerificationError { broken, source });
            }
        }
        tx.commit().await.map_err(|source| VerificationError {
            broken: broken.clone(),
            source,
        })?;
    }
    Ok(broken)
}

pub async fn verify_chain_connection_with_checkpoints(
    connection: &mut PgConnection,
    chain_key: Uuid,
    checkpoints: &[&ChainCheckpoint],
) -> Result<Option<BrokenLink>, sqlx::Error> {
    let local_issue = verify_chain_connection(connection, chain_key).await?;
    if local_issue.is_some() {
        return Ok(local_issue);
    }
    for checkpoint in checkpoints {
        let saved_link: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT hash FROM ONLY audit.audit_chain_links WHERE chain_key=$1 AND seq=$2",
        )
        .bind(chain_key)
        .bind(checkpoint.last_seq)
        .fetch_optional(&mut *connection)
        .await?;
        let reason = match saved_link {
            None => Some(
                if sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM ONLY audit.audit_chain_links WHERE chain_key=$1)",
                )
                .bind(chain_key)
                .fetch_one(&mut *connection)
                .await?
                {
                    "checkpoint tail is missing"
                } else {
                    "checkpoint chain is missing"
                },
            ),
            Some(hash) if hash != checkpoint.last_hash => Some("checkpoint hash mismatch"),
            _ => None,
        };
        if let Some(reason) = reason {
            return Ok(Some(BrokenLink {
                chain_key,
                seq: Some(checkpoint.last_seq),
                audit_row_id: None,
                reason,
            }));
        }
    }
    Ok(None)
}

fn schema_altered() -> BrokenLink {
    BrokenLink {
        chain_key: Uuid::nil(),
        seq: None,
        audit_row_id: None,
        reason: "chain tables were altered",
    }
}

fn is_chain_data_error(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database_error) => database_error
            .code()
            .is_some_and(|code| code.starts_with("22") || code.starts_with("XX")),
        sqlx::Error::ColumnDecode { .. } => true,
        _ => false,
    }
}

/// The verifier connects as `app_owner`, which can create functions, operators and views. Resolve
/// every name from `pg_catalog` (tables are schema-qualified) and refuse to read through a view, so
/// none of them can stand in for a built-in or a chain table.
pub async fn pin_name_resolution(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SET LOCAL search_path = pg_catalog, pg_temp")
        .execute(&mut *connection)
        .await?;
    sqlx::query("SET LOCAL restrict_nonsystem_relation_kind = 'view, foreign-table'")
        .execute(&mut *connection)
        .await?;
    // Held to the end of the transaction, so no table can be renamed or retyped between the check
    // and the reads. It takes no snapshot. A child table can still be attached: reads use ONLY.
    sqlx::query(
        "LOCK TABLE ONLY public.audit_logs, ONLY audit.audit_chain_links, \
         ONLY audit.audit_chain_heads IN ACCESS SHARE MODE",
    )
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Columns the verifier reads, with the built-in type each must have.
const CHAIN_COLUMNS: &str = "\
    ('audit_logs','id','uuid'), ('audit_logs','actor_user_id','uuid'), \
    ('audit_logs','action','text'), ('audit_logs','resource_type','text'), \
    ('audit_logs','resource_id','text'), ('audit_logs','tenant_id','uuid'), \
    ('audit_logs','details','jsonb'), ('audit_logs','created_at','timestamptz'), \
    ('audit_logs','platform_access_session_id','uuid'), \
    ('audit_chain_links','chain_key','uuid'), ('audit_chain_links','seq','int8'), \
    ('audit_chain_links','audit_log_id','uuid'), ('audit_chain_links','prev_hash','bytea'), \
    ('audit_chain_links','hash','bytea'), ('audit_chain_links','hash_version','int2'), \
    ('audit_chain_heads','chain_key','uuid'), ('audit_chain_heads','last_seq','int8'), \
    ('audit_chain_heads','last_hash','bytea')";

/// The schema owner can swap a chain table for a view, give a column a type of its own (with its own
/// casts and output), or attach a child table that some readers include and others do not. Any of
/// these makes what is read untrustworthy, so it is reported as tampering.
pub async fn chain_schema_altered(connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS ( \
           SELECT 1 FROM (VALUES {CHAIN_COLUMNS}) AS expected(table_name, column_name, type_name) \
           LEFT JOIN pg_catalog.pg_class c \
             ON c.relnamespace = CASE WHEN expected.table_name = 'audit_logs' \
                                      THEN 'public'::pg_catalog.regnamespace \
                                      ELSE 'audit'::pg_catalog.regnamespace END \
            AND c.relname = expected.table_name AND c.relkind = 'r' \
           LEFT JOIN pg_catalog.pg_attribute a \
             ON a.attrelid = c.oid AND a.attname = expected.column_name AND NOT a.attisdropped \
           LEFT JOIN pg_catalog.pg_type t \
             ON t.oid = a.atttypid AND t.typnamespace = 'pg_catalog'::pg_catalog.regnamespace \
           WHERE t.typname IS DISTINCT FROM expected.type_name \
              OR EXISTS (SELECT 1 FROM pg_catalog.pg_inherits i WHERE i.inhparent = c.oid) \
              OR (expected.table_name <> 'audit_logs' AND pg_catalog.pg_get_userbyid(c.relowner) <> 'app_audit') \
              OR NOT EXISTS (SELECT 1 FROM pg_catalog.pg_namespace n \
                             WHERE n.nspname = 'audit' AND pg_catalog.pg_get_userbyid(n.nspowner) = 'app_audit'))"
    )))
    .fetch_one(connection)
    .await
}

pub async fn verify_chain_connection(
    connection: &mut PgConnection,
    chain_key: Uuid,
) -> Result<Option<BrokenLink>, sqlx::Error> {
    let mut last_seq = 0_i64;
    let mut previous_hash: Option<Vec<u8>> = None;
    loop {
        let query = format!(
            "SELECT l.seq, l.audit_log_id, l.prev_hash, l.hash, l.hash_version, \
                    a.id IS NOT NULL AS audit_row_exists, \
                    CASE WHEN a.id IS NOT NULL AND isfinite(a.created_at) THEN \
                      sha256(COALESCE(l.prev_hash, ''::bytea) || {CANONICAL_V1_SQL}) \
                        IS DISTINCT FROM l.hash \
                      ELSE false END AS hash_mismatch, \
                    a.id IS NOT NULL AND NOT isfinite(a.created_at) AS invalid_timestamp \
               FROM ONLY audit.audit_chain_links l LEFT JOIN ONLY public.audit_logs a ON a.id=l.audit_log_id \
              WHERE l.chain_key=$1 AND l.seq>$2 ORDER BY l.seq LIMIT $3"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(chain_key)
            .bind(last_seq)
            .bind(PAGE_SIZE)
            .fetch_all(&mut *connection)
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let seq: i64 = row.try_get("seq")?;
            let audit_row_id: Uuid = row.try_get("audit_log_id")?;
            let prev_hash: Option<Vec<u8>> = row.try_get("prev_hash")?;
            let hash: Vec<u8> = row.try_get("hash")?;
            let hash_version: i16 = row.try_get("hash_version")?;
            let exists: bool = row.try_get("audit_row_exists")?;
            let hash_mismatch: bool = row.try_get("hash_mismatch")?;
            let invalid_timestamp: bool = row.try_get("invalid_timestamp")?;
            let reason = if !exists {
                Some("audit row missing")
            } else if invalid_timestamp {
                Some("audit row has an invalid timestamp")
            } else if hash_version != 1 {
                Some("unsupported hash version")
            } else if seq != last_seq + 1 {
                Some(if last_seq == 0 {
                    "chain does not start at sequence 1"
                } else {
                    "sequence gap"
                })
            } else if prev_hash != previous_hash {
                Some("previous hash mismatch")
            } else if hash_mismatch {
                Some("recomputed hash mismatch")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok(Some(BrokenLink {
                    chain_key,
                    seq: Some(seq),
                    audit_row_id: Some(audit_row_id),
                    reason,
                }));
            }
            last_seq = seq;
            previous_hash = Some(hash);
        }
    }

    let head = sqlx::query(
        "SELECT last_seq, last_hash FROM ONLY audit.audit_chain_heads WHERE chain_key=$1",
    )
    .bind(chain_key)
    .fetch_optional(&mut *connection)
    .await?;
    // Audit rows without links are scanned through the tenant index predicates directly;
    // COALESCE is deliberately not applied to the tenant_id column.
    let unlinked = if chain_key.is_nil() {
        sqlx::query(
            "SELECT a.id FROM ONLY public.audit_logs a WHERE a.tenant_id IS NULL \
             AND NOT EXISTS (SELECT 1 FROM ONLY audit.audit_chain_links l WHERE l.audit_log_id=a.id) \
             ORDER BY a.id LIMIT 1",
        )
        .fetch_optional(&mut *connection)
        .await?
    } else {
        sqlx::query(
            "SELECT a.id FROM ONLY public.audit_logs a WHERE a.tenant_id=$1 \
             AND NOT EXISTS (SELECT 1 FROM ONLY audit.audit_chain_links l WHERE l.audit_log_id=a.id) \
             ORDER BY a.id LIMIT 1",
        )
        .bind(chain_key)
        .fetch_optional(&mut *connection)
        .await?
    };
    if let Some(row) = unlinked {
        let id: Uuid = row.try_get("id")?;
        return Ok(Some(BrokenLink {
            chain_key,
            seq: None,
            audit_row_id: Some(id),
            reason: "audit row has no link",
        }));
    }

    let head_issue = match head {
        Some(row) => {
            let head_seq: i64 = row.try_get("last_seq")?;
            let head_hash: Option<Vec<u8>> = row.try_get("last_hash")?;
            (head_seq != last_seq || head_hash != previous_hash)
                .then_some((head_seq.max(last_seq).max(1), "chain head mismatch"))
        }
        None => (last_seq != 0).then_some((last_seq.max(1), "chain head missing")),
    };
    if let Some((seq, reason)) = head_issue {
        return Ok(Some(BrokenLink {
            chain_key,
            seq: Some(seq),
            audit_row_id: None,
            reason,
        }));
    }
    Ok(None)
}
