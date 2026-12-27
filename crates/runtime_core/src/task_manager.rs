use crate::cognition::belief_engine::BeliefEngine;
use crate::cognition::prediction_engine::PredictionEngine;
use crate::cognition::reflection_engine::ReflectionEngine;
use crate::cognition::traits::{MissionOutcome, Reflector};
use crate::executive_cortex::{ExecutiveCommand, ExecutiveCortex};
use crate::memory_cortex::MemoryCortex;
use crate::orchestrator_v2::task_graph::{TaskGraph, TaskNode, TaskStatus};
use crate::orchestrator_v2::verifier::VerificationResult;
use crate::{
    cortical_loop::{CortexOutcome, CorticalLoop},
    distributed_scheduler::DistributedScheduler,
    metrics::METRICS,
    orchestrator::Orchestrator,
    orchestrator_v2::planner::PlannerAgent,
    shared_state::VmoState,
    world_model::WorldModel,
};
use nexus_substrate::episode::EpisodeContext;
use nexus_substrate::taint::TaintLabel;
use reqwest::Client;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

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
struct PlanGuard {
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

        let (cortex_proposed_completion, execution_evidence) = execute_node_cortex(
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

        record_node_and_checkpoint(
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

async fn plan_and_preflight(
    ctx: &TaskContext,
    raw_directive: &str,
) -> Result<(TaskGraph, Vec<String>), TaskError> {
    let mut graph = match PlannerAgent::generate_plan(&ctx.client, &ctx.api_key, raw_directive)
        .await
    {
        Ok(g) => g,
        Err(e) => {
            return Err(TaskError::Planner(format!("Planner failed to decompose objective: {}", e)))
        }
    };

    // Directive-level deliverable pre-flight.
    //
    // infer_contract only sees structured criteria headers (WRITE_OK:,
    // REQUIRED ARTIFACTS:, etc.). A prose directive like "Write
    // mission_04_worker_recovery.md" produces zero required_artifact_paths,
    // so the existing check below passed vacuously — the planner was free
    // to drop the write, the DAG verified green, and the file was never
    // created. Supplement with the directive-level extractor, which handles
    // both prose ("write X.md") and structured criteria.
    let mut expected_paths: Vec<String> =
        crate::completion_engine::SubgoalCompletionEngine::infer_contract("ad_hoc", raw_directive)
            .required_artifact_paths
            .into_iter()
            .map(|a| a.path)
            .collect();
    for extra in
        crate::orchestrator_v2::planner::extract_write_targets_from_directive(raw_directive)
    {
        if !expected_paths.iter().any(|p| p == &extra) {
            expected_paths.push(extra);
        }
    }
    for expected_path in &expected_paths {
        // Require a structured mutation criterion (WRITE_OK:, DIFF_PATCH_OK:,
        // REPLACE_LINES_OK:, or PATCH_FUNCTION_OK:) matching expected_path.
        // Prose mentions in node.objective alone do not enforce writes at runtime.
        let has_write_node = graph.nodes.values().any(|n| {
            n.success_criteria.iter().any(|c| {
                let t = c.trim();
                if let Some(p) = t.strip_prefix("WRITE_OK:") {
                    return crate::deliverable_match::deliverable_matches(
                        p.trim(),
                        expected_path.as_str(),
                        raw_directive,
                    );
                }
                if let Some(rest) = t
                    .strip_prefix("DIFF_PATCH_OK:")
                    .or_else(|| t.strip_prefix("REPLACE_LINES_OK:"))
                    .or_else(|| t.strip_prefix("PATCH_FUNCTION_OK:"))
                {
                    let p = rest.split(':').next().unwrap_or("").trim();
                    return !p.is_empty()
                        && crate::deliverable_match::deliverable_matches(
                            p,
                            expected_path.as_str(),
                            raw_directive,
                        );
                }
                false
            })
        });
        if !has_write_node {
            return Err(TaskError::Planner(format!(
                "Directive requires writing '{}' but Planner produced no node for it. \
                 Refusing to run an incomplete DAG.",
                expected_path
            )));
        }
    }

    graph.compute_critical_path_priorities();
    let order = match graph.resolve_execution_order() {
        Ok(o) => o,
        Err(e) => return Err(TaskError::Planner(format!("Graph validation failed: {}", e))),
    };
    Ok((graph, order))
}

async fn persist_initial_plan(
    ctx: &TaskContext,
    plan_id: &str,
    raw_directive: &str,
    graph: &TaskGraph,
) -> Result<(), TaskError> {
    let initial_graph_json = match serde_json::to_string(&graph) {
        Ok(json) => json,
        Err(error) => {
            return Err(TaskError::Persistence(format!(
                "Could not serialize initial plan graph: {}",
                error
            )));
        }
    };
    let initial_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    if let Err(error) = ctx
        .memory
        .upsert_plan_run(&plan_id, raw_directive, &initial_graph_json, "Active", initial_now)
        .await
    {
        return Err(TaskError::Persistence(format!(
            "Plan {} was not stored; execution was not started: {}",
            plan_id, error
        )));
    }

    let _ = ctx.tx.send(
        serde_json::json!({
            "type": "LOG_EVENT",
            "payload": format!("[EXECUTIVE CORTEX] Plan {} persisted.", plan_id)
        })
        .to_string(),
    );
    Ok(())
}

fn build_node_mission(
    node: &TaskNode,
    task_outputs: &HashMap<String, String>,
    raw_directive: &str,
) -> (String, Vec<String>) {
    let mut task_context_history = String::new();

    if node.deps.is_empty() {
        task_context_history.push_str("[ROOT NODE - NO PREDECESSOR LINEAGE]\n");
    } else {
        for dep in &node.deps {
            if let Some(out) = task_outputs.get(dep) {
                let bounded_out = if out.len() > 1500 {
                    format!(
                        "{}... [TRUNCATED FOR CONTEXT BOUNDS]",
                        out.chars().take(1500).collect::<String>()
                    )
                } else {
                    out.clone()
                };
                task_context_history.push_str(&format!(
                    "---\n[DEPENDENCY LINEAGE FROM {}]:\n{}\n---\n",
                    dep, bounded_out
                ));
            } else {
                task_context_history.push_str(&format!(
                    "---\n[DEPENDENCY LINEAGE FROM {}]:\n[NO COMPLETED OUTPUT AVAILABLE]\n---\n",
                    dep
                ));
            }
        }
    }

    let lineage_inherit_only = !node.deps.is_empty()
        && crate::completion_engine::is_lineage_inherit_only_objective(&node.objective);

    let effective_success_contract = if lineage_inherit_only {
        vec!["DAG_LINEAGE_OK".to_string()]
    } else {
        node.success_criteria.clone()
    };

    let success_contract = if effective_success_contract.is_empty() {
        "[NO EXPLICIT SUCCESS CRITERIA — NODE MUST NOT BE AUTHORIZED AUTOMATICALLY]".to_string()
    } else {
        effective_success_contract
            .iter()
            .map(|criterion| format!("- {}", criterion))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let lineage_mode = if lineage_inherit_only { "LINEAGE MODE: INHERIT_ONLY\n" } else { "" };

    let combined_mission = format!(
        "{}OBJECTIVE: {}\nASSIGNED ROLE: {}\n\nMANDATORY NODE SUCCESS CRITERIA:\n{}\n\nNODE COMPLETION RULE: Every mandatory criterion must be physically evidenced before this node can be considered complete. Cortex belief alone is never sufficient.\n\nROOT DIRECTIVE CONTEXT:\n{}\n\nLINEAGE CONTEXT:\n{}",
        lineage_mode,
        node.objective,
        node.required_agent,
        success_contract,
        raw_directive,
        task_context_history
    );
    (combined_mission, effective_success_contract)
}

fn clean_reflection_evidence(evidence: &str) -> String {
    let (head, phys) = match evidence.find("[PHYSICAL SESSION EVIDENCE]") {
        Some(idx) => (&evidence[..idx], &evidence[idx..]),
        None => (evidence, ""),
    };
    let mut blocks: Vec<(bool, String)> = Vec::new();
    for line in head.lines() {
        if line.starts_with("- [Supports] ") || line.starts_with("- [Contradicts] ") {
            let is_halt = line.starts_with("- [Supports] [HALT]");
            blocks.push((is_halt, format!("{}\n", line)));
        } else if let Some((_, buf)) = blocks.last_mut() {
            buf.push_str(line);
            buf.push('\n');
        } else {
            blocks.push((false, format!("{}\n", line)));
        }
    }
    let last_halt = blocks.iter().rposition(|(is_halt, _)| *is_halt);
    let mut out = String::new();
    for (i, (is_halt, buf)) in blocks.into_iter().enumerate() {
        if is_halt && Some(i) != last_halt {
            continue;
        }
        out.push_str(&buf);
    }
    out.push_str(phys);
    out
}

async fn store_reflection_lessons(
    ctx: &TaskContext,
    plan_id: &str,
    task_id: &str,
    objective: &str,
    outcome: &MissionOutcome,
    is_success: bool,
) {
    if let Ok(report) = ctx.reflection_engine.reflect(outcome).await {
        for lesson in report.lessons {
            let tag = if is_success { "REFLECTION SUCCESS" } else { "REFLECTION ENGINE" };
            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "LOG_EVENT",
                    "payload": format!("[{}] {}", tag, lesson)
                })
                .to_string(),
            );

            let lesson_text: String = if is_success {
                format!("[VERIFIED_SUCCESS_LESSON] Objective: {} | {}", objective, lesson)
                    .chars()
                    .take(4000)
                    .collect()
            } else {
                format!("[REFLECTION_LESSON] Objective: {} | Insight: {}", objective, lesson)
            };

            let emb = nexus_substrate::vector_bridge::get_embedding(&ctx.api_key, &lesson_text)
                .await
                .ok();

            let res = ctx
                .memory
                .store_memory_with_episode(
                    "ReflectionEngine",
                    objective,
                    &lesson_text,
                    TaintLabel::INTERNAL,
                    emb,
                    &EpisodeContext {
                        plan_id: Some(plan_id.to_string()),
                        task_id: Some(task_id.to_string()),
                        session_id: None,
                        mission_id: None,
                    },
                )
                .await;

            if is_success {
                match res {
                    Ok(()) => tracing::info!(
                        "[FUSION] Stored verified successful experience for future recall."
                    ),
                    Err(error) => {
                        tracing::warn!("[FUSION] Failed to store successful lesson: {}", error)
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_node_cortex(
    ctx: &TaskContext,
    world_model: &Arc<WorldModel>,
    plan_id: &str,
    task_id: &str,
    node: &TaskNode,
    combined_mission: &str,
    task_outputs: &HashMap<String, String>,
    mission_had_failures: &mut bool,
) -> (bool, String) {
    let mut loop_cortex = CorticalLoop::new(
        ctx.api_key.clone(),
        world_model.clone(),
        ctx.memory.clone(),
        ctx.vmo_state.clone(),
        ctx.dist.clone(),
        ctx.tx.clone(),
    );

    loop_cortex.set_episode(EpisodeContext {
        plan_id: Some(plan_id.to_string()),
        task_id: Some(task_id.to_string()),
        session_id: None,
        mission_id: None,
    });

    let _ = ctx.tx.send(
        serde_json::json!({
            "type": "LOG_EVENT",
            "payload": format!("[CORTEX] Igniting Epistemic Session for Node {}", task_id)
        })
        .to_string(),
    );

    let ancestor_evidence = if !node.deps.is_empty() {
        node.deps
            .iter()
            .filter_map(|dep| task_outputs.get(dep))
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };

    match loop_cortex
        .ignite_with_evidence(
            combined_mission,
            if ancestor_evidence.is_empty() { None } else { Some(ancestor_evidence.as_str()) },
        )
        .await
    {
        Ok(CortexOutcome::CompletionProposed { belief, evidence }) => {
            let cleaned = clean_reflection_evidence(&evidence);
            let outcome = MissionOutcome {
                mission_id: uuid::Uuid::parse_str(task_id).unwrap_or_else(|_| uuid::Uuid::new_v4()),
                success: true,
                evidence_summary: cleaned,
                failures: vec![],
                successful_strategies: vec![node.objective.clone()],
                raw_telemetry: String::new(),
                failed_strategy_id: None,
            };
            store_reflection_lessons(ctx, plan_id, task_id, &node.objective, &outcome, true).await;
            (
                true,
                format!(
                    "[DAG NODE COMPLETE] Objective: {}\nBelief: {:.2}\nEvidence:\n{}",
                    node.objective, belief, evidence
                ),
            )
        }
        Ok(CortexOutcome::TurnsExhausted { best_belief, evidence }) => {
            let outcome = MissionOutcome {
                mission_id: uuid::Uuid::parse_str(task_id).unwrap_or_else(|_| uuid::Uuid::new_v4()),
                success: false,
                evidence_summary: "Turns exhausted without contract satisfaction.".to_string(),
                failures: vec![evidence.clone()],
                successful_strategies: vec![],
                raw_telemetry: String::new(),
                failed_strategy_id: None,
            };
            store_reflection_lessons(ctx, plan_id, task_id, &node.objective, &outcome, false).await;
            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "LOG_EVENT",
                    "payload": format!(
                        "[CORTEX INCOMPLETE] Node {} exhausted turns (best belief {:.2}).",
                        task_id, best_belief
                    )
                })
                .to_string(),
            );
            (
                false,
                format!(
                    "[DAG NODE INCOMPLETE] Objective: {}\nBest belief: {:.2}\nPartial evidence:\n{}",
                    node.objective, best_belief, evidence
                ),
            )
        }
        Err(e) => {
            *mission_had_failures = true;
            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "LOG_EVENT",
                    "payload": format!("[CORTEX FRACTURE] Node {} loop failed: {}", task_id, e)
                })
                .to_string(),
            );
            (false, format!("[DAG NODE FAILED] Ancestor node '{}' failed: {}", node.objective, e))
        }
    }
}

fn verify_node_outcome(
    task_id: &str,
    node: &TaskNode,
    cortex_proposed_completion: bool,
    execution_evidence: &str,
    verification_criteria: &[String],
) -> VerificationResult {
    let node_verification = if !cortex_proposed_completion {
        crate::orchestrator_v2::verifier::VerificationResult::Failure(
            "Cortex did not propose completion. Node completion is not authorized.".to_string(),
        )
    } else if verification_criteria.is_empty() {
        crate::orchestrator_v2::verifier::VerificationResult::Failure(
            "Node has no explicit success criteria. Independent completion proof is unavailable."
                .to_string(),
        )
    } else {
        let mut result = crate::orchestrator_v2::verifier::Verifier::verify_contract(
            &task_id,
            &execution_evidence,
            &verification_criteria,
        );
        // Bare CMD_OK proves only that SOME command succeeded. If the node
        // objective names a command, require evidence for that command.
        if matches!(result, crate::orchestrator_v2::verifier::VerificationResult::Success) {
            if let Some(cmd) = crate::completion_engine::extract_required_command(&node.objective) {
                let expected_fail = verification_criteria.iter().any(|c| c.contains("CMD_FAIL_OK"))
                    && execution_evidence
                        .lines()
                        .any(|l| l.trim_end() == format!("[CMD_ERR] Command: {cmd}"));
                if !expected_fail
                    && !crate::orchestrator_v2::verifier::Verifier::command_ok_for(
                        &execution_evidence,
                        &cmd,
                    )
                {
                    result = crate::orchestrator_v2::verifier::VerificationResult::Failure(
                        format!("Required command was never executed successfully: {}", cmd),
                    );
                }
            }
        }
        result
    };
    node_verification
}

#[allow(clippy::too_many_arguments)]
async fn record_node_and_checkpoint(
    ctx: &TaskContext,
    plan_id: &str,
    task_id: &str,
    node: &TaskNode,
    graph: &mut TaskGraph,
    execution_evidence: &str,
    node_verification: VerificationResult,
    planned_node_count: usize,
    completed_node_count: &mut usize,
    failed_nodes: &mut std::collections::HashSet<String>,
    mission_had_failures: &mut bool,
) -> Result<(), TaskError> {
    let node_verification_succeeded =
        matches!(node_verification, crate::orchestrator_v2::verifier::VerificationResult::Success);

    match node_verification {
        crate::orchestrator_v2::verifier::VerificationResult::Success => {
            *completed_node_count += 1;

            if let Some(graph_node) = graph.nodes.get_mut(task_id) {
                graph_node.status = crate::orchestrator_v2::task_graph::TaskStatus::Completed;
                graph_node.output_evidence = Some(execution_evidence.to_string());
            }

            // Structured DAG telemetry mirrors the authoritative production mutation.
            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "DAG_STATE",
                    "id": task_id,
                    "objective": node.objective,
                    "status": "COMPLETED"
                })
                .to_string(),
            );

            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "LOG_EVENT",
                    "payload": format!(
                        "[DAG NODE VERIFIED] {}/{} nodes completed: {}",
                        *completed_node_count,
                        planned_node_count,
                        node.objective
                    )
                })
                .to_string(),
            );
        }

        other => {
            *mission_had_failures = true;

            let reason = format!("{:?}", other);

            if let Some(graph_node) = graph.nodes.get_mut(task_id) {
                graph_node.status = crate::orchestrator_v2::task_graph::TaskStatus::Failed;
                graph_node.output_evidence =
                    Some(format!("{}\n[NODE VERIFICATION FAILED] {}", execution_evidence, reason));
            }

            // Structured DAG telemetry mirrors the authoritative production mutation.
            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "DAG_STATE",
                    "id": task_id,
                    "objective": node.objective,
                    "status": "FAILED"
                })
                .to_string(),
            );

            let _ = ctx.tx.send(
                serde_json::json!({
                    "type": "LOG_EVENT",
                    "payload": format!(
                        "[NODE VERIFICATION FAILED] {} :: {}",
                        node.objective, reason
                    )
                })
                .to_string(),
            );
        }
    }

    // Persist the verified node outcome before another node can be
    // dispatched. A failed checkpoint halts the DAG immediately.
    let checkpoint_graph_json = match serde_json::to_string(&graph) {
        Ok(json) => json,
        Err(error) => {
            return Err(TaskError::Persistence(format!(
                "Could not serialize checkpoint for plan {}: {}",
                plan_id, error
            )));
        }
    };
    let checkpoint_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    match ctx
        .memory
        .update_plan_run_checkpoint(&plan_id, &checkpoint_graph_json, "Active", checkpoint_now)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(TaskError::Persistence(format!(
                "Plan {} was no longer Active; downstream execution halted.",
                plan_id
            )));
        }
        Err(error) => {
            return Err(TaskError::Persistence(format!(
                "Checkpoint for plan {} failed; downstream execution halted: {}",
                plan_id, error
            )));
        }
    }

    // Completion requires BOTH authorization stages:
    //   Cortex CompletionProposed + deterministic contract verification.
    //
    // Any Cortex exhaustion/failure therefore reaches this halt path.
    if !node_verification_succeeded {
        failed_nodes.insert(task_id.to_string());
        let _ = ctx.tx.send(
            serde_json::json!({
                "type": "LOG_EVENT",
                "payload": format!(
                    "[DAG NODE FAILED] '{}' failed deterministic verification; dependent nodes will be skipped, independent nodes continue.",
                    task_id
                )
            })
            .to_string()
        );
    }
    Ok(())
}

