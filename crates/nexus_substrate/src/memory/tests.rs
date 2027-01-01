pub use crate::episode::{EpisodeContext, RecallScope};
pub use crate::taint::TaintLabel;
pub use nexus_search::VectorVault;
pub use parking_lot::Mutex;
pub use sqlx::sqlite::SqlitePoolOptions;
pub use std::sync::Arc;
pub use super::*;

#[cfg(test)]
mod parse_taint_tests {
    use super::*;
    use crate::taint::{FlowPolicy, Secrecy};

    #[test]
    fn unparseable_label_fails_closed_on_secrecy() {
        let t = parse_taint("garbage");
        assert_eq!(t.secrecy, Secrecy::Secret);
        assert!(t.flow_to(FlowPolicy::PUBLIC_SINK).is_err());
    }

    #[test]
    fn legacy_and_packed_labels_still_parse() {
        assert_eq!(parse_taint("Untrusted"), TaintLabel::UNTRUSTED_PUBLIC);
        assert_eq!(parse_taint(&TaintLabel::MUTATED.to_storage()), TaintLabel::MUTATED);
    }
}

#[cfg(test)]
mod scoped_recall_tests {
    use crate::taint::{FlowPolicy, TaintLabel};

    #[test]
    fn untrusted_rejected_by_internal_sink() {
        // If the variant name differs in your tree, adjust to your
        // strictest label. The important assertion is that a strict
        // prompt-sink policy rejects it.
        assert!(TaintLabel::UNTRUSTED_PUBLIC.flow_to(FlowPolicy::INTERNAL_SINK).is_err());
        // Guard against a pathological `flow_to` that rejects everything.
        assert!(TaintLabel::INTERNAL.flow_to(FlowPolicy::INTERNAL_SINK).is_ok());
    }
}

#[cfg(test)]
mod scoped_recall_e2e_tests {
    use super::*;
    use crate::taint::{FlowPolicy, TaintLabel};
    use crate::vector_bridge::EMBEDDING_DIM;

    fn temp_db_path() -> std::path::PathBuf {
        let nanos =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("mp_e2e_{}_{}.db", std::process::id(), nanos))
    }

    fn cleanup(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    /// The property under test: a stored row tagged UNTRUSTED_PUBLIC must not
    /// survive a prompt-bound recall under FlowPolicy::INTERNAL_SINK.
    #[tokio::test]
    async fn untrusted_row_excluded_from_internal_sink_recall() {
        // :memory: is unsafe: max_connections(5) means each pool connection
        // gets its own DB, so schema/inserts land in one connection and
        // queries in another. Use a temp file.
        let db = temp_db_path();
        cleanup(&db);

        let palace = MemoryPalace::new(db.to_str().unwrap()).await.expect("open palace");

        let emb_internal = vec![1.0f32; EMBEDDING_DIM];
        let mut emb_untrusted = vec![1.0f32; EMBEDDING_DIM];
        emb_untrusted[0] = 0.5;

        palace
            .store_memory(
                "test",
                "untrusted-key",
                "[UNTRUSTED_MARKER] attacker-controlled content",
                TaintLabel::UNTRUSTED_PUBLIC,
                Some(emb_untrusted),
            )
            .await
            .expect("store untrusted");

        palace
            .store_memory(
                "test",
                "internal-key",
                "[INTERNAL_MARKER] trusted content",
                TaintLabel::INTERNAL,
                Some(emb_internal.clone()),
            )
            .await
            .expect("store internal");

        // Sanity: both rows must be candidates before the scoped filter.
        let all = palace.semantic_search(&emb_internal, 10).await.expect("unscoped recall");
        assert_eq!(
            all.len(),
            2,
            "both rows must be candidates before the scoped filter; got {} rows — \
             store_memory may not be committing to the vault",
            all.len()
        );

        let scoped = palace
            .semantic_search_taint_scoped(&emb_internal, 10, FlowPolicy::INTERNAL_SINK)
            .await
            .expect("scoped recall");

        assert_eq!(
            scoped.len(),
            1,
            "untrusted row must be filtered out; got {} rows: {:?}",
            scoped.len(),
            scoped.iter().map(|m| &m.result).collect::<Vec<_>>()
        );
        assert!(
            scoped[0].result.contains("[INTERNAL_MARKER]"),
            "surviving row must be the internal one; got {:?}",
            scoped[0].result
        );
        assert!(
            !scoped.iter().any(|m| m.result.contains("[UNTRUSTED_MARKER]")),
            "untrusted marker leaked past INTERNAL_SINK"
        );

        drop(palace);
        cleanup(&db);
    }

    #[tokio::test]
    async fn hybrid_search_fuses_fts5_and_vector_respecting_taint() {
        let db = temp_db_path();
        cleanup(&db);
        let palace = MemoryPalace::new(db.to_str().unwrap()).await.expect("open");

        let mut vec_query = vec![0.0f32; EMBEDDING_DIM];
        vec_query[0] = 1.0;

        let mut vec_both = vec![0.0f32; EMBEDDING_DIM];
        vec_both[0] = 0.9;
        let mut vec_lex_only = vec![0.0f32; EMBEDDING_DIM];
        vec_lex_only[1] = 1.0;

        let ep = EpisodeContext::default();
        palace
            .store_memory_with_episode(
                "test",
                "k-both",
                "rare_needle_token dual hit",
                TaintLabel::INTERNAL,
                Some(vec_both.clone()),
                &ep,
            )
            .await
            .expect("store both");
        palace
            .store_memory_with_episode(
                "test",
                "k-vec-only",
                "generic semantic content",
                TaintLabel::INTERNAL,
                Some(vec_query.clone()),
                &ep,
            )
            .await
            .expect("store vec");
        palace
            .store_memory_with_episode(
                "test",
                "k-fts-only",
                "rare_needle_token orthogonal vec",
                TaintLabel::INTERNAL,
                Some(vec_lex_only.clone()),
                &ep,
            )
            .await
            .expect("store fts");
        palace
            .store_memory_with_episode(
                "test",
                "k-untrusted",
                "rare_needle_token poisoned",
                TaintLabel::UNTRUSTED_PUBLIC,
                Some(vec_query.clone()),
                &ep,
            )
            .await
            .expect("store untrusted");

        let hits = palace
            .hybrid_search_scoped(
                "rare_needle_token",
                &vec_query,
                3,
                RecallScope::ExplicitCrossEpisode,
                &ep,
                FlowPolicy::INTERNAL_SINK,
            )
            .await
            .expect("hybrid");
        assert!(!hits.iter().any(|(m, _)| m.directive == "k-untrusted"));
        assert!(hits.iter().any(|(m, _)| m.directive == "k-fts-only"));
        assert_eq!(hits[0].0.directive, "k-both");

        drop(palace);
        cleanup(&db);
    }
}

