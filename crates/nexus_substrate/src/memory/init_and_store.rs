use super::types::{ensure_column, parse_taint, MemoryPalace};
use crate::episode::EpisodeContext;
use crate::taint::TaintLabel;
use nexus_search::VectorVault;
use parking_lot::Mutex;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Executor, Row};
use std::path::Path;
use std::sync::Arc;

impl MemoryPalace {
    pub async fn new(db_path: &str) -> Result<Self, sqlx::Error> {
        let t0 = std::time::Instant::now();
        if !Path::new(db_path).exists() {
            std::fs::File::create(db_path).ok();
        }
        let connect_options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(db_path)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .pragma("cache_size", "-16000");

        let pool =
            SqlitePoolOptions::new().max_connections(5).connect_with(connect_options).await?;
        println!("[PALACE TIMING] Pool connected at +{:?}", t0.elapsed());

        let vault = Arc::new(Mutex::new(VectorVault::new(crate::vector_bridge::EMBEDDING_DIM, 4)));

        let palace = Self { pool, vault };
        palace.init_full_schema().await?;
        println!("[PALACE TIMING] Schema init at +{:?}", t0.elapsed());
        palace.hydrate_vault().await?;
        println!("[PALACE TIMING] Vault hydrated at +{:?}", t0.elapsed());

        Ok(palace)
    }

    pub(super) async fn hydrate_vault(&self) -> Result<(), sqlx::Error> {
        let rows = sqlx::query(
            "SELECT id, embedding FROM neural_context WHERE embedding IS NOT NULL AND embedding_status = 'ready' AND embedding_model = ? ORDER BY id ASC",
        )
        .bind(crate::vector_bridge::EMBEDDING_MODEL)
        .fetch_all(&self.pool)
        .await?;

        let count = rows.len();
        if count > 0 {
            let mut batch: Vec<(u64, Vec<f32>)> = Vec::with_capacity(count);
            for row in rows {
                let id: i64 = row.get("id");
                let emb_str: Option<String> = row.get("embedding");
                if let Some(s) = emb_str {
                    match serde_json::from_str::<Vec<f32>>(&s) {
                        Ok(vec) if vec.len() == crate::vector_bridge::EMBEDDING_DIM => {
                            batch.push((id as u64, vec));
                        }
                        Ok(vec) => {
                            tracing::warn!(
                                "[MEMORY PALACE] Skipping vector id {}: expected {} dimensions, got {}",
                                id,
                                crate::vector_bridge::EMBEDDING_DIM,
                                vec.len()
                            );
                        }
                        Err(e) => {
                            tracing::warn!(
                                "[MEMORY PALACE] Skipping malformed embedding for id {}: {}",
                                id,
                                e
                            );
                        }
                    }
                }
            }
            // turbovec recomputes its codebook on every add() (~200ms), so load in chunks.
            let mut vault_guard = self.vault.lock();
            for chunk in batch.chunks(256) {
                if let Err(e) = vault_guard.commit_batch(chunk) {
                    tracing::warn!("[MEMORY PALACE] Batch hydrate failed: {}", e);
                }
            }
            tracing::info!(
                "[MEMORY PALACE] Scalable Vector Vault hydrated with {} strands.",
                count
            );
        }
        Ok(())
    }

    pub async fn init_full_schema(&self) -> Result<(), sqlx::Error> {
        self.pool
            .execute(
                "CREATE TABLE IF NOT EXISTS neural_context (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    origin TEXT NOT NULL,
                    directive TEXT NOT NULL,
                    result TEXT NOT NULL,
                    embedding TEXT,
                    taint_label TEXT NOT NULL DEFAULT 'I:0,S:0,E:0',
                    timestamp DATETIME DEFAULT CURRENT_TIMESTAMP
                );",
            )
            .await?;

        // ⚡ SAFE SCHEMA MIGRATION: Upgrades existing DBs dynamically
        self.pool
            .execute("ALTER TABLE neural_context ADD COLUMN taint_label TEXT NOT NULL DEFAULT 'I:0,S:0,E:0';")
            .await
            .ok();

