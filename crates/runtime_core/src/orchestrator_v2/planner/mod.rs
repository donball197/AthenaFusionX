mod deliverables;
mod fallback;
mod rewrites;

#[cfg(test)]
#[path = "tests.rs"]
mod unit_tests;

pub(crate) use deliverables::extract_write_targets_from_directive;

use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
use anyhow::Result;
use deliverables::{
    apply_command_deliverable_criterion, apply_directive_constraints_to_writers,
    apply_post_write_read_and_report_criterion, apply_write_deliverable_criterion,
    is_short_plain_directive,
};
use reqwest::Client;
use rewrites::{
    apply_audit_recon_floor, apply_audit_search_rewrite, apply_patch_criterion_normalization,
    apply_read_only_search_rewrite, apply_report_deliverable_criterion,
    drop_abstract_checked_criteria, drop_placeholder_search_criteria,
    normalize_module_dir_read_criteria,
};
use std::collections::HashMap;

pub struct PlannerAgent;

impl PlannerAgent {
    pub async fn decompose_task(
        client: &Client,
        api_key: &str,
        directive: &str,
    ) -> Result<TaskGraph> {
        Self::generate_plan(client, api_key, directive).await
    }

    const PLANNER_RULES_TEMPLATE: &'static str = r#"These are cognitive capabilities available to the planner as planning concepts.
They are NOT native tools or executable actions.
Capability metadata does not grant filesystem, command, execution, or mutation authority.
All physical work must still be represented by the native task/action contracts and remains subject to Cortex, Critic, and deterministic completion verification.

Decompose the user DIRECTIVE into a TaskGraph JSON object with a 'nodes' map.
CRITICAL RULE [GRANULARITY]: Create exactly as many nodes as necessary. If the directive asks to audit/investigate the repository or write/generate a single cohesive report (e.g. 'mission_06_arm64_efficiency.md'), keep it as ONE node so the writer retains all read/search/command evidence in context.
CRITICAL RULE [SUCCESS CONTRACT]: EVERY real work node MUST contain a non-empty 'success_criteria' array. Each criterion MUST be deterministic and physically checkable from execution evidence. Use exact forms such as:
- "READ_OK:crates/runtime_core/src/router.rs"
- "READ_FUNCTION_OK:crates/runtime_core/src/router.rs:route"
- "SEARCH_CODE_OK:crates/runtime_core/src:ModelConfig" for a self-audit, or "SEARCH_CODE_OK:<external-dir>:<term>" only when the DIRECTIVE explicitly names that external path (never invent "/abs/path" or "/apps/external_repo"). For audit-style searches where a no-match is a valid finding, use the SEARCH_CHECKED_OK: form of either criterion (see [AUDIT SEARCH USES CHECKED FORM])
- "WRITE_OK:model_routing_analysis.md"
- "CMD_OK" (or "CMD_OK:<exact shell command>") only when the node objective explicitly requires executing a command. NEVER put English prose sentences inside CMD_OK: (e.g. NEVER write "CMD_OK:/tmp/bin exists and exits with status 0")
- "PATCH_FUNCTION_OK:path/to/file.rs:function_name"
- "DIFF_PATCH_OK:path/to/file.rs"
- For non-code files (.toml, .json, .yaml, .yml, .md, .txt, .ini, .cfg) ALWAYS use "DIFF_PATCH_OK:<path>" for a targeted edit. NEVER use PATCH_FUNCTION_OK for a config key or document section: it applies only to a real function in a source file.
- Use "WRITE_OK:<path>" when creating a new file; NEVER use "DIFF_PATCH_OK:", "REPLACE_LINES_OK:", or "PATCH_FUNCTION_OK:" for a file that does not yet exist unless an upstream dependency node creates it first.
- "ANALYSIS_OK" ONLY when the directive supplies the code or data to analyze inline, names no file to read or search, and asks for a written answer (audit, review, explanation). The answer must be delivered via halt.
Never use vague criteria such as "analysis complete", "understand the code", or "agent is satisfied".
CRITICAL RULE [DELIVERABLE PRESERVATION]: If the directive asks to read or search something AND then report, identify, audit or explain, keep that as ONE node whose objective states the full reporting requirement and required output format verbatim, with criteria ["READ_OK:<path>", "ANALYSIS_OK"]. Never reduce such a node to only the read step. Similarly, if the directive asks to create/write/modify files AND then read them back and report or compare findings inline, preserve the full read-back and reporting requirements verbatim in the node objective (or a dependent verify/report node) with READ_OK:<path> for every written file plus ANALYSIS_OK when no separate report file is written.
CRITICAL RULE [INLINE ANALYSIS]: When the directive contains the code to audit inline and does not name a file to read, use exactly ["ANALYSIS_OK"]. Never add READ_OK or SEARCH_CODE_OK for files the directive does not name.
CRITICAL RULE [CRITERION-ACTION CONSISTENCY]: Every success criterion MUST correspond to an action the node actually requires. NEVER add "CMD_OK" unless the node objective explicitly requires executing a command. NEVER add "WRITE_OK", "PATCH_FUNCTION_OK", "DIFF_PATCH_OK", or another mutation criterion unless the node explicitly requires that mutation. NEVER add a criterion merely because it appears in these examples.
CRITICAL RULE [READ-ONLY MISSIONS]: If the DIRECTIVE declares READ-ONLY, read only, audit only, or explicitly says not to modify source files, READ-ONLY intent is absolute. NEVER emit WRITE_OK, PATCH_FUNCTION_OK, DIFF_PATCH_OK, or any other mutation success criterion for that mission. This remains true even when the directive asks to synthesize, summarize, document, export, or report findings. The final audit/report must be delivered in the response rather than written to disk.
CRITICAL RULE [MULTI-STEP OBJECTIVES]: If a node requires multiple distinct investigations, include one explicit criterion for each required evidence type/path/query. Every criterion must be satisfied before the node can be completed.
CRITICAL RULE [MATHEMATICAL DERIVATION]: If the directive asks to compute, verify, or derive an algebraic matrix, table, logic evaluation, or commutative property, the node MUST require writing and executing a programmatic script (e.g. Python or Rust) to calculate the answer deterministically. The success criterion MUST be `CMD_OK` for executing that script. Do NOT let the model perform mental arithmetic directly into a markdown report.
CRITICAL RULE [JSON ESCAPING]: Do NOT use raw newlines inside JSON strings. Use \n.
CRITICAL RULE [ROUTER LOCATION]: Only refer to 'crates/runtime_core/src/router.rs' when the directive is actually about directive routing. Do NOT force 'router.rs' for mission-completion, verifier, executor, or worker-lifecycle audits; inspect the relevant runtime_core modules instead.
CRITICAL RULE [DEPENDENCY INFERENCE]: If one task reads, parses, or consumes a file or resource that another task generates, writes, or produces, the consuming task's 'deps' array MUST include the producing task's id. Never schedule a read of a path before the task that creates it.
CRITICAL RULE [TERMINAL STEPS]: A directive step that is purely a control-flow or meta instruction with no tool call and no file output (e.g. "halt", "stop", "done", "finish execution", "end mission") is NOT real work and MUST NOT become its own node. Omit it from the graph entirely -- mission completion is handled automatically once all real work nodes finish.
CRITICAL RULE [WRITE STEPS ARE NEVER TERMINAL]: Any instruction to write, export, generate, or synthesize a file or report (e.g. "use synthesize_report", "write to X.md", "output a document to Y") IS real work and MUST become its own node with the exact output file path stated in its objective, even when the directive immediately follows it with a halt instruction. Never omit a write/output step.
CRITICAL RULE [CONDITIONAL REMEDIATION]: Do not create a separate downstream node whose entire purpose is to "fix", "remediate", or "correct" something that a prior diagnostic node has not yet confirmed exists. When a directive says something like "check X, then fix any issues found" or "run tests and correct all errors", scope that as a SINGLE node (e.g. "check X and fix any issues found") rather than splitting diagnosis and remediation into two nodes -- the outcome depends on what the diagnostic step actually discovers, and a separate node presupposes there is necessarily something to fix.
CRITICAL RULE [EXACT COMMAND PRESERVATION]: When the DIRECTIVE contains a literal shell command -- introduced by phrases such as "Use execute_command to run exactly:", "run this command:", "execute:", or a fenced command block -- the corresponding node's objective MUST embed that exact command verbatim, including every URL, path, SHA, branch name, and flag. NEVER paraphrase a URL or path into prose. The Strategist generates actions from the node objective alone and cannot recover a URL that was paraphrased into "clone the repository". Paraphrasing a factual URL into a description is a data-loss bug, not a style preference. Example: if the DIRECTIVE says `run exactly: git clone https://github.com/Org/Repo.git /apps/repo`, the node objective MUST contain the string `git clone https://github.com/Org/Repo.git /apps/repo` verbatim, not "clone the Org/Repo repository to /apps/repo".
CRITICAL RULE [TEST & CODE SPECIFICATION PRESERVATION]: When the DIRECTIVE enumerates module symbols, classes, functions, parenthetical behavior checklists, error/exception branches, edge cases, or target test counts for a code or test file to write, the corresponding write node's objective MUST preserve EVERY named symbol, parenthetical behavior list, error condition, and target test count verbatim rather than compressing them to bare symbol names.
CRITICAL RULE [AUDIT SEARCH USES CHECKED FORM]: When the mission is an audit, analysis, survey, verification, investigation, or report AND does not include a subsequent patch/fix/replace step on the searched code, emit every search criterion as SEARCH_CHECKED_OK:<path>:<term>, not SEARCH_CODE_OK:. A documented no-match is a VALID audit finding (e.g., 'no todo! macros in bins/'). Only use SEARCH_CODE_OK when a later node consumes the match to patch, replace, or rewrite existing code. When in doubt on an audit mission, prefer SEARCH_CHECKED_OK. Do NOT turn abstract prompt nouns or multi-word English topic descriptions (such as 'reliability', 'worker', 'verify complete', 'planner output validation', 'critic verification', or 'mission-status reporting') into mandatory SEARCH_CHECKED_OK criteria—only emit SEARCH_CHECKED_OK for concrete single-token code identifiers, macros, filenames, or literal code substrings (e.g. 'verify_contract', 'validate_success_contracts', 'planner.rs').
CRITICAL RULE [NO INVENTED IDENTIFIERS]: NEVER guess or invent code symbol names (such as MirrorWorkerClient, MirrorConfig, health_check, dispatch_task, or FooTest) in SEARCH_CODE_OK: or SEARCH_CHECKED_OK: unless that exact identifier appears verbatim in the DIRECTIVE. When the DIRECTIVE describes concepts in prose (e.g. "Locate worker client, configuration, health check... starting with crates/foo.rs"), use READ_OK:<path> on the named files instead of guessing symbol names to search for.\nCRITICAL RULE [CHECKED SEARCH EVIDENCE]: SEARCH_CHECKED_OK:<target-path>:<term> means the specified path/query must be searched successfully. A positive MATCHES result OR the executor's exact 'No code matches found in specified path.' outcome satisfies this criterion. Use SEARCH_CODE_OK when the term MUST be found. Never substitute SEARCH_CHECKED_OK for a positive-match requirement. Preserve the exact target path and query.
CRITICAL RULE [AUDIT / REPORT NODES — GROUNDING]:
When the current node’s objective is an analysis, survey, audit, review, or report
AND the node does NOT contain a subsequent patch / replace / rewrite step:

1. Any identifier, path, function name, struct name, or string that appears
   verbatim inside previously acquired READ_OK, CMD_OK, SEARCH_CODE_OK, or
   SEARCH_CHECKED_OK evidence is considered GROUNDED for descriptive use.

2. You may freely name those identifiers in the report. You do NOT need a
   `pub` definition, a public API claim, or an extra search to “prove” them.

3. The only things still forbidden are:
   - Inventing symbols that never appeared in the evidence
   - Claiming behaviour that the evidence does not support
   - Treating private / local items as if they were part of a public API
     (you may still describe what the source does)

4. Prefer the exact wording and line references that appear in the evidence
   over paraphrasing.

5. If the report must mention a symbol that is only present as a call site
   or local binding, simply describe the observed behaviour. Do not claim
   it is a public item.

This rule takes precedence over any general “must prove public definition”
grounding check for pure audit/report nodes.

CRITICAL RULE [AUDIT / REPORT NODES]: When the node objective is to produce an analysis, survey, audit, or report (and contains no subsequent patch/replace step), identifiers that appear verbatim in previously acquired READ_OK, CMD_OK, or SEARCH_CODE_OK evidence MAY be referenced descriptively. They do NOT need to be proven as `pub` items. Only inventing new public APIs or claiming un-evidenced behaviour is forbidden.

CRITICAL RULE [TARGET-PATH BINDING FOR CODE SEARCHES]: This rule governs the <target-path> field of BOTH `SEARCH_CODE_OK:` and `SEARCH_CHECKED_OK:` criteria; the [AUDIT SEARCH USES CHECKED FORM] rule above determines which form to use. A bare SEARCH_CODE_OK:<term> criterion defaults the search root to crates/runtime_core/src inside the local workspace, which is only correct for self-audits. Whenever the mission's target code lives in a different directory, the criterion MUST use the form SEARCH_CODE_OK:<target-path>:<term> OR SEARCH_CHECKED_OK:<target-path>:<term> (per the [AUDIT SEARCH USES CHECKED FORM] rule above), where <target-path> is copied verbatim from the mission text. The target path may be absolute (for example an entry starting with a single forward slash) or workspace-relative (for example a path starting with vendor/, apps/, bins/, or drones/). Do not invent a path, and do not reuse any path that appears elsewhere in this instruction: use the exact path the mission names. If the mission says the clone lives at vendor/external_repo, the criterion is SEARCH_CODE_OK:vendor/external_repo:<term>. If the mission says the clone lives at an absolute path, use that absolute path verbatim."#;