#[cfg(test)]
mod recovery_ownership_tests {
    use super::*;
    use crate::vector_bridge::EMBEDDING_DIM;

    #[tokio::test]
    async fn live_stale_owner_is_preserved_dead_fresh_owner_is_aborted() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("create in-memory SQLite pool");

        sqlx::query(
            "CREATE TABLE plan_runs (
                id TEXT PRIMARY KEY,
                root_directive TEXT NOT NULL,
                graph_json TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                owner_pid INTEGER,
                last_heartbeat INTEGER NOT NULL DEFAULT 0
            )",
        )
        .execute(&pool)
        .await
        .expect("create plan_runs test table");

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_secs() as i64;

        let live_pid = std::process::id() as i64;
        // Deliberately outside the normal Linux PID range.
        let dead_pid = i64::MAX;

        let rows = [
            ("live-stale", live_pid, now - 3600, "Active"),
            ("dead-fresh", dead_pid, now, "Active"),
            ("already-completed", live_pid, now, "Completed"),
        ];

        for (id, pid, heartbeat, status) in rows {
            sqlx::query(
                "INSERT INTO plan_runs
                    (id, root_directive, graph_json, status,
                     created_at, updated_at, owner_pid, last_heartbeat)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind("recovery ownership test")
            .bind(r#"{"nodes":{}}"#)
            .bind(status)
            .bind(now)
            .bind(now)
            .bind(pid)
            .bind(heartbeat)
            .execute(&pool)
            .await
            .expect("insert test plan");
        }

        let palace = MemoryPalace {
            pool: pool.clone(),
            vault: Arc::new(Mutex::new(VectorVault::new(EMBEDDING_DIM, 4))),
        };

        let report = palace.recover_or_abort_orphaned_plans().await.expect("run recovery");

        assert_eq!(report.skipped_live, vec!["live-stale"]);
        assert_eq!(report.stale_heartbeat, vec!["live-stale"]);
        assert_eq!(report.aborted, vec!["dead-fresh"]);
        assert_eq!(report.recoverable.len(), 1);
        assert_eq!(report.recoverable[0].id, "dead-fresh");

        let live_status: String =
            sqlx::query_scalar("SELECT status FROM plan_runs WHERE id = 'live-stale'")
                .fetch_one(&pool)
                .await
                .expect("read live plan status");
        assert_eq!(live_status, "Active");

        let dead_status: String =
            sqlx::query_scalar("SELECT status FROM plan_runs WHERE id = 'dead-fresh'")
                .fetch_one(&pool)
                .await
                .expect("read dead plan status");
        assert_eq!(dead_status, "Aborted");

        let completed_status: String =
            sqlx::query_scalar("SELECT status FROM plan_runs WHERE id = 'already-completed'")
                .fetch_one(&pool)
                .await
                .expect("read completed plan status");
        assert_eq!(completed_status, "Completed");
    }

    #[tokio::test]
    async fn prune_terminal_plan_runs_keeps_active_and_latest() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("pool");
        sqlx::query(
            "CREATE TABLE plan_runs (
                id TEXT PRIMARY KEY,
                root_directive TEXT NOT NULL,
                graph_json TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                owner_pid INTEGER,
                last_heartbeat INTEGER NOT NULL DEFAULT 0
            )",
        )
        .execute(&pool)
        .await
        .expect("schema");

        let rows = [
            ("act-1", "Active", 10i64),
            ("susp-1", "Suspended", 20),
            ("comp-old", "Completed", 30),
            ("abort-mid", "Aborted", 40),
            ("comp-new", "Completed", 50),
        ];
        for (id, status, ts) in rows {
            sqlx::query(
                "INSERT INTO plan_runs
                 (id, root_directive, graph_json, status,
                  created_at, updated_at, owner_pid, last_heartbeat)
                 VALUES (?, 'd', '{}', ?, ?, ?, NULL, 0)",
            )
            .bind(id)
            .bind(status)
            .bind(ts)
            .bind(ts)
            .execute(&pool)
            .await
            .expect("insert");
        }
        let palace = MemoryPalace {
            pool: pool.clone(),
            vault: Arc::new(Mutex::new(VectorVault::new(EMBEDDING_DIM, 4))),
        };
        let pruned = palace.prune_terminal_plan_runs(1).await.expect("prune");
        assert_eq!(pruned, 2);
        let kept: Vec<String> =
            sqlx::query_scalar("SELECT id FROM plan_runs ORDER BY updated_at ASC")
                .fetch_all(&pool)
                .await
                .expect("fetch");
        assert_eq!(kept, vec!["act-1", "susp-1", "comp-new"]);
    }
}
