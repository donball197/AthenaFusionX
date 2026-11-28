//! Task tracking with typed completion contracts.

use serde::{Deserialize, Serialize};

use super::contract::CompletionContract;
use super::evidence::EvidenceRecord;

/// Unique task identifier (typically the DAG node ID).
pub type TaskId = String;

/// Current status of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Blocked,
    Completed,
    Failed,
}

/// A task with a completion contract and accumulated evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub status: TaskStatus,
    pub contract: CompletionContract,
    pub evidence: Vec<EvidenceRecord>,
}

impl Task {
    /// Create a new pending task.
    pub fn new(id: impl Into<String>, contract: CompletionContract) -> Self {
        Self {
            id: id.into(),
            status: TaskStatus::Pending,
            contract,
            evidence: Vec::new(),
        }
    }

    /// Add evidence to the task and return its ID.
    pub fn add_evidence(&mut self, record: EvidenceRecord) {
        self.evidence.push(record);
    }

    /// Human-readable status summary.
    pub fn summary(&self) -> String {
        format!(
            "Task [{}] {:?} | evidence: {} records | requirements: {}",
            self.id,
            self.status,
            self.evidence.len(),
            self.contract.required.len(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::contract::EvidenceRequirement;

    #[test]
    fn task_creation() {
        let contract = CompletionContract::standard(vec![
            EvidenceRequirement::FileWritten { path: "a.py".into() },
        ]);
        let task = Task::new("task_1", contract);
        assert_eq!(task.id, "task_1");
        assert_eq!(task.status, TaskStatus::Pending);
        assert!(task.evidence.is_empty());
    }

    #[test]
    fn add_evidence_grows_log() {
        let contract = CompletionContract::standard(vec![]);
        let mut task = Task::new("t", contract);
        task.add_evidence(EvidenceRecord::new(
            1,
            crate::harness::evidence::EvidenceKind::LegacyMarker {
                marker: "[WRITE_OK]".into(),
            },
            None,
            "test",
            "[WRITE_OK]",
            crate::harness::evidence::Freshness::Fresh,
        ));
        assert_eq!(task.evidence.len(), 1);
    }

    #[test]
    fn summary_contains_id_and_status() {
        let contract = CompletionContract::standard(vec![]);
        let task = Task::new("my_task", contract);
        let s = task.summary();
        assert!(s.contains("my_task"));
        assert!(s.contains("Pending"));
    }
}