    pub(super) fn is_explicit_search_memory_directive(directive: &str) -> bool {
        let lower_directive = directive.to_lowercase();
        let has_structured_criteria = directive.contains("READ_OK:")
            || directive.contains("READ_FULL_OK:")
            || directive.contains("WRITE_OK:")
            || directive.contains("SEARCH_CODE_OK:")
            || directive.contains("SEARCH_CHECKED_OK:")
            || directive.contains("READ_FUNCTION_OK:")
            || directive.contains("PATCH_FUNCTION_OK:")
            || directive.contains("DIFF_PATCH_OK:")
            || directive.contains("CMD_OK");
        let has_numbered_steps = lower_directive.contains("step 1")
            || lower_directive.contains("step 2")
            || lower_directive.contains("step 3");
        let has_explicit_memory_criterion = lower_directive.contains("search_memory_ok:");

        !has_structured_criteria
            && !has_numbered_steps
            && !has_explicit_memory_criterion
            && (crate::completion_engine::any_word_unnegated(directive, &["searchmemory"])
                || crate::completion_engine::any_word_unnegated(directive, &["search_memory"])
                || (crate::completion_engine::any_word_unnegated(directive, &["search"])
                    && crate::completion_engine::any_word_unnegated(directive, &["memory"])
                    && is_short_plain_directive(directive)))
    }

