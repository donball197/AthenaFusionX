use super::types::{MemoryPalace, RecoveryRecord, RecoveryReport, SutureRecoveryRecord};
use sqlx::Row;

impl MemoryPalace {
    pub async fn save_provenance(
        &self,
        handle: i64,
        payload: Vec<u8>,
        ts: u64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO cognition_provenance (vmo_handle_id, payload_blob, timestamp, thermal_at_suture, reason) VALUES (?, ?, ?, 78.0, 'EMERGENCY_SUTURE')")
            .bind(handle).bind(payload).bind(ts as i64).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn restore_provenance(&self) -> Result<Option<SutureRecoveryRecord>, sqlx::Error> {
        sqlx::query_as::<_, SutureRecoveryRecord>("SELECT vmo_handle_id, payload_blob, timestamp FROM cognition_provenance WHERE reason = 'EMERGENCY_SUTURE' ORDER BY timestamp DESC LIMIT 1")
            .fetch_optional(&self.pool).await
    }

    pub async fn rotate_provenance_ledger(&self, max_retain: u32) -> Result<u64, sqlx::Error> {
        let result = sqlx::query("DELETE FROM cognition_provenance WHERE reason = 'EMERGENCY_SUTURE' AND timestamp < (SELECT MIN(timestamp) FROM (SELECT timestamp FROM cognition_provenance WHERE reason = 'EMERGENCY_SUTURE' ORDER BY timestamp DESC LIMIT ?))")
            .bind(max_retain as i64).execute(&self.pool).await?;
        let rows = result.rows_affected();
        if rows > 0 {
            tracing::warn!(
                "[MEMORY PALACE] Storage rotation complete. Recycled {} stale eMMC rows.",
                rows
            );
        }
        Ok(rows)
    }

    pub async fn upsert_plan_run(
        &self,
        id: &str,
        root_directive: &str,
        graph_json: &str,
        status: &str,
        created_at: i64,
    ) -> Result<(), sqlx::Error> {
        let updated_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let current_pid = std::process::id() as i64;
        sqlx::query(
            "INSERT INTO plan_runs (id, root_directive, graph_json, status, created_at, updated_at, owner_pid, last_heartbeat)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                graph_json=excluded.graph_json,
                status=excluded.status,
                updated_at=excluded.updated_at,
                owner_pid=excluded.owner_pid,
                last_heartbeat=excluded.last_heartbeat",
        )
        .bind(id)
        .bind(root_directive)
        .bind(graph_json)
        .bind(status)
        .bind(created_at)
        .bind(updated_at)
        .bind(current_pid)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Update a plan checkpoint only while its current state is Active.
    ///
    /// Returns false when the plan is missing or has already transitioned
    /// to a terminal/non-Active state.
    pub async fn update_plan_run_checkpoint(
        &self,
        id: &str,
        graph_json: &str,
        status: &str,
        updated_at: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE plan_runs
             SET graph_json = ?, status = ?, updated_at = ?
             WHERE id = ? AND status = 'Active'
               AND ? IN ('Active', 'Completed', 'Aborted')",
        )
        .bind(graph_json)
        .bind(status)
        .bind(updated_at)
        .bind(id)
        .bind(status)
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected() == 1)
    }

