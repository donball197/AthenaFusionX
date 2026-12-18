use std::sync::Arc;

use anyhow::Result;

use nexus_substrate::memory::{AgentMemory, MemoryPalace};
use nexus_substrate::taint::{FlowPolicy, TaintLabel};

#[derive(Clone)]
pub struct MemoryCortex {
    palace: Arc<MemoryPalace>,
}

impl MemoryCortex {
    pub fn new(palace: Arc<MemoryPalace>) -> Self {
        Self { palace }
    }

    pub async fn store_memory(
        &self,
        category: &str,
        key: &str,
        value: &str,
        taint_label: TaintLabel,
        embedding: Option<Vec<f32>>,
    ) -> Result<()> {
        self.palace.store_memory(category, key, value, taint_label, embedding).await?;
        Ok(())
    }

    /// Typed pass-through for callers that know their episode.
    pub async fn store_memory_with_episode(
        &self,
        category: &str,
        key: &str,
        value: &str,
        taint_label: TaintLabel,
        embedding: Option<Vec<f32>>,
        episode: &nexus_substrate::episode::EpisodeContext,
    ) -> Result<()> {
        self.palace
            .store_memory_with_episode(category, key, value, taint_label, embedding, episode)
            .await?;
        Ok(())
    }

    /// Taint- and episode-scoped recall. See
    /// MemoryPalace::semantic_search_scoped for gate semantics.
    pub async fn recall_semantic_context_scoped(
        &self,
        embedding: &[f32],
        context: &str,
        limit: usize,
        scope: nexus_substrate::episode::RecallScope,
        current: &nexus_substrate::episode::EpisodeContext,
        policy: nexus_substrate::taint::FlowPolicy,
    ) -> anyhow::Result<crate::memory_recall::RecallResult> {
        let admitted = self
            .palace
            .hybrid_search_scoped(context, embedding, limit, scope, current, policy)
            .await?;
        let memories = admitted
            .into_iter()
            .map(|(m, rrf)| crate::memory_types::CognitiveMemory {
                id: uuid::Uuid::new_v4(),
                kind: crate::memory_types::MemoryKind::Experience,
                key: m.directive.clone(),
                content: m.result.clone(),
                source: m.origin.clone(),
                confidence: rrf,
                importance: rrf,
                created_at: m
                    .timestamp
                    .parse::<i64>()
                    .unwrap_or_else(|_| chrono::Utc::now().timestamp()),
                tags: vec![
                    m.origin.clone(),
                    format!("taint:{}", m.taint_label.to_storage()),
                    format!("episode:{}", m.episode.describe_short()),
                ],
            })
            .collect::<Vec<_>>();
        let engine = crate::memory_recall::MemoryRecallEngine::new();
        let mut result = engine.rank(memories, context);
        result.memories.truncate(limit);
        Ok(result)
    }

    pub async fn search_memories(&self, query: &str) -> Result<Vec<AgentMemory>> {
        let result = self.palace.search_memories_scoped(query, FlowPolicy::INTERNAL_SINK).await?;
        Ok(result)
    }

    /// Taint- and episode-scoped raw recall (rows, not a ranked RecallResult).
    pub async fn semantic_search_scoped(
        &self,
        embedding: &[f32],
        limit: usize,
        scope: nexus_substrate::episode::RecallScope,
        current: &nexus_substrate::episode::EpisodeContext,
        policy: nexus_substrate::taint::FlowPolicy,
    ) -> Result<Vec<AgentMemory>> {
        self.palace.semantic_search_scoped(embedding, limit, scope, current, policy).await
    }

    pub async fn semantic_search(
        &self,
        embedding: &[f32],
        limit: usize,
    ) -> Result<Vec<AgentMemory>> {
        let result = self
            .palace
            .semantic_search_taint_scoped(embedding, limit, FlowPolicy::INTERNAL_SINK)
            .await?;
        Ok(result)
    }


    pub async fn upsert_plan_run(
        &self,
        id: &str,
        objective: &str,
        graph: &str,
        status: &str,
        created_at: i64,
    ) -> anyhow::Result<()> {
        self.palace.upsert_plan_run(id, objective, graph, status, created_at).await?;
        Ok(())
    }

    /// Persist a graph checkpoint or terminal transition while the plan
    /// remains Active. Returns false if the row is missing or no longer Active.
    pub async fn update_plan_run_checkpoint(
        &self,
        id: &str,
        graph: &str,
        status: &str,
        updated_at: i64,
    ) -> anyhow::Result<bool> {
        Ok(self.palace.update_plan_run_checkpoint(id, graph, status, updated_at).await?)
    }

    /// Delegate a heartbeat-only update to the palace. Called by the
    /// Cortex cognitive_tick. Never modifies graph_json or status.
    pub async fn heartbeat_plan_run(&self, id: &str) -> anyhow::Result<()> {
        self.palace.heartbeat_plan_run(id).await?;
        Ok(())
    }

    /// Guarded Active -> Aborted for one plan. Used by the send_task drop guard.
    pub async fn abort_plan_if_active(&self, id: &str) -> anyhow::Result<bool> {
        Ok(self.palace.abort_plan_if_active(id).await?)
    }

}

// --- PHASE 2: STATEFUL WORKING MEMORY & CACHE ---
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkingMemory {
    pub active_node: uuid::Uuid,
    pub required_objectives: Vec<String>,
    pub completed_objectives: Vec<String>,
}

impl WorkingMemory {
    pub fn new(active_node: uuid::Uuid, objectives: Vec<String>) -> Self {
        Self { active_node, required_objectives: objectives, completed_objectives: Vec::new() }
    }

    pub fn mark_completed(&mut self, objective: &str) {
        if let Some(pos) = self.required_objectives.iter().position(|x| x == objective) {
            let obj = self.required_objectives.remove(pos);
            self.completed_objectives.push(obj);
        }
    }

    pub fn get_prompt_context(&self) -> String {
        format!(
            "[WORKING MEMORY]\nPending Objectives: {:?}\nCompleted Objectives: {:?}",
            self.required_objectives, self.completed_objectives
        )
    }

    pub fn is_mission_accomplished(&self) -> bool {
        self.required_objectives.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct CachedAction {
    pub output: String,
    pub exit_status: i32,
    pub timestamp: u64,
}

#[derive(Debug, Default)]
pub struct ActionCache {
    cache: HashMap<String, CachedAction>,
}

impl ActionCache {
    pub fn clear(&mut self) {
        *self = Self::new();
    }
    pub fn new() -> Self {
        Self { cache: HashMap::new() }
    }

    pub fn generate_key(command: &str, ast_hash: &str) -> String {
        let mut s = DefaultHasher::new();
        command.hash(&mut s);
        ast_hash.hash(&mut s);
        s.finish().to_string()
    }

    pub fn get(&self, key: &str) -> Option<&CachedAction> {
        self.cache.get(key)
    }

    pub fn insert(&mut self, key: String, output: String, exit_status: i32) {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        self.cache.insert(key, CachedAction { output, exit_status, timestamp });
    }
}
