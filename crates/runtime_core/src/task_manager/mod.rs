mod lifecycle;
mod node_exec;
mod summary;

use crate::cognition::belief_engine::BeliefEngine;
use crate::cognition::prediction_engine::PredictionEngine;
use crate::cognition::reflection_engine::ReflectionEngine;
use crate::executive_cortex::{ExecutiveCommand, ExecutiveCortex};
use crate::memory_cortex::MemoryCortex;
use crate::metrics::METRICS;
use crate::orchestrator_v2::task_graph::TaskStatus;
use crate::world_model::WorldModel;
use crate::{
    distributed_scheduler::DistributedScheduler, orchestrator::Orchestrator, shared_state::VmoState,
};
use lifecycle::{finalize_mission, persist_initial_plan, plan_and_preflight};
use node_exec::{
    build_node_mission, execute_node_cortex, record_node_and_checkpoint,
    store_reflection_lessons, verify_node_outcome,
};
use reqwest::Client;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

async fn checkpoint_then_reflect<C, R, E>(
    checkpoint: C,
    verification_succeeded: bool,
    reflection: Option<R>,
) -> Result<(), E>
where
    C: std::future::Future<Output = Result<(), E>>,
    R: std::future::Future<Output = ()>,
{
    checkpoint.await?;

    if verification_succeeded {
        if let Some(reflection) = reflection {
            reflection.await;
        }
    }

    Ok(())
}


#[derive(Debug)]
pub enum TaskError {
    Planner(String),
    Persistence(String),
    Verification(String),
    Cortex(String),
}

impl std::fmt::Display for TaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Planner(msg) => write!(f, "FRACTURE: Planner error - {}", msg),
            Self::Persistence(msg) => write!(f, "PERSISTENCE FAILURE: {}", msg),
            Self::Verification(msg) => write!(f, "FRACTURE: Verification failed - {}", msg),
            Self::Cortex(msg) => write!(f, "CORTEX FAILURE: {}", msg),
        }
    }
}
impl std::error::Error for TaskError {}

pub struct TaskContext {
    pub client: Client,
    pub api_key: String,
    pub memory: Arc<MemoryCortex>,
    pub vmo_state: Arc<Mutex<VmoState>>,
    pub tx: broadcast::Sender<String>,
    pub dist: Arc<DistributedScheduler>,
    pub belief_engine: Arc<BeliefEngine>,
    pub prediction_engine: Arc<PredictionEngine>,
    pub reflection_engine: Arc<ReflectionEngine>,
}

/// Guarantees a terminal status on every exit path (early return, panic,
/// future cancellation). No-op if the plan already reached Completed/Aborted.
pub(super) struct PlanGuard {
    memory: Arc<MemoryCortex>,
    plan_id: String,
}
impl Drop for PlanGuard {
    fn drop(&mut self) {
        let (m, id) = (self.memory.clone(), self.plan_id.clone());
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(e) = m.abort_plan_if_active(&id).await {
                    tracing::warn!("[PLAN GUARD] Async abort of active plan {} failed: {}", id, e);
                }
            });
        } else {
            tracing::warn!("[PLAN GUARD] No active Tokio runtime handle during drop for plan {}. Enqueuing sync fallback abort.", id);
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(runtime) = rt {
                    runtime.block_on(async move {
                        if let Err(e) = m.abort_plan_if_active(&id).await {
                            tracing::error!(
                                "[PLAN GUARD] Sync fallback abort of plan {} failed: {}",
                                id,
                                e
                            );
                        }
                    });
                }
            });
        }
    }
}

pub async fn send_task(
    _orchestrator: Arc<Orchestrator>,
    ctx: TaskContext,
    raw_directive: &str,
) -> String {
    match send_task_inner(_orchestrator, ctx, raw_directive).await {
        Ok(s) => s,
        Err(e) => e.to_string(),
    }
}

