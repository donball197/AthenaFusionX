use super::types::{parse_taint, AgentMemory, MemoryPalace};
use crate::episode::{EpisodeContext, RecallScope};
use nexus_search::VectorVault;
use sqlx::Row;

impl MemoryPalace {
    pub async fn fetch_all_scoped(
        &self,
        policy: crate::taint::FlowPolicy,
    ) -> Result<Vec<AgentMemory>, sqlx::Error> {
        let rows = self.fetch_all().await?;
        Ok(rows.into_iter().filter(|m| m.taint_label.flow_to(policy).is_ok()).collect())
    }

    pub(crate) async fn fetch_all(&self) -> Result<Vec<AgentMemory>, sqlx::Error> {
        let rows = sqlx::query("SELECT id, origin, directive, result, taint_label, timestamp, plan_id, task_id, session_id, mission_id FROM neural_context ORDER BY id DESC LIMIT 50")
            .fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|row| AgentMemory {
                id: row.get("id"),
                origin: row.get("origin"),
                directive: row.get("directive"),
                result: row.get("result"),
                taint_label: parse_taint(&row.get::<String, _>("taint_label")),
                episode: EpisodeContext {
                    plan_id: row.get("plan_id"),
                    task_id: row.get("task_id"),
                    session_id: row.get("session_id"),
                    mission_id: row.get("mission_id"),
                },
                timestamp: row.get("timestamp"),
            })
            .collect())
    }

    pub async fn search_memories_scoped(
        &self,
        query: &str,
        policy: crate::taint::FlowPolicy,
    ) -> Result<Vec<AgentMemory>, sqlx::Error> {
        let rows = self.search_memories(query).await?;
        Ok(rows.into_iter().filter(|m| m.taint_label.flow_to(policy).is_ok()).collect())
    }

    pub(crate) async fn search_memories(
        &self,
        query: &str,
    ) -> Result<Vec<AgentMemory>, sqlx::Error> {
        // FTS5 MATCH interprets tokens containing ':' as query syntax,
        // including column selectors such as "OBJECTIVE:".
        //
        // Missions are natural language, so quote each token before passing
        // it to MATCH. OR preserves broad lexical retrieval while preventing
        // mission text from becoming FTS5 control syntax.
        let fts_query = query
            .split_whitespace()
            .filter_map(|token| {
                let token = token.trim_matches(|c: char| {
                    !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/')
                });

                if token.is_empty() {
                    return None;
                }

                let escaped = token.replace('"', "\"\"");
                Some(format!("\"{}\"", escaped))
            })
            .collect::<Vec<_>>()
            .join(" OR ");

        if fts_query.is_empty() {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            "SELECT n.id, n.origin, n.directive, n.result, n.taint_label, n.timestamp, n.plan_id, n.task_id, n.session_id, n.mission_id              FROM neural_context n              JOIN memory_search m ON n.id = m.rowid              WHERE memory_search MATCH ?              ORDER BY rank              LIMIT 10",
        )
        .bind(&fts_query)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|row| AgentMemory {
                id: row.get("id"),
                origin: row.get("origin"),
                directive: row.get("directive"),
                result: row.get("result"),
                taint_label: parse_taint(&row.get::<String, _>("taint_label")),
                episode: EpisodeContext {
                    plan_id: row.get("plan_id"),
                    task_id: row.get("task_id"),
                    session_id: row.get("session_id"),
                    mission_id: row.get("mission_id"),
                },
                timestamp: row.get("timestamp"),
            })
            .collect())
    }

    /// Taint- and episode-scoped recall.
    ///
    /// Scope gates episode eligibility; policy gates taint.
    /// Retrieval slack of 4x accounts for entries filtered out
    /// by either gate.
    fn is_recall_admitted(
        m: &AgentMemory,
        scope: RecallScope,
        current: &EpisodeContext,
        policy: crate::taint::FlowPolicy,
    ) -> bool {
        if m.taint_label.flow_to(policy).is_err() {
            return false;
        }
        match scope {
            RecallScope::ExplicitCrossEpisode => true,
            RecallScope::CurrentEpisode => current.same_session(&m.episode),
            RecallScope::CurrentMission => current.same_mission(&m.episode),
        }
    }

    pub(crate) async fn search_memories_limit(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<AgentMemory>, sqlx::Error> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut seen = std::collections::HashSet::new();
        let fts_query = query
            .split_whitespace()
            .filter_map(|token| {
                let token = token.trim_matches(|c: char| {
                    !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/')
                });
                let key = token.to_ascii_lowercase();
                if token.is_empty() || !seen.insert(key) {
                    return None;
                }
                let escaped = token.replace('"', "\"\"");
                Some(format!("\"{}\"", escaped))
            })
            .take(48)
            .collect::<Vec<_>>()
            .join(" OR ");

        if fts_query.is_empty() {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            "SELECT n.id, n.origin, n.directive, n.result, n.taint_label,
                    n.timestamp, n.plan_id, n.task_id, n.session_id,
                    n.mission_id
             FROM neural_context n
             JOIN memory_search m ON n.id = m.rowid
             WHERE memory_search MATCH ?
             ORDER BY rank
             LIMIT ?",
        )
        .bind(&fts_query)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|row| AgentMemory {
                id: row.get("id"),
                origin: row.get("origin"),
                directive: row.get("directive"),
                result: row.get("result"),
                taint_label: parse_taint(&row.get::<String, _>("taint_label")),
                episode: EpisodeContext {
                    plan_id: row.get("plan_id"),
                    task_id: row.get("task_id"),
                    session_id: row.get("session_id"),
                    mission_id: row.get("mission_id"),
                },
                timestamp: row.get("timestamp"),
            })
            .collect())
    }

    /// Hybrid FTS5 + Vector recall using Reciprocal Rank Fusion (RRF_C = 60).
    /// Taint and episode gates apply before rank fusion so blocked rows
    /// cannot leak or perturb admitted rankings.
    pub async fn hybrid_search_scoped(
        &self,
        query_text: &str,
        query_vec: &[f32],
        limit: usize,
        scope: RecallScope,
        current: &EpisodeContext,
        policy: crate::taint::FlowPolicy,
    ) -> anyhow::Result<Vec<(AgentMemory, f32)>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        const RRF_C: f64 = 60.0;
        let candidate_k = limit.saturating_mul(6).max(24);
        let vec_hits = self.semantic_search(query_vec, candidate_k).await?;
        let fts_hits = if query_text.trim().is_empty() {
            Vec::new()
        } else {
            self.search_memories_limit(query_text, candidate_k).await.unwrap_or_default()
        };

        let mut fused: std::collections::HashMap<_, (AgentMemory, f64)> =
            std::collections::HashMap::new();

        let mut vec_rank = 1usize;
        for m in vec_hits {
            if !Self::is_recall_admitted(&m, scope, current, policy) {
                continue;
            }
            let id = m.id;
            let delta = 1.0 / (RRF_C + vec_rank as f64);
            vec_rank += 1;
            fused.entry(id).and_modify(|(_, s)| *s += delta).or_insert((m, delta));
        }

        let mut fts_rank = 1usize;
        for m in fts_hits {
            if !Self::is_recall_admitted(&m, scope, current, policy) {
                continue;
            }
            let id = m.id;
            let delta = 1.0 / (RRF_C + fts_rank as f64);
            fts_rank += 1;
            fused.entry(id).and_modify(|(_, s)| *s += delta).or_insert((m, delta));
        }

        let max_rrf = 2.0 / (RRF_C + 1.0);
        let mut ranked: Vec<(AgentMemory, f32)> = fused
            .into_values()
            .map(|(m, s)| {
                let norm = ((s / max_rrf) as f32).clamp(0.01, 0.99);
                (m, norm)
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.id.cmp(&a.0.id))
        });
        ranked.truncate(limit);
        Ok(ranked)
    }

    pub async fn semantic_search_scoped(
        &self,
        query_vec: &[f32],
        limit: usize,
        scope: RecallScope,
        current: &EpisodeContext,
        policy: crate::taint::FlowPolicy,
    ) -> anyhow::Result<Vec<AgentMemory>> {
        let candidates = self.semantic_search(query_vec, limit.saturating_mul(4)).await?;
        let mut admitted = Vec::with_capacity(limit);
        for m in candidates {
            if m.taint_label.flow_to(policy).is_err() {
                continue;
            }
            let eligible = match scope {
                RecallScope::ExplicitCrossEpisode => true,
                RecallScope::CurrentEpisode => current.same_session(&m.episode),
                RecallScope::CurrentMission => current.same_mission(&m.episode),
            };
            if !eligible {
                continue;
            }
            admitted.push(m);
            if admitted.len() >= limit {
                break;
            }
        }
        Ok(admitted)
    }

    pub async fn semantic_search_taint_scoped(
        &self,
        query_vec: &[f32],
        limit: usize,
        policy: crate::taint::FlowPolicy,
    ) -> anyhow::Result<Vec<AgentMemory>> {
        let candidates = self.semantic_search(query_vec, limit.saturating_mul(4)).await?;
        let mut admitted = Vec::with_capacity(limit);
        for m in candidates {
            if m.taint_label.flow_to(policy).is_err() {
                continue;
            }
            admitted.push(m);
            if admitted.len() >= limit {
                break;
            }
        }
        Ok(admitted)
    }

    pub(crate) async fn semantic_search(
        &self,
        query_vec: &[f32],
        limit: usize,
    ) -> anyhow::Result<Vec<AgentMemory>> {
        let matched_ids = {
            let vault = self.vault.lock();
            vault
                .recall_context(query_vec, limit)
                .map(|(_scores, ids)| ids)
                .map_err(|e| anyhow::anyhow!("VECTOR_RECALL_FAILED: {}", e))?
        };

        if matched_ids.is_empty() {
            return Ok(vec![]);
        }

        let mut memories = Vec::new();
        for id in matched_ids {
            let row = sqlx::query(
                "SELECT id, origin, directive, result, taint_label, timestamp, plan_id, task_id, session_id, mission_id FROM neural_context WHERE id = ?",
            )
            .bind(id as i64)
            .fetch_optional(&self.pool)
            .await?;

            if let Some(r) = row {
                memories.push(AgentMemory {
                    id: r.get("id"),
                    origin: r.get("origin"),
                    directive: r.get("directive"),
                    result: r.get("result"),
                    taint_label: parse_taint(&r.get::<String, _>("taint_label")),
                    episode: EpisodeContext {
                        plan_id: r.get("plan_id"),
                        task_id: r.get("task_id"),
                        session_id: r.get("session_id"),
                        mission_id: r.get("mission_id"),
                    },
                    timestamp: r.get("timestamp"),
                });
            }
        }
        Ok(memories)
    }

    pub async fn purge_all(&self) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM neural_context").execute(&self.pool).await?;
        sqlx::query("DELETE FROM memory_search").execute(&self.pool).await?;
        sqlx::query("DELETE FROM system_insights").execute(&self.pool).await?;

        let mut vault = self.vault.lock();
        *vault = VectorVault::new(crate::vector_bridge::EMBEDDING_DIM, 4);

        Ok(())
    }

    pub async fn fetch_random_strands_scoped(
        &self,
        limit: i64,
        policy: crate::taint::FlowPolicy,
    ) -> Result<Vec<AgentMemory>, sqlx::Error> {
        let rows = self.fetch_random_strands(limit).await?;
        Ok(rows.into_iter().filter(|m| m.taint_label.flow_to(policy).is_ok()).collect())
    }

    pub(crate) async fn fetch_random_strands(
        &self,
        limit: i64,
    ) -> Result<Vec<AgentMemory>, sqlx::Error> {
        let rows = sqlx::query("SELECT id, origin, directive, result, taint_label, timestamp, plan_id, task_id, session_id, mission_id FROM neural_context ORDER BY RANDOM() LIMIT ?")
            .bind(limit).fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|row| AgentMemory {
                id: row.get("id"),
                origin: row.get("origin"),
                directive: row.get("directive"),
                result: row.get("result"),
                taint_label: parse_taint(&row.get::<String, _>("taint_label")),
                episode: EpisodeContext {
                    plan_id: row.get("plan_id"),
                    task_id: row.get("task_id"),
                    session_id: row.get("session_id"),
                    mission_id: row.get("mission_id"),
                },
                timestamp: row.get("timestamp"),
            })
            .collect())
    }

}
