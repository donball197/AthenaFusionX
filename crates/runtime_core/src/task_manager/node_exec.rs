use super::{TaskContext, TaskError};
use crate::cognition::traits::{MissionOutcome, Reflector};
use crate::cortical_loop::{CortexOutcome, CorticalLoop};
use crate::orchestrator_v2::task_graph::{TaskGraph, TaskNode};
use crate::orchestrator_v2::verifier::VerificationResult;
use crate::world_model::WorldModel;
use nexus_substrate::episode::EpisodeContext;
use nexus_substrate::taint::TaintLabel;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn build_node_mission(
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
    let (head, phys) = match evidence.find(crate::evidence_markers::tag::PHYSICAL_SESSION_EVIDENCE)
    {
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

pub(super) async fn store_reflection_lessons(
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
pub(super) async fn execute_node_cortex(
    ctx: &TaskContext,
    world_model: &Arc<WorldModel>,
    plan_id: &str,
    task_id: &str,
    node: &TaskNode,
    combined_mission: &str,
    task_outputs: &HashMap<String, String>,
    mission_had_failures: &mut bool,
) -> (bool, String, Option<MissionOutcome>) {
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
            (
                true,
                format!(
                    "[DAG NODE COMPLETE] Objective: {}\nBelief: {:.2}\nEvidence:\n{}",
                    node.objective, belief, evidence
                ),
                Some(outcome),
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
                None,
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
            (
                false,
                format!("[DAG NODE FAILED] Ancestor node '{}' failed: {}", node.objective, e),
                None,
            )
        }
    }
}

pub(super) fn verify_node_outcome(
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
            task_id,
            execution_evidence,
            verification_criteria,
        );
        // Bare CMD_OK proves only that SOME command succeeded. If no explicit
        // CMD_OK:<cmd> / COMMAND_OK:<cmd> criterion was present and the node
        // objective names a command, require evidence for that command.
        if matches!(result, crate::orchestrator_v2::verifier::VerificationResult::Success) {
            let has_explicit_cmd_criterion = verification_criteria
                .iter()
                .any(|c| c.starts_with("CMD_OK:") || c.starts_with("COMMAND_OK:"));
            if !has_explicit_cmd_criterion {
                if let Some(cmd) =
                    crate::completion_engine::extract_required_command(&node.objective)
                {
                    let expected_fail = verification_criteria
                        .iter()
                        .any(|c| c.contains("CMD_FAIL_OK"))
                        && execution_evidence.lines().any(|l| {
                            l.trim_end()
                                == format!("{} Command: {cmd}", crate::evidence_markers::tag::CMD_ERR)
                        });
                    if !expected_fail
                        && !crate::orchestrator_v2::verifier::Verifier::command_ok_for(
                            execution_evidence,
                            &cmd,
                        )
                    {
                        result = crate::orchestrator_v2::verifier::VerificationResult::Failure(
                            format!("Required command was never executed successfully: {}", cmd),
                        );
                    }
                }
            }
        }
        result
    };
    node_verification
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_node_and_checkpoint(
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
        .update_plan_run_checkpoint(plan_id, &checkpoint_graph_json, "Active", checkpoint_now)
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


#[cfg(test)]
mod verify_node_outcome_tests {
    use super::verify_node_outcome;
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskNode, TaskStatus};
    use crate::orchestrator_v2::verifier::VerificationResult;

    fn node_with_objective(objective: &str, criteria: Vec<String>) -> TaskNode {
        TaskNode {
            id: "task_1".to_string(),
            objective: objective.to_string(),
            required_agent: "CodeAnalyzer".to_string(),
            deps: vec![],
            status: TaskStatus::Running,
            success_criteria: criteria,
            execution_state: TaskExecutionState::default(),
            output_evidence: None,
            priority: 0,
        }
    }

    #[test]
    fn explicit_cmd_criterion_with_paraphrased_pytest_objective_succeeds() {
        let criteria = vec![
            "WRITE_OK:subpkg/tests/test_alpha.py".to_string(),
            "CMD_OK:cd subpkg && source .venv/bin/activate && python -m pytest tests/test_alpha.py -v"
                .to_string(),
        ];
        let node = node_with_objective(
            "Write subpkg/tests/test_alpha.py. After writing the file, run pytest tests/test_alpha.py -v and report success.",
            criteria.clone(),
        );
        let evidence = concat!(
            "[WRITE_OK] subpkg/tests/test_alpha.py\n",
            "[CMD_OK] Command: cd subpkg && source .venv/bin/activate && python -m pytest tests/test_alpha.py -v\n",
            "Status: exit status: 0\n",
            "12 passed in 0.42s\n",
        );
        assert_eq!(
            verify_node_outcome("task_1", &node, true, evidence, &criteria),
            VerificationResult::Success
        );
    }

    #[test]
    fn bare_cmd_ok_accepts_venv_python_m_pytest_for_pytest_objective() {
        let criteria = vec!["CMD_OK".to_string()];
        let node = node_with_objective(
            "After writing the file, run pytest tests/test_alpha.py -v",
            criteria.clone(),
        );
        let evidence = concat!(
            "[CMD_OK] Command: cd subpkg && source .venv/bin/activate && python -m pytest tests/test_alpha.py -v\n",
            "Status: exit status: 0\n",
        );
        assert_eq!(
            verify_node_outcome("task_1", &node, true, evidence, &criteria),
            VerificationResult::Success
        );
    }

    #[test]
    fn bare_cmd_ok_still_rejects_mismatched_target() {
        let criteria = vec!["CMD_OK".to_string()];
        let node = node_with_objective(
            "After writing the file, run pytest tests/test_alpha.py -v",
            criteria.clone(),
        );
        let evidence = concat!(
            "[CMD_OK] Command: cd subpkg && python -m pytest tests/test_beta.py -v\n",
            "Status: exit status: 0\n",
        );
        assert!(matches!(
            verify_node_outcome("task_1", &node, true, evidence, &criteria),
            VerificationResult::Failure(_)
        ));
    }
}