    pub(super) fn build_planner_payload(directive: &str) -> serde_json::Value {
        let capability_catalog = nexus_algorithms::CapabilityRegistry::render_catalog();
        let prompt = format!(
            r#"You are the Lead DAG Planner Agent for AthenaFusionX.

COGNITIVE CAPABILITY REFERENCE:
{}

{}
DIRECTIVE: {}
OUTPUT ONLY VALID JSON with this exact structure:
{{
  "nodes": {{
    "task_1": {{
      "id": "task_1",
      "deps": [],
      "required_agent": "CodeAnalyzer",
      "objective": "...",
      "success_criteria": ["<criterion physically produced by this node's required action>"]
    }}
  }}
}}"#,
            capability_catalog,
            Self::PLANNER_RULES_TEMPLATE,
            directive
        );
        serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }
        })
    }

    pub(super) fn resolve_planner_result(
        text_res: Result<String>,
        directive: &str,
    ) -> Result<TaskGraph> {
        match text_res {
            Ok(text) => match Self::parse_task_graph(&text, directive) {
                Ok(graph) if !graph.nodes.is_empty() => Ok(graph),
                Ok(_) => Err(anyhow::anyhow!(
                    "Planner produced an empty task graph for a non-empty directive."
                )),
                Err(parse_error) => {
                    tracing::warn!(
                        "Planner output could not be parsed into a valid task graph: {}",
                        parse_error
                    );
                    Self::create_fallback_graph(directive)
                }
            },
            Err(error) => {
                tracing::warn!(
                    "Planner model call failed; attempting deterministic fallback: {}",
                    error
                );
                Self::create_fallback_graph(directive)
            }
        }
    }

    pub(super) fn normalize_generated_graph(mut graph: TaskGraph, directive: &str) -> TaskGraph {
        normalize_module_dir_read_criteria(&mut graph);
        apply_patch_criterion_normalization(&mut graph, directive);
        drop_placeholder_search_criteria(&mut graph, directive);
        apply_read_only_search_rewrite(&mut graph, directive);
        apply_audit_search_rewrite(&mut graph, directive);
        drop_abstract_checked_criteria(&mut graph);
        apply_write_deliverable_criterion(&mut graph, directive);
        apply_command_deliverable_criterion(&mut graph, directive);
        apply_directive_constraints_to_writers(&mut graph, directive);
        apply_post_write_read_and_report_criterion(&mut graph, directive);
        apply_audit_recon_floor(&mut graph, directive);
        apply_report_deliverable_criterion(&mut graph, directive);
        Self::infer_write_before_consume_deps(&mut graph);
        graph
    }

    pub async fn generate_plan(
        client: &Client,
        api_key: &str,
        directive: &str,
    ) -> Result<TaskGraph> {
        if Self::is_explicit_search_memory_directive(directive) {
            return Ok(Self::create_search_memory_graph(directive));
        }
        if Self::is_mathematical_derivation_directive(directive) {
            return Ok(Self::create_mathematical_verification_graph(directive));
        }

        let payload = Self::build_planner_payload(directive);
        let models = match nexus_algorithms::Router::select("plan") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };

        let text_res = crate::epistemic_engine::EpistemicEngine::safe_api_call(
            client, api_key, &models, &payload,
        )
        .await;

        Self::resolve_planner_result(text_res, directive)
            .map(|graph| Self::normalize_generated_graph(graph, directive))
    }

    pub(super) fn parse_task_graph(text: &str, directive: &str) -> Result<TaskGraph> {
        let trimmed = text.trim();
        let clean = trimmed
            .split_once('\n')
            .and_then(|(first, rest)| {
                let fl = first.trim();
                if fl != "```" && !fl.eq_ignore_ascii_case("```json") {
                    return None;
                }
                if let Some((body, last)) = rest.rsplit_once('\n') {
                    (last.trim() == "```").then(|| body.trim())
                } else {
                    (rest.trim() == "```").then_some("")
                }
            })
            .unwrap_or(trimmed)
            .to_string();

        if let Ok(mut graph) = serde_json::from_str::<TaskGraph>(&clean) {
            Self::strip_terminal_nodes(&mut graph);
            Self::sanitize_unknown_criteria(&mut graph);
            if !graph.nodes.is_empty() {
                Self::validate_success_contracts(&graph)?;
                return Ok(graph);
            }
        }

        if let (Some(start), Some(end)) = (clean.find('{'), clean.rfind('}')) {
            if start <= end {
                let slice = &clean[start..=end];
                if let Ok(mut graph) = serde_json::from_str::<TaskGraph>(slice) {
                    Self::strip_terminal_nodes(&mut graph);
                    Self::sanitize_unknown_criteria(&mut graph);
                    if !graph.nodes.is_empty() {
                        Self::validate_success_contracts(&graph)?;
                        return Ok(graph);
                    }
                }
            }
        }

        if let Ok(nodes_arr) = serde_json::from_str::<Vec<serde_json::Value>>(&clean) {
            let mut map = HashMap::new();
            for (idx, item) in nodes_arr.into_iter().enumerate() {
                let id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        let f_id = format!("task_fallback_{}", idx);
                        tracing::warn!(
                            "Missing task ID in graph, auto-generating unique fallback: {}",
                            f_id
                        );
                        f_id
                    });

                let obj = item
                    .get("objective")
                    .or_else(|| item.get("description"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(directive)
                    .to_string();

                let lower_obj = obj.trim().to_lowercase();
                if lower_obj == "halt"
                    || lower_obj == "halt."
                    || lower_obj == "halt execution"
                    || lower_obj == "halt execution."
                    || lower_obj.starts_with("halt execution")
                {
                    continue;
                }

                let deps = item
                    .get("deps")
                    .or_else(|| item.get("dependencies"))
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect()
                    })
                    .unwrap_or_default();
                let agent = item
                    .get("required_agent")
                    .or_else(|| item.get("agent"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("CodeAnalyzer")
                    .to_string();

                let success_criteria = item
                    .get("success_criteria")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect()
                    })
                    .unwrap_or_default();

                map.insert(
                    id.clone(),
                    TaskNode {
                        id,
                        deps,
                        required_agent: agent,
                        status: TaskStatus::Pending,
                        objective: obj,
                        success_criteria,
                        execution_state: TaskExecutionState::default(),
                        output_evidence: None,
                        priority: idx + 1,
                    },
                );
            }
            if !map.is_empty() {
                let mut graph = TaskGraph { nodes: map };
                Self::sanitize_unknown_criteria(&mut graph);
                Self::validate_success_contracts(&graph)?;
                return Ok(graph);
            }
        }

        Self::create_fallback_graph(directive)
    }

    pub(super) fn objective_requires_command(objective: &str) -> bool {
        let lower = objective.to_lowercase();
        lower.contains("command")
            || lower.contains("execute ")
            || lower.starts_with("run ")
            || crate::completion_engine::any_word_unnegated(
                &lower,
                &["execute", "run", "pytest", "unittest"],
            )
            || lower.contains("cargo test")
            || lower.contains("cargo check")
            || lower.contains("npm test")
            || lower.contains("go test")
            || crate::completion_engine::extract_required_command(objective).is_some()
    }

    pub(super) fn sanitize_unknown_criteria(graph: &mut TaskGraph) {
        for node in graph.nodes.values_mut() {
            let has_known = node
                .success_criteria
                .iter()
                .any(|c| crate::orchestrator_v2::verifier::Verifier::is_known_criterion(c));
            if !has_known {
                continue;
            }
            node.success_criteria.retain(|c| {
                let t = c.trim();
                let keep = t.is_empty()
                    || t == "NODE_OBJECTIVE_EXECUTED_AND_VERIFIED"
                    || crate::orchestrator_v2::verifier::Verifier::is_known_criterion(t);
                if !keep {
                    tracing::warn!("PLANNER_CRITERION_DROPPED node={} criterion={:?}", node.id, c);
                }
                keep
            });
        }
    }

    pub(super) fn validate_success_contracts(graph: &TaskGraph) -> Result<()> {
        for node in graph.nodes.values() {
            if node.success_criteria.is_empty() {
                return Err(anyhow::anyhow!(
                    "Planner produced real work node '{}' without success criteria.",
                    node.id
                ));
            }

            if node.success_criteria.iter().any(|criterion| criterion.trim().is_empty()) {
                return Err(anyhow::anyhow!(
                    "Planner produced real work node '{}' with an empty success criterion.",
                    node.id
                ));
            }

            if node
                .success_criteria
                .iter()
                .any(|criterion| criterion.trim() == "NODE_OBJECTIVE_EXECUTED_AND_VERIFIED")
            {
                return Err(anyhow::anyhow!(
                    "Planner produced invalid self-attestation criterion for node '{}': NODE_OBJECTIVE_EXECUTED_AND_VERIFIED is not independent verification evidence.",
                    node.id
                ));
            }

            if let Some(unknown) = node
                .success_criteria
                .iter()
                .find(|c| !crate::orchestrator_v2::verifier::Verifier::is_known_criterion(c))
            {
                return Err(anyhow::anyhow!(
                    "Planner produced unknown success criterion for node '{}': '{}'.",
                    node.id,
                    unknown
                ));
            }

            // CMD_OK is a physical command-execution contract. Do not allow
            // the planner model to attach it to read/search/audit work merely
            // because it appeared in the prompt examples. Reuse the
            // completion engine's authoritative contract inference so the
            // planner and executor cannot disagree about whether a command
            // is actually required by the objective.
            //
            // infer_contract's has_write and command-condition branches are
            // mutually exclusive except for the narrow leads_with_command_verb
            // case (objective must literally START WITH "execute "/"run ").
            // CRITICAL RULE [MATHEMATICAL DERIVATION] mandates a compound
            // objective of the shape "write a script ... and execute it to
            // compute ...", which contains a write verb NOT at the start of
            // the text -- so infer_contract always takes the has_write path
            // and never emits CommandMarkerAcquired/CommandExecutionVerified
            // for these nodes, making command_required permanently false and
            // rejecting every mathematical-derivation node the planner
            // produces. Confirmed root cause (2026-09-26): the ALL/ANY
            // duality-verification mission failed at the planner stage on
            // every attempt with "objective does not require command
            // execution", before any DAG node ever ran.
            //
            // Fix: also accept a standalone, independent signal that the
            // objective explicitly names an execute/run action anywhere in
            // its text (not just leading it) -- this is deliberately looser
            // than infer_contract's classification, since CRITICAL RULE
            // [CRITERION-ACTION CONSISTENCY] already tells the planner model
            // not to attach CMD_OK unless the node genuinely requires command
            // execution; this check exists to catch hallucinated/copied
            // criteria, not to double as a strict grammar classifier.
            if node.success_criteria.iter().any(|criterion| criterion.trim() == "CMD_OK") {
                let inferred = crate::completion_engine::SubgoalCompletionEngine::infer_contract(
                    &node.id,
                    &node.objective,
                );

                let command_required = inferred.conditions.iter().any(|condition| {
                    matches!(
                        condition,
                        crate::completion_engine::CompletionCondition::CommandMarkerAcquired
                            | crate::completion_engine::CompletionCondition::CommandExecutionVerified { .. }
                    )
                }) || Self::objective_requires_command(&node.objective);

                if !command_required {
                    return Err(anyhow::anyhow!(
                        "Planner produced invalid CMD_OK contract for node '{}': objective does not require command execution.",
                        node.id
                    ));
                }
            }
        }

        Ok(())
    }

    pub(super) fn strip_terminal_nodes(graph: &mut TaskGraph) {
        let terminal_ids: Vec<String> = graph
            .nodes
            .iter()
            .filter(|(_, node)| {
                let obj = node.objective.trim().to_lowercase();
                // ⚡ FIX: Don't strip nodes that include a file path (a write step)
                if obj.contains(".md") || obj.contains(".json") || obj.contains(".rs") {
                    return false;
                }
                obj == "halt"
                    || obj == "halt."
                    || obj == "halt execution"
                    || obj == "halt execution."
                    || obj.starts_with("halt execution")
                    || obj.starts_with("stop execution")
                    || obj.starts_with("end mission")
            })
            .map(|(id, _)| id.clone())
            .collect();

        for id in terminal_ids {
            graph.nodes.remove(&id);
        }
    }

    /// Ensure any node consuming or patching a path (`READ_OK`, `READ_FUNCTION_OK`,
    /// `DIFF_PATCH_OK`, `PATCH_FUNCTION_OK`, `REPLACE_LINES_OK`) depends on
    /// sibling nodes that create/write that path (`WRITE_OK`), unless doing so
    /// would introduce a dependency cycle.
    pub(super) fn infer_write_before_consume_deps(graph: &mut TaskGraph) {
        fn write_ok_path(c: &str) -> Option<&str> {
            c.trim().strip_prefix("WRITE_OK:").map(str::trim).filter(|s| !s.is_empty())
        }

        fn consumed_path(c: &str) -> Option<&str> {
            let t = c.trim();
            if let Some(p) = t
                .strip_prefix("READ_OK:")
                .or_else(|| t.strip_prefix("READ_FULL_OK:"))
                .or_else(|| t.strip_prefix("READ_CHUNK_OK:"))
                .or_else(|| t.strip_prefix("DIFF_PATCH_OK:"))
                .or_else(|| t.strip_prefix("REPLACE_LINES_OK:"))
            {
                let p = p.trim();
                return (!p.is_empty()).then_some(p);
            }
            if let Some(rest) =
                t.strip_prefix("READ_FUNCTION_OK:").or_else(|| t.strip_prefix("PATCH_FUNCTION_OK:"))
            {
                return rest.rsplit_once(':').map(|(p, _)| p.trim()).filter(|s| !s.is_empty());
            }
            None
        }

        fn reaches(graph: &TaskGraph, start: &str, target: &str) -> bool {
            let mut visited = std::collections::HashSet::new();
            let mut stack = vec![start.to_string()];
            while let Some(cur) = stack.pop() {
                if cur == target {
                    return true;
                }
                if !visited.insert(cur.clone()) {
                    continue;
                }
                if let Some(node) = graph.nodes.get(&cur) {
                    for dep in &node.deps {
                        stack.push(dep.clone());
                    }
                }
            }
            false
        }

        let mut ids: Vec<String> = graph.nodes.keys().cloned().collect();
        ids.sort();

        let writers: Vec<(String, Vec<String>)> = ids
            .iter()
            .filter_map(|id| {
                let node = graph.nodes.get(id)?;
                let paths: Vec<String> = node
                    .success_criteria
                    .iter()
                    .filter_map(|c| write_ok_path(c).map(ToString::to_string))
                    .collect();
                (!paths.is_empty()).then(|| (id.clone(), paths))
            })
            .collect();

        for consumer_id in &ids {
            let Some(consumer) = graph.nodes.get(consumer_id) else { continue };
            let consumer_writes: Vec<String> = consumer
                .success_criteria
                .iter()
                .filter_map(|c| write_ok_path(c).map(ToString::to_string))
                .collect();
            let consumer_reads: Vec<String> = consumer
                .success_criteria
                .iter()
                .filter_map(|c| consumed_path(c).map(ToString::to_string))
                .collect();
            if consumer_reads.is_empty() {
                continue;
            }

            let mut to_add = Vec::new();
            for (producer_id, producer_writes) in &writers {
                if producer_id == consumer_id {
                    continue;
                }
                let matches_path = producer_writes.iter().any(|wp| {
                    !consumer_writes
                        .iter()
                        .any(|cw| crate::evidence_paths::paths_equivalent(wp, cw))
                        && consumer_reads
                            .iter()
                            .any(|cr| crate::evidence_paths::paths_equivalent(wp, cr))
                });
                if matches_path
                    && !consumer.deps.contains(producer_id)
                    && !reaches(graph, producer_id, consumer_id)
                {
                    to_add.push(producer_id.clone());
                }
            }

            if !to_add.is_empty() {
                if let Some(c_mut) = graph.nodes.get_mut(consumer_id) {
                    c_mut.deps.extend(to_add);
                }
            }
        }
    }
}

