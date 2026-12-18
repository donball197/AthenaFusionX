use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone)]
pub struct TaskNode {
    pub id: String,
    pub description: String,
    pub required_tier: String, // "light" or "heavy"
    pub dependencies: Vec<String>,
    pub status: TaskStatus,
    pub result_evidence: String, // NEW: Stores the output context of the task
}

pub struct DagManager {
    pub nodes: HashMap<String, TaskNode>,
}

impl DagManager {
    pub fn new() -> Self {
        Self { nodes: HashMap::new() }
    }

    /// Adds a new task to the execution graph.
    pub fn add_task(&mut self, node: TaskNode) {
        self.nodes.insert(node.id.clone(), node);
    }

    /// Returns a list of Task IDs that have all dependencies met and are ready to run.
    pub fn get_ready_tasks(&self) -> Vec<String> {
        let mut ready = Vec::new();

        for (id, node) in &self.nodes {
            if node.status != TaskStatus::Pending {
                continue;
            }

            let dependencies_met = node.dependencies.iter().all(|dep_id| {
                if let Some(dep_node) = self.nodes.get(dep_id) {
                    dep_node.status == TaskStatus::Completed
                } else {
                    false // Dependency doesn't exist
                }
            });

            if dependencies_met {
                ready.push(id.clone());
            }
        }

        ready
    }

    /// Marks a task as completed and stores its output for downstream nodes.
    pub fn complete_task(&mut self, id: &str, output: String) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.status = TaskStatus::Completed;
            node.result_evidence = output;
        }
    }

    /// Marks a task as failed and retains diagnostic evidence (stderr/exit).
    /// Symmetric to `complete_task` so halt/downstream consumers are not blind.
    pub fn fail_task(&mut self, id: &str, output: String) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.status = TaskStatus::Failed;
            // Cap retained failure evidence (char-safe) to bound memory.
            node.result_evidence = cap_failure_evidence(&output);
        }
    }
}

impl Default for DagManager {
    fn default() -> Self {
        Self::new()
    }
}

const FAIL_HEAD: usize = 1500;
const FAIL_TAIL: usize = 2500;

/// Keep head and tail of failure output (char-safe) so trailing errors survive.
fn cap_failure_evidence(output: &str) -> String {
    let total = output.chars().count();
    if total <= FAIL_HEAD + FAIL_TAIL {
        return output.to_string();
    }
    let head: String = output.chars().take(FAIL_HEAD).collect();
    let tail: String = output.chars().skip(total - FAIL_TAIL).collect();
    format!("{}\n…[truncated {} chars]…\n{}", head, total - FAIL_HEAD - FAIL_TAIL, tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dag_dependency_resolution() {
        let mut dag = DagManager::new();

        dag.add_task(TaskNode {
            id: "task_a".to_string(),
            description: "Setup Database".to_string(),
            required_tier: "light".to_string(),
            dependencies: vec![],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });

        dag.add_task(TaskNode {
            id: "task_b".to_string(),
            description: "Initialize Repo".to_string(),
            required_tier: "light".to_string(),
            dependencies: vec![],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });

        dag.add_task(TaskNode {
            id: "task_c".to_string(),
            description: "Build API endpoints".to_string(),
            required_tier: "heavy".to_string(),
            dependencies: vec!["task_a".to_string(), "task_b".to_string()],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });

        dag.add_task(TaskNode {
            id: "task_d".to_string(),
            description: "Run Integration Tests".to_string(),
            required_tier: "heavy".to_string(),
            dependencies: vec!["task_c".to_string()],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });

        let mut ready = dag.get_ready_tasks();
        ready.sort();
        assert_eq!(ready, vec!["task_a", "task_b"]);

        dag.complete_task("task_a", "Ok".into());
        let ready = dag.get_ready_tasks();
        assert_eq!(ready, vec!["task_b"]);

        dag.complete_task("task_b", "Ok".into());
        let ready = dag.get_ready_tasks();
        assert_eq!(ready, vec!["task_c"]);

        dag.complete_task("task_c", "Ok".into());
        let ready = dag.get_ready_tasks();
        assert_eq!(ready, vec!["task_d"]);
    }
}

#[cfg(test)]
mod fail_evidence_tests {
    use super::*;

    fn failed_node_evidence(body: String) -> String {
        let mut dag = DagManager::new();
        dag.add_task(TaskNode {
            id: "a".to_string(),
            description: "d".to_string(),
            required_tier: "light".to_string(),
            dependencies: vec![],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });
        dag.fail_task("a", body);
        dag.nodes["a"].result_evidence.clone()
    }

    #[test]
    fn long_failure_keeps_head_and_tail() {
        let body = format!("HEAD_MARK{}TAIL_MARK", "é".repeat(10_000));
        let ev = failed_node_evidence(body);
        assert!(ev.starts_with("HEAD_MARK"));
        assert!(ev.ends_with("TAIL_MARK"));
        assert!(ev.contains("[truncated"));
        assert!(ev.chars().count() < 4100);
    }

    #[test]
    fn short_failure_is_unchanged() {
        assert_eq!(failed_node_evidence("boom".to_string()), "boom");
    }
}