    /// Heartbeat-only update: touch last_heartbeat for a still-Active plan.
    /// Never modifies graph_json or status, so a terminal write (Completed/
    /// Aborted) cannot be clobbered by a heartbeat arriving afterward.
    pub async fn heartbeat_plan_run(&self, id: &str) -> Result<(), sqlx::Error> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        sqlx::query(
            "UPDATE plan_runs SET last_heartbeat = ?
             WHERE id = ? AND status = 'Active'",
        )
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Guarded Active -> Aborted for one plan. Never touches terminal rows.
    pub async fn abort_plan_if_active(&self, id: &str) -> Result<bool, sqlx::Error> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let r = sqlx::query(
            "UPDATE plan_runs SET status='Aborted', updated_at=? WHERE id=? AND status='Active'",
        )
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected() == 1)
    }

    /// Abort every non-terminal plan owned by this pid (used on SIGTERM/SIGINT).
    pub async fn abort_plans_owned_by(&self, pid: i64) -> Result<u64, sqlx::Error> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let r = sqlx::query(
            "UPDATE plan_runs SET status='Aborted', updated_at=? WHERE owner_pid=? AND status IN ('Active','Suspended')")
            .bind(now).bind(pid).execute(&self.pool).await?;
        Ok(r.rows_affected())
    }

    /// Boot-time recovery. Replaces the unconditional abort_orphaned_plans.
    ///
    /// For each Active/Suspended row:
    ///   * owner_pid /proc entry exists -> preserve the row, regardless
    ///     of heartbeat age; report stale heartbeat separately.
    ///   * otherwise -> treat the owner as absent, record a non-empty
    ///     parseable graph as recoverable, and mark the row Aborted.
    ///
    /// No auto-resume path exists yet.
    pub async fn recover_or_abort_orphaned_plans(&self) -> Result<RecoveryReport, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        let rows = sqlx::query(
            "SELECT id, root_directive, graph_json, status, owner_pid, last_heartbeat
             FROM plan_runs WHERE status IN ('Active', 'Suspended')
             ORDER BY updated_at ASC",
        )
        .fetch_all(&mut *tx)
        .await?;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        const LIVE_HEARTBEAT_WINDOW_SECS: i64 = 300;

        let mut report = RecoveryReport::default();
        for row in rows {
            let id: String = row.get("id");
            let root_directive: String = row.get("root_directive");
            let graph_json: String = row.get("graph_json");
            let owner_pid: Option<i64> = row.try_get("owner_pid").ok().flatten();
            let last_heartbeat: i64 = row.try_get("last_heartbeat").unwrap_or(0);

            let owner_alive = owner_pid
                .map(|pid| pid > 0 && std::path::Path::new(&format!("/proc/{}", pid)).exists())
                .unwrap_or(false);
            let heartbeat_stale = last_heartbeat <= 0
                || now.saturating_sub(last_heartbeat) >= LIVE_HEARTBEAT_WINDOW_SECS;

            // Process existence takes precedence over heartbeat age. A slow,
            // paused, or delayed live owner must not have its plan aborted.
            if owner_alive {
                report.skipped_live.push(id.clone());
                if heartbeat_stale {
                    report.stale_heartbeat.push(id);
                }
                continue;
            }

            let graph_valid = !graph_json.is_empty()
                && graph_json != "null"
                && serde_json::from_str::<serde_json::Value>(&graph_json).is_ok();
            if graph_valid {
                report.recoverable.push(RecoveryRecord {
                    id: id.clone(),
                    root_directive: root_directive.clone(),
                    graph_bytes: graph_json.len(),
                });
            }

            let result = sqlx::query(
                "UPDATE plan_runs
                 SET status = 'Aborted', updated_at = ?
                 WHERE id = ?
                   AND status IN ('Active', 'Suspended')",
            )
            .bind(now)
            .bind(&id)
            .execute(&mut *tx)
            .await?;

            // Only report an abort if this transaction actually changed
            // an Active/Suspended row.
            if result.rows_affected() == 1 {
                report.aborted.push(id);
            }
        }

        tx.commit().await?;
        Ok(report)
    }

    pub async fn abort_orphaned_plans(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            "UPDATE plan_runs SET status = 'Aborted' WHERE status IN ('Active', 'Suspended')",
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Prune stale Completed/Aborted plan_runs beyond `max_retain`.
    /// Never removes Active or Suspended plans.
    pub async fn prune_terminal_plan_runs(&self, max_retain: u32) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            "DELETE FROM plan_runs
             WHERE status IN ('Completed', 'Aborted')
               AND id NOT IN (
                   SELECT id FROM plan_runs
                   WHERE status IN ('Completed', 'Aborted')
                   ORDER BY updated_at DESC, rowid DESC
                   LIMIT ?
               )",
        )
        .bind(max_retain as i64)
        .execute(&self.pool)
        .await?;
        let pruned = res.rows_affected();
        if pruned > 0 {
            tracing::info!(
                "[MEMORY PALACE] Pruned {} terminal plan_runs (keep {}).",
                pruned,
                max_retain
            );
        }
        Ok(pruned)
    }
    pub async fn recover_active_plans(&self) -> Result<Vec<(String, String, String)>, sqlx::Error> {
        let rows = sqlx::query("SELECT id, root_directive, graph_json FROM plan_runs WHERE status IN ('Active', 'Suspended') ORDER BY updated_at ASC")
            .fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.get("id"), row.get("root_directive"), row.get("graph_json")))
            .collect())
    }
}