async fn finalize_mission(
    ctx: &TaskContext,
    plan_id: &str,
    raw_directive: &str,
    graph: &TaskGraph,
    planned_node_count: usize,
    completed_node_count: usize,
    mission_had_failures: bool,
) -> Result<String, TaskError> {
    let final_graph_json = match serde_json::to_string(&graph) {
        Ok(json) => json,
        Err(error) => {
            return Err(TaskError::Persistence(format!(
                "Could not serialize final graph for plan {}: {}",
                plan_id, error
            )));
        }
    };
    // Directive-level deliverable check at mission completion.
    //
    // Even when every node verifies green, confirm that each write target
    // the directive named actually exists on disk. Catches silent false
    // success: node green, file absent. Common causes: planner
    // under-decomposition that the pre-flight missed, out-of-band file
    // deletion after write, or a write path that silently failed.
    let directive_dirs: Vec<String> = raw_directive
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| {
                !c.is_ascii_alphanumeric() && !matches!(c, '/' | '_' | '-' | '.')
            })
            .trim_end_matches('/')
            .to_string()
        })
        .filter(|w| !w.is_empty() && w.contains('/') && std::path::Path::new(w).is_dir())
        .collect();

    let missing_deliverables: Vec<String> =
        crate::orchestrator_v2::planner::extract_write_targets_from_directive(raw_directive)
            .into_iter()
            .filter(|p| {
                if std::path::Path::new(p).exists() {
                    return false;
                }

                if !p.contains('/') && directive_dirs.len() == 1 {
                    return !std::path::Path::new(&directive_dirs[0]).join(p).exists();
                }

                true
            })
            .collect();
    if !missing_deliverables.is_empty() {
        let _ = ctx.tx.send(
            serde_json::json!({
                "type": "LOG_EVENT",
                "payload": format!(
                    "[DAG INCOMPLETE] MISSION_DELIVERABLE_MISSING: directive named write deliverable(s) but the file(s) are absent from disk: {:?}. All planned nodes may have reported success, but the mission's stated deliverable was never produced.",
                    missing_deliverables
                )
            })
            .to_string()
        );
    }

    let final_status = if mission_had_failures
        || planned_node_count == 0
        || completed_node_count != planned_node_count
        || !missing_deliverables.is_empty()
    {
        "Aborted"
    } else {
        "Completed"
    };
    let final_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    match ctx
        .memory
        .update_plan_run_checkpoint(&plan_id, &final_graph_json, final_status, final_now)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(TaskError::Persistence(format!(
                "Plan {} could not transition from Active to {}.",
                plan_id, final_status
            )));
        }
        Err(error) => {
            return Err(TaskError::Persistence(format!(
                "Final {} transition for plan {} failed: {}",
                final_status, plan_id, error
            )));
        }
    }

    if mission_had_failures
        || planned_node_count == 0
        || completed_node_count != planned_node_count
        || !missing_deliverables.is_empty()
    {
        let _ = ctx.tx.send(
            serde_json::json!({
                "type": "LOG_EVENT",
                "payload": format!(
                    "[DAG INCOMPLETE] Plan {} completed {}/{} nodes.                      Whole mission completion is NOT authorized.",
                    plan_id,
                    completed_node_count,
                    planned_node_count
                )
            })
            .to_string()
        );

        let suffix = summarize_mission_answer(graph)
            .map(|s| format!(" | {}", s))
            .unwrap_or_default();
        Ok(format!("DAG/GoT Execution FINISHED WITH INCOMPLETE NODES.              Completed {}/{} nodes. Plan ID: {}{}",
            completed_node_count,
            planned_node_count,
            plan_id,
            suffix
        ))
    } else {
        let _ = ctx.tx.send(
            serde_json::json!({
                "type": "LOG_EVENT",
                "payload": format!(
                    "[DAG COMPLETE] All {}/{} planned nodes completed successfully.                      Whole-DAG completion authorized. Plan ID: {}",
                    completed_node_count,
                    planned_node_count,
                    plan_id
                )
            })
            .to_string()
        );

        let suffix = summarize_mission_answer(graph)
            .map(|s| format!(" | {}", s))
            .unwrap_or_default();
        Ok(format!("DAG/GoT Hybrid Execution Complete.              All {}/{} nodes completed. Plan ID: {}{}",
            completed_node_count,
            planned_node_count,
            plan_id,
            suffix
        ))
    }
}