        // Migrate legacy string labels to the packed encoding.
        self.pool
            .execute(
                "UPDATE neural_context\n                 SET taint_label = CASE taint_label\n                     WHEN 'Untrusted' THEN 'I:0,S:0,E:0'\n                     WHEN 'Observed'  THEN 'I:1,S:1,E:0'\n                     WHEN 'Mutated'   THEN 'I:1,S:1,E:1'\n                     WHEN 'Internal'  THEN 'I:2,S:1,E:2'\n                     ELSE taint_label\n                 END\n                 WHERE taint_label IN ('Untrusted', 'Observed', 'Mutated', 'Internal');",
            )
            .await?;

        // Episode provenance columns. Nullable: legacy rows have
        // NULL, meaning "episode unknown". No existing row is
        // modified or deleted by this migration.
        ensure_column(&self.pool, "neural_context", "plan_id", "TEXT NULL").await?;
        ensure_column(&self.pool, "neural_context", "task_id", "TEXT NULL").await?;
        ensure_column(&self.pool, "neural_context", "session_id", "TEXT NULL").await?;
        ensure_column(&self.pool, "neural_context", "mission_id", "TEXT NULL").await?;
        ensure_column(
            &self.pool,
            "neural_context",
            "embedding_status",
            "TEXT NOT NULL DEFAULT 'pending'",
        )
        .await?;
        ensure_column(&self.pool, "neural_context", "embedding_model", "TEXT NULL").await?;
        ensure_column(&self.pool, "neural_context", "embedding_error", "TEXT NULL").await?;
        ensure_column(
            &self.pool,
            "neural_context",
            "embedding_attempts",
            "INTEGER NOT NULL DEFAULT 0",
        )
        .await?;