async fn send_task_inner(
    _orchestrator: Arc<Orchestrator>,
    ctx: TaskContext,
    raw_directive: &str,
) -> Result<String, TaskError> {
    METRICS.inc_task();

    // Allocate the plan identity before persistence; the Executive Cortex
    // is deliberately not started until the initial plan row is durable.
    let plan_id = uuid::Uuid::new_v4().to_string();

    let (mut graph, order) = plan_and_preflight(&ctx, raw_directive).await?;
    persist_initial_plan(&ctx, &plan_id, raw_directive, &graph).await?;
    let _plan_guard = PlanGuard { memory: ctx.memory.clone(), plan_id: plan_id.clone() };

    // Start the Executive Cortex only after the initial plan record exists.
    let (executive_cortex, command_tx) = ExecutiveCortex::new(ctx.memory.clone());
    let goal_id = plan_id.clone();

    if let Err(error) = command_tx
        .send(ExecutiveCommand::InjectGoal {
            plan_id: plan_id.clone(),
            objective: raw_directive.to_string(),
            parent_id: None,
        })
        .await
    {
        return Err(TaskError::Persistence(format!(
            "Plan {} was stored, but Executive Cortex goal registration failed: {}",
            plan_id, error
        )));
    }

    let cortex_handle = tokio::spawn(executive_cortex.run_actor_loop());
    let _ = ctx.tx.send(
        serde_json::json!({
            "type": "LOG_EVENT",
            "payload": format!(
                "[EXECUTIVE CORTEX] Registered goal {}. Decomposing DAG...",
                goal_id
            )
        })
        .to_string(),
    );

    let planned_node_count = order.len();
    let mut completed_node_count = 0usize;
    let mut failed_nodes: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut task_outputs: HashMap<String, String> = HashMap::new();
    let mut mission_had_failures = false;
    let world_model = Arc::new(WorldModel::new());

    for task_id in order {
        if cortex_handle.is_finished() {
            return Err(TaskError::Cortex(
                "Executive Cortex actor terminated unexpectedly (panicked) during DAG execution."
                    .into(),
            ));
        }
        let node = graph.nodes.get(&task_id).cloned().ok_or_else(|| {
            TaskError::Planner(format!("Node {} missing from graph structure", task_id))
        })?;

        // A node is blocked only by a failed DEPENDENCY, not by loop position.
        if let Some(dep) = node.deps.iter().find(|d| failed_nodes.contains(*d)) {
            if let Some(gn) = graph.nodes.get_mut(&task_id) {
                gn.status = TaskStatus::Failed;
            }
            mission_had_failures = true;
            failed_nodes.insert(task_id.to_string());
            let _ = ctx.tx.send(serde_json::json!({
                "type": "LOG_EVENT",
                "payload": format!("[DAG SKIP] {} blocked by failed dependency '{}'", node.objective, dep)
            }).to_string());
            continue;
        }

        let _ = ctx.tx.send(serde_json::json!({
            "type": "LOG_EVENT",
            "payload": format!("[SCHEDULER] Dispatching DAG Node: {}\nvia Subagent: {}", node.objective, node.required_agent)
        }).to_string());
        let _ = ctx.tx.send(
            serde_json::json!({
                "type": "DAG_STATE",
                "id": task_id,
                "objective": node.objective,
                "status": "RUNNING"
            })
            .to_string(),
        );

        let (combined_mission, verification_criteria) =
            build_node_mission(&node, &task_outputs, raw_directive);

        let (cortex_proposed_completion, execution_evidence, success_reflection) =
            execute_node_cortex(
            &ctx,
            &world_model,
            &plan_id,
            &task_id,
            &node,
            &combined_mission,
            &task_outputs,
            &mut mission_had_failures,
        )
        .await;

        task_outputs.insert(task_id.clone(), execution_evidence.clone());
        world_model.record_node_evidence(&task_id, &node.objective, &execution_evidence);

        let node_verification = verify_node_outcome(
            &task_id,
            &node,
            cortex_proposed_completion,
            &execution_evidence,
            &verification_criteria,
        );

        let verification_succeeded = matches!(
            &node_verification,
            crate::orchestrator_v2::verifier::VerificationResult::Success
        );

        let checkpoint = record_node_and_checkpoint(
            &ctx,
            &plan_id,
            &task_id,
            &node,
            &mut graph,
            &execution_evidence,
            node_verification,
            planned_node_count,
            &mut completed_node_count,
            &mut failed_nodes,
            &mut mission_had_failures,
        );

        // This future is lazy: it is polled only after checkpoint success.
        let reflection = success_reflection.as_ref().map(|outcome| async {
            store_reflection_lessons(
                &ctx, &plan_id, &task_id, &node.objective, outcome, true,
            )
            .await;
        });

        checkpoint_then_reflect(
            checkpoint,
            verification_succeeded,
            reflection,
        )
        .await?;
    }

    finalize_mission(
        &ctx,
        &plan_id,
        raw_directive,
        &graph,
        planned_node_count,
        completed_node_count,
        mission_had_failures,
    )
    .await
}


