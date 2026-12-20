// governance/protocol.rs — v3.1 [SEQUENTIAL_HASH_CHAIN]
// Note (G-02/G-03): GovernanceLog is a bounded (1,000-entry) in-memory
// sequential hash chain (NOT a Merkle tree with independent branch proofs).
// Durable boundary records are written to `.nexus_debug/journal.jsonl` via
// `crate::journal::try_append_global_state`.
use crate::agent_protocol::AgentAction;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use tracing::info;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleLeaf {
    action: AgentAction,
    actor_id: String,
    timestamp: u64,
    hash: String,
}

impl MerkleLeaf {
    pub fn new(action: AgentAction, actor_id: &str) -> Self {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();

        // Prevent serialization failures from silently breaking the chain
        let action_bytes = serde_json::to_vec(&action)
            .unwrap_or_else(|_| b"CRITICAL_SERIALIZATION_FAILURE".to_vec());

        let mut hasher = Sha256::new();
        hasher.update(b"AFX_GOV_LEAF_V2\0");
        hasher.update((action_bytes.len() as u64).to_be_bytes());
        hasher.update(&action_bytes);
        hasher.update((actor_id.len() as u64).to_be_bytes());
        hasher.update(actor_id.as_bytes());
        hasher.update(ts.to_be_bytes());

        Self {
            action,
            actor_id: actor_id.to_string(),
            timestamp: ts,
            hash: format!("{:x}", hasher.finalize()),
        }
    }

    pub fn hash(&self) -> &str {
        &self.hash
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernanceLog {
    history: VecDeque<MerkleLeaf>,
    root_hash: String,
    max_capacity: usize,
}

impl Default for GovernanceLog {
    fn default() -> Self {
        Self {
            history: VecDeque::with_capacity(1000),
            root_hash: "0000000000000000000000000000000000000000000000000000000000000000"
                .to_string(),
            max_capacity: 1000,
        }
    }
}

impl GovernanceLog {
    pub fn init() -> Self {
        Self::default()
    }

    pub fn init_shared() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::init()))
    }

    /// Appends a leaf to the sequential hash chain (not a Merkle tree):
    /// Head = SHA256("AFX_GOV_CHAIN_V2\0" || len(OldHead) || OldHead || len(Leaf) || Leaf)
    pub fn record(&mut self, action: AgentAction, actor_id: &str) {
        let leaf = MerkleLeaf::new(action, actor_id);

        let mut hasher = Sha256::new();
        hasher.update(b"AFX_GOV_CHAIN_V2\0");
        hasher.update((self.root_hash.len() as u64).to_be_bytes());
        hasher.update(self.root_hash.as_bytes());
        hasher.update((leaf.hash.len() as u64).to_be_bytes());
        hasher.update(leaf.hash.as_bytes());
        self.root_hash = format!("{:x}", hasher.finalize());

        if self.history.len() >= self.max_capacity {
            self.history.pop_front();
        }

        self.history.push_back(leaf);

        if self.history.len().is_multiple_of(10) {
            info!(
                "[GOVERNANCE] Checkpoint: Root={} (Size: {})",
                self.root_hash,
                self.history.len()
            );
        }
    }

    pub fn root(&self) -> &str {
        &self.root_hash
    }

    pub fn len(&self) -> usize {
        self.history.len()
    }

    pub fn is_empty(&self) -> bool {
        self.history.is_empty()
    }
}

pub static GOVERNANCE: LazyLock<Mutex<GovernanceLog>> =
    LazyLock::new(|| Mutex::new(GovernanceLog::init()));

#[derive(Debug, Clone)]
pub struct BoundaryRecordOutcome {
    pub governance_recorded: bool,
    pub journal_state: crate::journal::PersistState,
}

/// Observer-only governance boundary recorder. Never calls or bypasses `ActionGate`.
/// Records to the bounded in-memory sequential hash chain (best-effort `try_lock`)
/// and durably appends to `.nexus_debug/journal.jsonl`, returning explicit state.
pub fn record_boundary_event(
    action: &AgentAction,
    actor_id: &str,
    event_label: &str,
    strategy: &str,
    detail: &str,
) -> BoundaryRecordOutcome {
    let governance_recorded = match GOVERNANCE.try_lock() {
        Ok(mut gov) => {
            gov.record(action.clone(), actor_id);
            true
        }
        Err(_) => false,
    };
    let action_key = format!("{:?}", action).chars().take(120).collect::<String>();
    let rec = crate::journal::audit_event_record(
        actor_id,
        event_label,
        strategy,
        &action_key,
        0.0,
        detail,
    );
    let journal_state = crate::journal::try_append_global_state(rec);
    BoundaryRecordOutcome { governance_recorded, journal_state }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_chain_advances_head() {
        let mut log = GovernanceLog::init();
        let genesis = log.root().to_string();
        assert_eq!(log.len(), 0);
        log.record(
            AgentAction::Halt { _thought_process: None, reasoning: "step1".to_string() },
            "test_actor",
        );
        let h1 = log.root().to_string();
        assert_ne!(h1, genesis);
        assert_eq!(log.len(), 1);
        log.record(
            AgentAction::Halt { _thought_process: None, reasoning: "step2".to_string() },
            "test_actor",
        );
        let h2 = log.root().to_string();
        assert_ne!(h2, h1);
        assert_eq!(log.len(), 2);
    }
}