        self.pool
            .execute(
                "CREATE VIRTUAL TABLE IF NOT EXISTS memory_search USING fts5(
                    directive, result, content='neural_context', content_rowid='id'
                );",
            )
            .await?;

        self.pool
            .execute(
                "CREATE TABLE IF NOT EXISTS system_insights (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    summary TEXT NOT NULL,
                    timestamp DATETIME DEFAULT CURRENT_TIMESTAMP
                );",
            )
            .await?;

        self.pool
            .execute(
                "CREATE TABLE IF NOT EXISTS cognition_provenance (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    vmo_handle_id INTEGER NOT NULL,
                    payload_blob BLOB NOT NULL,
                    timestamp INTEGER NOT NULL,
                    thermal_at_suture REAL,
                    reason TEXT NOT NULL
                );",
            )
            .await?;
        ensure_column(
            &self.pool,
            "cognition_provenance",
            "taint_label",
            "TEXT NOT NULL DEFAULT 'I:2,S:1,E:2'",
        )
        .await?;

        self.pool
            .execute(
                "CREATE TABLE IF NOT EXISTS plan_runs (
                    id TEXT PRIMARY KEY,
                    root_directive TEXT NOT NULL,
                    graph_json TEXT NOT NULL,
                    status TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );",
            )
            .await?;

        self.pool
            .execute("ALTER TABLE plan_runs ADD COLUMN root_directive TEXT NOT NULL DEFAULT '';")
            .await
            .ok();
        self.pool
            .execute("ALTER TABLE plan_runs ADD COLUMN graph_json TEXT NOT NULL DEFAULT '';")
            .await
            .ok();

        ensure_column(
            &self.pool,
            "plan_runs",
            "taint_label",
            "TEXT NOT NULL DEFAULT 'I:2,S:1,E:2'",
        )
        .await?;

        ensure_column(&self.pool, "plan_runs", "owner_pid", "INTEGER").await?;
        ensure_column(&self.pool, "plan_runs", "last_heartbeat", "INTEGER NOT NULL DEFAULT 0")
            .await?;

        Ok(())
    }

    /// Backwards-compatible entry point. Episode defaults to
    /// all-NULL ("episode unknown"). Prefer store_memory_with_episode
    /// at call sites that know their plan/task/session/mission.
    pub async fn store_memory(
        &self,
        origin: &str,
        directive: &str,
        result: &str,
        taint_label: TaintLabel,
        embedding: Option<Vec<f32>>,
    ) -> Result<(), sqlx::Error> {
        self.store_memory_with_episode(
            origin,
            directive,
            result,
            taint_label,
            embedding,
            &EpisodeContext::default(),
        )
        .await
    }

    pub async fn store_memory_with_episode(
        &self,
        origin: &str,
        directive: &str,
        result: &str,
        taint_label: TaintLabel,
        embedding: Option<Vec<f32>>,
        episode: &EpisodeContext,
    ) -> Result<(), sqlx::Error> {
        // Deduplication: Check if most recent entry for (origin, directive) has identical content
        let existing = sqlx::query(
            "SELECT id, result, taint_label, embedding_status FROM neural_context WHERE origin = ? AND directive = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(origin)
        .bind(directive)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = existing {
            let prev_result: String = row.get("result");
            if prev_result == result {
                let existing_id: i64 = row.get("id");
                let prev_raw: String = row.get("taint_label");
                let prev = parse_taint(&prev_raw);
                let merged = prev.join(taint_label);
                if merged != prev {
                    sqlx::query("UPDATE neural_context SET taint_label = ? WHERE id = ?")
                        .bind(merged.to_storage())
                        .bind(existing_id)
                        .execute(&self.pool)
                        .await?;
                }
                sqlx::query("UPDATE neural_context SET timestamp = CURRENT_TIMESTAMP WHERE id = ?")
                    .bind(existing_id)
                    .execute(&self.pool)
                    .await?;
                let prev_status: String = row.get("embedding_status");
                let upgrade = if prev_status != "ready" {
                    embedding.as_ref().filter(|v| v.len() == crate::vector_bridge::EMBEDDING_DIM)
                } else {
                    None
                };
                if let Some(vec) = upgrade {
                    let emb_json = serde_json::to_string(vec).unwrap_or_default();
                    sqlx::query("UPDATE neural_context SET embedding = ?, embedding_status = 'ready', embedding_model = ?, embedding_error = NULL WHERE id = ?")
                        .bind(emb_json)
                        .bind(crate::vector_bridge::EMBEDDING_MODEL)
                        .bind(existing_id)
                        .execute(&self.pool)
                        .await?;
                    let mut vault = self.vault.lock();
                    if let Err(e) = vault.commit_state(existing_id as u64, vec) {
                        tracing::error!(
                            "[MEMORY PALACE] Vector index commit failed for memory id {}: {}",
                            existing_id,
                            e
                        );
                    }
                }
                return Ok(());
            }
        }

        if let Some(ref vec) = embedding {
            if vec.len() != crate::vector_bridge::EMBEDDING_DIM {
                return Err(sqlx::Error::Protocol(format!(
                    "Embedding dimension mismatch: expected {}, got {}",
                    crate::vector_bridge::EMBEDDING_DIM,
                    vec.len()
                )));
            }
        }

        let emb_str = embedding.as_ref().map(|v| serde_json::to_string(v).unwrap_or_default());
        let emb_status = if emb_str.is_some() { "ready" } else { "pending" };
        let emb_model: Option<&str> =
            emb_str.as_ref().map(|_| crate::vector_bridge::EMBEDDING_MODEL);
        let mut tx = self.pool.begin().await?;

        let res = sqlx::query(
            "INSERT INTO neural_context (origin, directive, result, embedding, taint_label, plan_id, task_id, session_id, mission_id, embedding_status, embedding_model) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(origin)
        .bind(directive)
        .bind(result)
        .bind(emb_str)
        .bind(taint_label.to_storage())
        .bind(episode.plan_id.as_deref())
        .bind(episode.task_id.as_deref())
        .bind(episode.session_id.as_deref())
        .bind(episode.mission_id.as_deref())
        .bind(emb_status)
        .bind(emb_model)
        .execute(&mut *tx)
        .await?;
        let row_id = res.last_insert_rowid();

        sqlx::query("INSERT INTO memory_search (rowid, directive, result) VALUES (?, ?, ?)")
            .bind(row_id)
            .bind(directive)
            .bind(result)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;

        if let Some(vec) = embedding {
            let mut vault = self.vault.lock();
            if let Err(e) = vault.commit_state(row_id as u64, &vec) {
                tracing::error!(
                    "[MEMORY PALACE] Vector index commit failed for memory id {}: {}",
                    row_id,
                    e
                );
            }
        }

        Ok(())
    }

    pub async fn store_insight(&self, summary: &str) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO system_insights (summary) VALUES (?)")
            .bind(summary)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

}
