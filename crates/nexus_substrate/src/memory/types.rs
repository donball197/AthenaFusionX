use crate::episode::EpisodeContext;
use crate::taint::TaintLabel;
use nexus_search::VectorVault;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Row, SqlitePool};
use std::sync::Arc;

/// Non-silent, idempotent column add. Checks PRAGMA table_info
/// first; runs ALTER only if the column is absent. Every error
/// is propagated: a security migration must not be swallowed
/// by `.ok()`.
fn is_safe_sql_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) async fn ensure_column(
    pool: &SqlitePool,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), sqlx::Error> {
    if !is_safe_sql_ident(table)
        || !is_safe_sql_ident(column)
        || definition.contains(';')
        || definition.contains("--")
        || definition.contains("/*")
    {
        return Err(sqlx::Error::Protocol("unsafe SQL identifier in ensure_column".into()));
    }
    let pragma = format!("PRAGMA table_info({table})");
    let rows = sqlx::query(sqlx::AssertSqlSafe(pragma)).fetch_all(pool).await?;
    let exists = rows.iter().any(|r| {
        let name: String = r.get("name");
        name == column
    });
    if exists {
        return Ok(());
    }
    let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {definition}",);
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// Parse a stored taint label, accepting legacy string values.
pub fn parse_taint(s: &str) -> TaintLabel {
    TaintLabel::from_storage(s)
        .or_else(|| TaintLabel::from_legacy(s))
        // Fail closed: an unreadable label must not look publishable.
        .unwrap_or(TaintLabel::UNTRUSTED_PUBLIC.with_secrecy(crate::taint::Secrecy::Secret))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AgentMemory {
    pub id: i64,
    pub origin: String,
    pub directive: String,
    pub result: String,
    pub taint_label: TaintLabel,
    pub episode: EpisodeContext,
    pub timestamp: String,
}

#[derive(FromRow, Debug, Clone)]
pub struct SutureRecoveryRecord {
    pub vmo_handle_id: i64,
    pub payload_blob: Vec<u8>,
    pub timestamp: i64,
}

/// Report produced by recover_or_abort_orphaned_plans at boot.
#[derive(Debug, Default)]
pub struct RecoveryReport {
    /// Plans whose owner was dead and whose graph was valid. The row has
    /// been marked Aborted (no auto-resume path); the caller should log
    /// these so operators know what was in flight at crash time.
    pub recoverable: Vec<RecoveryRecord>,
    /// Plan IDs that were Active/Suspended and have now been marked Aborted.
    pub aborted: Vec<String>,
    /// Plan IDs whose owner process still exists. These are preserved
    /// regardless of heartbeat age.
    pub skipped_live: Vec<String>,
    /// Live-owner plans whose heartbeat is older than the expected window.
    /// Stale heartbeat is diagnostic; it does not authorize aborting a live owner.
    pub stale_heartbeat: Vec<String>,
}

#[derive(Debug)]
pub struct RecoveryRecord {
    pub id: String,
    pub root_directive: String,
    pub graph_bytes: usize,
}

pub struct MemoryPalace {
    pub pool: SqlitePool,
    pub vault: Arc<Mutex<VectorVault>>,
}

