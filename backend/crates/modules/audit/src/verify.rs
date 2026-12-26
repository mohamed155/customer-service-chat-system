//! Read-only verification for the versioned audit hash chains.

use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;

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
    let chain_keys: Vec<Uuid> = sqlx::query_scalar(
        "SELECT chain_key FROM audit_chain_heads \
         UNION SELECT chain_key FROM audit_chain_links \
         UNION SELECT tenant_id FROM audit_logs WHERE tenant_id IS NOT NULL \
         UNION SELECT '00000000-0000-0000-0000-000000000000'::uuid \
           FROM audit_logs WHERE tenant_id IS NULL ORDER BY 1",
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
        match verify_chain_connection(&mut tx, chain_key).await {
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

fn is_chain_data_error(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database_error) => database_error
            .code()
            .is_some_and(|code| code.starts_with("22") || code.starts_with("XX")),
        sqlx::Error::ColumnDecode { .. } => true,
        _ => false,
    }
}

pub async fn verify_chain_connection(
    connection: &mut PgConnection,
    chain_key: Uuid,
) -> Result<Option<BrokenLink>, sqlx::Error> {
    let mut last_seq = 0_i64;
    let mut previous_hash: Option<Vec<u8>> = None;
    loop {
        let rows = sqlx::query(
            "SELECT l.seq, l.audit_log_id, l.prev_hash, l.hash, l.hash_version, \
                    a.id IS NOT NULL AS audit_row_exists, \
                    CASE WHEN a.id IS NOT NULL AND isfinite(a.created_at) THEN \
                      sha256(COALESCE(l.prev_hash, ''::bytea) || \
                        audit_chain_canonical_v1(a, l.chain_key, l.seq)) IS DISTINCT FROM l.hash \
                      ELSE false END AS hash_mismatch, \
                    a.id IS NOT NULL AND NOT isfinite(a.created_at) AS invalid_timestamp \
               FROM audit_chain_links l LEFT JOIN audit_logs a ON a.id=l.audit_log_id \
              WHERE l.chain_key=$1 AND l.seq>$2 ORDER BY l.seq LIMIT $3",
        )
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

    let head = sqlx::query("SELECT last_seq, last_hash FROM audit_chain_heads WHERE chain_key=$1")
        .bind(chain_key)
        .fetch_optional(&mut *connection)
        .await?;
    // Audit rows without links are scanned through the tenant index predicates directly;
    // COALESCE is deliberately not applied to the tenant_id column.
    let unlinked = if chain_key.is_nil() {
        sqlx::query(
            "SELECT a.id FROM audit_logs a WHERE a.tenant_id IS NULL \
             AND NOT EXISTS (SELECT 1 FROM audit_chain_links l WHERE l.audit_log_id=a.id) \
             ORDER BY a.id LIMIT 1",
        )
        .fetch_optional(&mut *connection)
        .await?
    } else {
        sqlx::query(
            "SELECT a.id FROM audit_logs a WHERE a.tenant_id=$1 \
             AND NOT EXISTS (SELECT 1 FROM audit_chain_links l WHERE l.audit_log_id=a.id) \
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
