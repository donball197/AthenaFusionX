use super::{TaskContext, TaskError};
use crate::orchestrator_v2::task_graph::TaskGraph;
use crate::orchestrator_v2::planner::PlannerAgent;
use super::summary::summarize_mission_answer;

pub(super) async fn plan_and_preflight(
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

pub(super) async fn persist_initial_plan(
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
        .upsert_plan_run(plan_id, raw_directive, &initial_graph_json, "Active", initial_now)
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

pub(super) async fn finalize_mission(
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
        .update_plan_run_checkpoint(plan_id, &final_graph_json, final_status, final_now)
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