#[cfg(test)]
mod reflection_checkpoint_tests {
    use super::checkpoint_then_reflect;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[tokio::test]
    async fn successful_checkpoint_then_verified_reflection() {
        let events = Rc::new(RefCell::new(Vec::new()));

        let checkpoint_events = Rc::clone(&events);
        let checkpoint = async move {
            checkpoint_events.borrow_mut().push("checkpoint");
            Ok::<(), &'static str>(())
        };

        let reflection_events = Rc::clone(&events);
        let reflection = Some(async move {
            reflection_events.borrow_mut().push("reflection");
        });

        checkpoint_then_reflect(checkpoint, true, reflection)
            .await
            .unwrap();

        assert_eq!(&*events.borrow(), &["checkpoint", "reflection"]);
    }

    #[tokio::test]
    async fn failed_verification_skips_reflection() {
        let events = Rc::new(RefCell::new(Vec::new()));

        let checkpoint_events = Rc::clone(&events);
        let checkpoint = async move {
            checkpoint_events.borrow_mut().push("checkpoint");
            Ok::<(), &'static str>(())
        };

        let reflection_events = Rc::clone(&events);
        let reflection = Some(async move {
            reflection_events.borrow_mut().push("reflection");
        });

        checkpoint_then_reflect(checkpoint, false, reflection)
            .await
            .unwrap();

        assert_eq!(&*events.borrow(), &["checkpoint"]);
    }

    #[tokio::test]
    async fn checkpoint_error_skips_reflection() {
        let events = Rc::new(RefCell::new(Vec::new()));

        let checkpoint_events = Rc::clone(&events);
        let checkpoint = async move {
            checkpoint_events.borrow_mut().push("checkpoint");
            Err::<(), _>("checkpoint failed")
        };

        let reflection_events = Rc::clone(&events);
        let reflection = Some(async move {
            reflection_events.borrow_mut().push("reflection");
        });

        let result = checkpoint_then_reflect(checkpoint, true, reflection).await;

        assert_eq!(result, Err("checkpoint failed"));
        assert_eq!(&*events.borrow(), &["checkpoint"]);
    }

    #[tokio::test]
    async fn missing_success_outcome_skips_reflection() {
        let events = Rc::new(RefCell::new(Vec::new()));

        let checkpoint_events = Rc::clone(&events);
        let checkpoint = async move {
            checkpoint_events.borrow_mut().push("checkpoint");
            Ok::<(), &'static str>(())
        };

        let reflection = None::<std::future::Ready<()>>;

        checkpoint_then_reflect(checkpoint, true, reflection)
            .await
            .unwrap();

        assert_eq!(&*events.borrow(), &["checkpoint"]);
    }
}