fn strip_inherited_lineage(ev: &str) -> String {
    let mut out = String::with_capacity(ev.len());
    let mut in_lineage = false;
    for line in ev.lines() {
        let t = line.trim_start();
        if t.starts_with("[DAG LINEAGE INHERITED EVIDENCE") {
            in_lineage = true;
            continue;
        }
        if t.starts_with("[DAG LINEAGE COMPLETE") {
            in_lineage = false;
            continue;
        }
        if !in_lineage {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

fn is_marker_line(trimmed: &str) -> bool {
    let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.split(']').next()) else {
        return false;
    };
    !inner.is_empty()
        && inner.bytes().any(|b| b.is_ascii_uppercase())
        && inner
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b' ')
}

fn pick_halt_answer(halt_lines: &[String]) -> Option<String> {
    if halt_lines.is_empty()
        || halt_lines
            .first()
            .is_some_and(|l| l.starts_with("## Grounded Evidence Audit Summary"))
    {
        return None;
    }

    for (idx, line) in halt_lines.iter().enumerate() {
        let low = line.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "## result" | "### result" | "## conclusion" | "### conclusion" | "## summary" | "### summary"
        ) {
            if let Some(next) = halt_lines
                .iter()
                .skip(idx + 1)
                .find(|l| !l.starts_with('#') && !l.starts_with("```"))
            {
                return Some(next.clone());
            }
        }
    }

    for prefixes in [
        &[
            "result:",
            "**result**:",
            "**result:**",
            "conclusion:",
            "**conclusion**:",
            "verdict:",
            "**verdict**:",
            "summary:",
            "**summary**:",
        ][..],
        &["fix:", "**fix**:"][..],
    ] {
        if let Some(hit) = halt_lines.iter().find(|l| {
            let low = l.to_ascii_lowercase();
            prefixes.iter().any(|p| low.starts_with(p))
        }) {
            return Some(hit.clone());
        }
    }

    halt_lines
        .iter()
        .find(|l| {
            let low = l.to_ascii_lowercase();
            !l.starts_with('#')
                && !l.starts_with("```")
                && l.as_str() != "ANALYSIS_OK"
                && l.as_str() != "END OF REPORT"
                && !l.starts_with("- [")
                && !low.starts_with("all mandatory criteria")
                && !low.starts_with("**objective**")
                && !low.starts_with("objective:")
                && !low.starts_with("**evidence**")
                && !low.starts_with("evidence:")
                && !low.starts_with("**mandatory criterion")
        })
        .cloned()
        .or_else(|| {
            halt_lines
                .iter()
                .find(|l| !l.starts_with('#') && l.as_str() != "ANALYSIS_OK")
                .cloned()
        })
}