#[cfg(test)]
mod dep_inference_tests {
    use super::*;
    use crate::orchestrator_v2::scheduler::Scheduler;

    #[test]
    fn verify_read_node_depends_on_sibling_write_nodes() {
        let mut nodes = HashMap::new();
        for (i, path) in [
            "tmp/stress/a1/add.rs",
            "tmp/stress/a1/add.py",
            "tmp/stress/a1/add.ts",
            "tmp/stress/a1/add.go",
            "tmp/stress/a1/Add.svelte",
        ]
        .iter()
        .enumerate()
        {
            let id = format!("task_{}", i + 1);
            nodes.insert(
                id.clone(),
                TaskNode {
                    id,
                    deps: vec![],
                    required_agent: "CodeAnalyzer".into(),
                    status: TaskStatus::Pending,
                    objective: format!("Create {path}"),
                    success_criteria: vec![format!("WRITE_OK:{path}")],
                    execution_state: TaskExecutionState::default(),
                    output_evidence: None,
                    priority: i + 1,
                },
            );
        }
        nodes.insert(
            "task_6".into(),
            TaskNode {
                id: "task_6".into(),
                deps: vec![],
                required_agent: "CodeAnalyzer".into(),
                status: TaskStatus::Pending,
                objective: "Verify all five files exist on disk using read_file.".into(),
                success_criteria: vec![
                    "READ_OK:tmp/stress/a1/add.rs".into(),
                    "READ_OK:tmp/stress/a1/add.py".into(),
                    "READ_OK:tmp/stress/a1/add.ts".into(),
                    "READ_OK:tmp/stress/a1/add.go".into(),
                    "READ_OK:tmp/stress/a1/Add.svelte".into(),
                ],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 6,
            },
        );

        let mut graph = PlannerAgent::normalize_generated_graph(
            TaskGraph { nodes },
            "Create and verify all five files.",
        );
        let ready = Scheduler::prepare_ready_tasks(&mut graph);
        assert!(!ready.contains(&"task_6".to_string()));
        assert_eq!(ready.len(), 5);
        assert_eq!(
            graph.nodes["task_6"].deps,
            vec!["task_1", "task_2", "task_3", "task_4", "task_5"]
        );
    }
}