fn extract_node_answer(ev: &str) -> Option<String> {
    let own = strip_inherited_lineage(ev);

    let mut in_cmd = false;
    let mut in_stream = false;
    let mut cur_cmd_status: Option<String> = None;
    let mut cur_cmd_out: Vec<String> = Vec::new();
    let mut last_cmd: Option<(Option<String>, Vec<String>)> = None;

    let mut in_read = false;
    let mut cur_read_path: Option<String> = None;
    let mut cur_read_body: Vec<String> = Vec::new();
    let mut last_read: Option<(String, Vec<String>)> = None;

    let mut in_halt = false;
    let mut cur_halt_lines: Vec<String> = Vec::new();
    let mut last_halt: Vec<String> = Vec::new();

    let flush_cmd = |in_cmd: &mut bool,
                     in_stream: &mut bool,
                     cur_status: &mut Option<String>,
                     cur_out: &mut Vec<String>,
                     last_cmd: &mut Option<(Option<String>, Vec<String>)>| {
        if *in_cmd && (cur_status.is_some() || !cur_out.is_empty()) {
            *last_cmd = Some((cur_status.take(), std::mem::take(cur_out)));
        } else {
            *cur_status = None;
            cur_out.clear();
        }
        *in_cmd = false;
        *in_stream = false;
    };

    let flush_read = |in_read: &mut bool,
                      cur_path: &mut Option<String>,
                      cur_body: &mut Vec<String>,
                      last_read: &mut Option<(String, Vec<String>)>| {
        if *in_read {
            if let Some(rp) = cur_path.take() {
                if !cur_body.is_empty() {
                    *last_read = Some((rp, std::mem::take(cur_body)));
                }
            }
        }
        *cur_path = None;
        cur_body.clear();
        *in_read = false;
    };

    let flush_halt = |in_halt: &mut bool,
                      cur_lines: &mut Vec<String>,
                      last_halt: &mut Vec<String>| {
        if *in_halt && !cur_lines.is_empty() {
            *last_halt = std::mem::take(cur_lines);
        } else {
            cur_lines.clear();
        }
        *in_halt = false;
    };

    for raw in own.lines() {
        let t = raw.trim();
        if t.starts_with("[CMD_OK]") || t.starts_with("[CMD_ERR]") {
            flush_cmd(
                &mut in_cmd,
                &mut in_stream,
                &mut cur_cmd_status,
                &mut cur_cmd_out,
                &mut last_cmd,
            );
            flush_read(
                &mut in_read,
                &mut cur_read_path,
                &mut cur_read_body,
                &mut last_read,
            );
            flush_halt(&mut in_halt, &mut cur_halt_lines, &mut last_halt);
            in_cmd = true;
            continue;
        }
        if let Some(rest) = t.strip_prefix("[READ_OK]") {
            flush_cmd(
                &mut in_cmd,
                &mut in_stream,
                &mut cur_cmd_status,
                &mut cur_cmd_out,
                &mut last_cmd,
            );
            flush_read(
                &mut in_read,
                &mut cur_read_path,
                &mut cur_read_body,
                &mut last_read,
            );
            flush_halt(&mut in_halt, &mut cur_halt_lines, &mut last_halt);
            in_read = true;
            cur_read_path = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("[HALT]") {
            flush_cmd(
                &mut in_cmd,
                &mut in_stream,
                &mut cur_cmd_status,
                &mut cur_cmd_out,
                &mut last_cmd,
            );
            flush_read(
                &mut in_read,
                &mut cur_read_path,
                &mut cur_read_body,
                &mut last_read,
            );
            flush_halt(&mut in_halt, &mut cur_halt_lines, &mut last_halt);
            in_halt = true;
            let first = rest.trim();
            if !first.is_empty() {
                cur_halt_lines.push(first.to_string());
            }
            continue;
        }
        if in_cmd && (t.starts_with("[CMD_HASH]") || t.starts_with("[ACTION FAILED]")) {
            continue;
        }
        if is_marker_line(t) {
            flush_cmd(
                &mut in_cmd,
                &mut in_stream,
                &mut cur_cmd_status,
                &mut cur_cmd_out,
                &mut last_cmd,
            );
            flush_read(
                &mut in_read,
                &mut cur_read_path,
                &mut cur_read_body,
                &mut last_read,
            );
            flush_halt(&mut in_halt, &mut cur_halt_lines, &mut last_halt);
            continue;
        }

        if in_cmd {
            if let Some(s) = t.strip_prefix("Status:") {
                let st = s.trim();
                if !st.is_empty() {
                    cur_cmd_status = Some(st.to_string());
                }
            } else if t == "STDOUT:" || t == "STDERR:" {
                in_stream = true;
            } else if in_stream && !t.is_empty() {
                cur_cmd_out.push(t.to_string());
            }
        } else if in_read {
            if t == "FULL FILE CONTENT:" {
                continue;
            }
            if !t.is_empty() {
                cur_read_body.push(t.to_string());
            }
        } else if in_halt && !t.is_empty() {
            cur_halt_lines.push(t.to_string());
        }
    }

    flush_cmd(
        &mut in_cmd,
        &mut in_stream,
        &mut cur_cmd_status,
        &mut cur_cmd_out,
        &mut last_cmd,
    );
    flush_read(
        &mut in_read,
        &mut cur_read_path,
        &mut cur_read_body,
        &mut last_read,
    );
    flush_halt(&mut in_halt, &mut cur_halt_lines, &mut last_halt);

    let mut parts: Vec<String> = Vec::new();
    if let Some((status_opt, cmd_out)) = last_cmd {
        if let Some(status) = status_opt {
            parts.push(status);
        }
        let test_line = cmd_out.iter().find(|l| {
            l.starts_with("test result:")
                || l.contains("assertions passed")
                || (l.contains(" passed") && (l.contains(" failed") || l.contains(" in ")))
        });
        let err_line = cmd_out.iter().find(|l| {
            l.starts_with("error[")
                || l.starts_with("error:")
                || l.starts_with("AssertionError")
                || l.starts_with("SyntaxError")
                || l.starts_with("Traceback")
        });
        if let Some(tl) = test_line {
            parts.push(truncate_chars(tl, 160));
        } else if let Some(el) = err_line {
            parts.push(truncate_chars(el, 160));
        } else if !cmd_out.is_empty() {
            let joined = cmd_out.iter().take(2).cloned().collect::<Vec<_>>().join("; ");
            parts.push(truncate_chars(&joined, 160));
        } else if let Some((rp, read_body)) = &last_read {
            if !read_body.is_empty() {
                let body = read_body.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
                parts.push(truncate_chars(&format!("{}: {}", rp, body), 160));
            }
        }
    }

    if parts.is_empty() {
        if let Some(c) = pick_halt_answer(&last_halt) {
            parts.push(truncate_chars(&c, 200));
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(truncate_chars(&parts.join(" | "), 280))
    }
}

pub(crate) fn summarize_mission_answer(
    graph: &crate::orchestrator_v2::task_graph::TaskGraph,
) -> Option<String> {
    let referenced: std::collections::HashSet<&str> = graph
        .nodes
        .values()
        .flat_map(|n| n.deps.iter().map(String::as_str))
        .collect();

    let mut sinks: Vec<&crate::orchestrator_v2::task_graph::TaskNode> = graph
        .nodes
        .values()
        .filter(|n| !referenced.contains(n.id.as_str()))
        .collect();
    if sinks.is_empty() {
        sinks = graph.nodes.values().collect();
    }
    sinks.sort_by(|a, b| a.id.len().cmp(&b.id.len()).then_with(|| a.id.cmp(&b.id)));

    let summaries: Vec<String> = sinks
        .into_iter()
        .filter_map(|n| n.output_evidence.as_deref().and_then(extract_node_answer))
        .collect();

    if summaries.is_empty() {
        None
    } else {
        Some(truncate_chars(&summaries.join(" || "), 300))
    }
}

#[cfg(test)]
mod task_result_summary_tests {
    use super::*;
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn node(id: &str, deps: &[&str], ev: Option<&str>) -> TaskNode {
        TaskNode {
            id: id.to_string(),
            deps: deps.iter().map(|s| s.to_string()).collect(),
            required_agent: "CodeExecutor".to_string(),
            status: TaskStatus::Completed,
            objective: String::new(),
            success_criteria: Vec::new(),
            execution_state: TaskExecutionState::default(),
            output_evidence: ev.map(str::to_string),
            priority: 0,
        }
    }

    #[test]
    fn summarizes_test_pass_count_from_sink_ignoring_lineage() {
        let mut nodes = HashMap::new();
        nodes.insert("task_1".into(), node("task_1", &[], Some("[WRITE_OK] tmp/lib.rs")));
        nodes.insert(
            "task_2".into(),
            node(
                "task_2",
                &["task_1"],
                Some(
                    "[DAG LINEAGE INHERITED EVIDENCE sha256:abc]
                     [CMD_ERR]
Status: exit status: 99
STDERR:
error: stale
                     [DAG LINEAGE COMPLETE sha256:abc]
                     [CMD_OK] Command: rustc --test lib.rs && ./lib_test
                     Status: exit status: 0
                     STDOUT:
running 3 tests
test result: ok. 3 passed; 0 failed; 0 ignored
",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 0 | test result: ok. 3 passed; 0 failed; 0 ignored")
        );
    }

    #[test]
    fn summarizes_expected_compile_error_and_exit_code() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[WRITE_OK] broken.rs
                     [CMD_ERR] Command: rustc broken.rs
                     Status: exit status: 1
                     STDERR:
error[E0308]: mismatched types
 --> broken.rs:1:26
",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 1 | error[E0308]: mismatched types")
        );
    }

    #[test]
    fn summarizes_redirected_output_from_verification_read() {
        let mut nodes = HashMap::new();
        nodes.insert("task_1".into(), node("task_1", &[], Some("[WRITE_OK] data.json")));
        nodes.insert(
            "task_2".into(),
            node(
                "task_2",
                &["task_1"],
                Some(
                    "[CMD_OK] Command: python3 count.py > result.txt
                     Status: exit status: 0
                     (Command produced no output)
                     [WRITE_OK] tmp/stress/a8/result.txt
                     [READ_OK] tmp/stress/a8/result.txt
                     FULL FILE CONTENT:
3
",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 0 | tmp/stress/a8/result.txt: 3")
        );
    }

    #[test]
    fn summarizes_halt_result_section_when_no_command_ran() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[HALT] ANALYSIS_OK\n\n## Result\n\n**No difference.** Both produce \"Hello, Ada!\".\n",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("**No difference.** Both produce \"Hello, Ada!\".")
        );
    }

    #[test]
    fn trailing_header_only_cmd_ok_does_not_clobber_a2_or_a8() {
        let mut g_a2 = TaskGraph { nodes: HashMap::new() };
        g_a2.nodes.insert(
            "task_2".into(),
            node(
                "task_2",
                &[],
                Some(
                    "[CMD_OK] Command: rustc --test lib.rs && ./lib_test\nStatus: exit status: 0\n[CMD_HASH] abc\nSTDOUT:\n\nrunning 3 tests\ntest result: ok. 3 passed; 0 failed; 0 ignored\n\n[CMD_OK] Command: rustc --test lib.rs && ./lib_test\n[HALT] ## Execution Summary\n\n**Objective**: Compile lib.rs.\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g_a2).as_deref(),
            Some("exit status: 0 | test result: ok. 3 passed; 0 failed; 0 ignored")
        );

        let mut g_a8 = TaskGraph { nodes: HashMap::new() };
        g_a8.nodes.insert(
            "task_3".into(),
            node(
                "task_3",
                &[],
                Some(
                    "[CMD_OK] Command: python3 count.py > result.txt\nStatus: exit status: 0\n[CMD_HASH] cb48\n(Command produced no output)\n[WRITE_OK] tmp/stress/a8/result.txt\n\n[CMD_OK] Command: python3 count.py > result.txt\n\n[VERIFY_READ_PENDING] tmp/stress/a8/result.txt\n[READ_OK] tmp/stress/a8/result.txt\nFULL FILE CONTENT:\n3\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g_a8).as_deref(),
            Some("exit status: 0 | tmp/stress/a8/result.txt: 3")
        );
    }

    #[test]
    fn action_failed_line_inside_cmd_err_does_not_hide_stderr() {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[CMD_ERR] Command: rustc broken.rs\nStatus: exit status: 1\n[ACTION FAILED] Command execution completed with status: exit status: 1\n\nSTDERR:\nerror[E0308]: mismatched types\n --> broken.rs:1:26\n\n[CMD_ERR] Command: rustc broken.rs\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 1 | error[E0308]: mismatched types")
        );
    }

    #[test]
    fn summarizes_result_line_in_a5_halt_body() {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[HALT] ANALYSIS_OK\n\nAll mandatory criteria are physically evidenced:\n\n- [WRITE_OK] greet.py — confirmed written.\n\nRESULT: There is NO difference in output for the name \"Ada\".\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("RESULT: There is NO difference in output for the name \"Ada\".")
        );
    }
}
