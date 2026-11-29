use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactSpec {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum CompletionCondition {
    ReadMarkerAcquired,
    /// Path-bound read requirement: evidence must contain a [READ_OK] or
    /// [READ_CHUNK_OK] File: <path> marker whose recorded path matches
    /// `path` exactly.
    ReadPathAcquired {
        path: String,
    },
    SearchMarkerAcquired,
    /// Term-bound search requirement: evidence must contain a
    /// [SEARCH_CODE_OK] marker whose recorded query matches `term`
    /// (substring, case-insensitive -- mirrors the tolerance already
    /// given to action_matches_strategy's search_code: query check in
    /// cortical_loop.rs). Confirmed root cause of a mission-scoped
    /// SEARCH_CODE_OK:<path>:<term> criterion being satisfied by an
    /// unrelated inherited [SEARCH_CODE_OK] marker from a completely
    /// different search (e.g. via SearchMemory recall or DAG lineage),
    /// because the bare SearchMarkerAcquired this criterion previously
    /// collapsed into carries no term or path at all.
    SearchTermAcquired {
        term: String,
    },
    /// Path/query-bound successful search. Unlike SearchTermAcquired,
    /// this accepts the executor's exact no-match outcome as proof that
    /// the requested location was successfully checked.
    SearchCheckedAcquired {
        target: String,
    },
    SearchMemoryMarkerAcquired,
    WriteMarkerAcquired,
    /// Path-bound write requirement: evidence must contain a [WRITE_OK]
    /// marker whose recorded path matches `path` exactly.
    WritePathAcquired {
        path: String,
    },
    PatchMarkerAcquired,
    /// Kind- and path-bound patch requirement. Mirrors the verifier's
    /// `PATCH_FUNCTION_OK:<path>:<fn>`, `DIFF_PATCH_OK:<path>`, and
    /// `REPLACE_LINES_OK:<path>` criteria exactly. Prevents the cortex
    /// from terminating on `[PATCH_FUNCTION_OK]` when the contract requires
    /// `[DIFF_PATCH_OK]` (or vice versa). `PatchMarkerAcquired` remains
    /// for inference paths that cannot determine a specific kind/path.
    PatchPathAcquired {
        kind: String,
        path: String,
        function_name: Option<String>,
    },
    CommandMarkerAcquired,
    CommandExecutionVerified {
        command: String,
    },
    /// Mathematical derivation execution has a deliberately broader
    /// evidence compatibility rule than ordinary command execution.
    /// This must remain explicit so mathematical evidence can never
    /// satisfy an unrelated CommandExecutionVerified contract.
    MathematicalExecutionVerified {
        command: String,
    },
    LineageEvidenceAcquired,
    ReadFunctionMarkerAcquired {
        path: String,
        function_name: String,
    },
    SourceCodeEvidenceRequired,
    /// Inline-analysis nodes: the deliverable is the HALT answer itself.
    HaltDelivered,
    MinBeliefScore(f32),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubgoalContract {
    pub node_id: String,
    pub objective: String,
    pub conditions: Vec<CompletionCondition>,
    pub is_mutation_task: bool,
    /// True when the mission declares read-only intent ("READ-ONLY",
    /// "read only", "audit only", or "do not modify any source files").
    /// When set, the cortical loop refuses every write/patch/synthesize
    /// action before the ActionGate is consulted, regardless of what
    /// later task text says. Absolute block: a read-only mission cannot
    /// mutate the substrate.
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub required_artifact_paths: Vec<ArtifactSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CognitiveBudget {
    pub max_turns: u32,
    pub max_model_calls: u32,
    pub model_calls_made: u32,
}

impl CognitiveBudget {
    pub fn default_for_node() -> Self {
        Self { max_turns: 60, max_model_calls: 150, model_calls_made: 0 }
    }

    pub fn record_call(&mut self) {
        self.model_calls_made += 1;
    }

    pub fn is_exhausted(&self, current_turn: u32) -> bool {
        current_turn >= self.max_turns || self.model_calls_made >= self.max_model_calls
    }
}

pub struct SubgoalCompletionEngine;

mod artifact_extractor;
mod command_parser;
mod mission_scopes;
mod objective_classifier;
pub(crate) use artifact_extractor::extract_required_artifact_paths;
pub(crate) use command_parser::extract_required_command;
pub(crate) use mission_scopes::MissionScopes;
pub(crate) use objective_classifier::{
    any_word_unnegated, is_host_observation_objective, is_lineage_inherit_only_objective,
    math_command_satisfied, requires_semantic_verification, structural_analysis_target,
};

/// Collect every target named on a `<marker><target>` line of a mission.
///
/// Unlike `extract_named_target` (single first-match), this scans the
/// entire objective, deduplicates, and returns targets in order of
/// appearance.
pub(crate) fn extract_all_named_targets(objective: &str, marker: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = objective[search_from..].find(marker) {
        let pos = search_from + rel;
        let remainder = &objective[pos + marker.len()..];
        if let Some(line) = remainder.lines().next() {
            let target = line.trim().trim_matches('`').trim_matches('"');
            if !target.is_empty() && !out.iter().any(|t| t == target) {
                out.push(target.to_string());
            }
        }
        search_from = pos + marker.len();
    }
    out
}

fn detect_read_only(text: &str) -> bool {
    let lower = text.to_lowercase();
    const PHRASES: &[&str] = &[
        "read-only",
        "read only",
        "audit only",
        "do not modify any",
        "don't modify any",
        "without modifying any",
        "do not modify files",
        "don't modify files",
        "without modifying files",
        "do not modify, create",
        "do not modify/create",
        "do not write any",
        "don't write any",
        "without writing any",
        "do not create any",
        "don't create any",
        "do not change any",
        "don't change any",
        "no files may be modified",
        "must not be modified",
        "must not modify",
    ];
    PHRASES.iter().any(|p| lower.contains(p))
}

fn declared_criteria_contract(
    node_id: &str,
    criteria_text: &str,
    full_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    let mut conditions: Vec<CompletionCondition> = Vec::new();
    let mut required_artifact_paths: Vec<ArtifactSpec> = Vec::new();

    for path in extract_all_named_targets(criteria_text, "READ_OK:") {
        conditions.push(CompletionCondition::ReadPathAcquired { path });
    }

    for path in extract_all_named_targets(criteria_text, "WRITE_OK:") {
        if read_only && path.trim().ends_with(".rs") {
            continue;
        }
        conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
        required_artifact_paths.push(ArtifactSpec {
            path,
            reason: if read_only {
                "report deliverable under read-only audit".into()
            } else {
                "output_deliverable".into()
            },
        });
    }

    if !read_only {
        let mut pushed_typed_patch = false;
        for target in extract_all_named_targets(criteria_text, "DIFF_PATCH_OK:") {
            let path = target.trim().to_string();
            if !path.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "DIFF_PATCH_OK".to_string(),
                    path,
                    function_name: None,
                });
                pushed_typed_patch = true;
            }
        }
        for target in extract_all_named_targets(criteria_text, "REPLACE_LINES_OK:") {
            let path = target.trim().to_string();
            if !path.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "REPLACE_LINES_OK".to_string(),
                    path,
                    function_name: None,
                });
                pushed_typed_patch = true;
            }
        }
        for target in extract_all_named_targets(criteria_text, "PATCH_FUNCTION_OK:") {
            let mut parts = target.splitn(2, ':');
            let p = parts.next().unwrap_or("").trim().to_string();
            let f = parts.next().unwrap_or("").trim().to_string();
            if !p.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "PATCH_FUNCTION_OK".to_string(),
                    path: p,
                    function_name: if f.is_empty() { None } else { Some(f) },
                });
                pushed_typed_patch = true;
            }
        }
        if !pushed_typed_patch
            && (criteria_text.contains("PATCH_FUNCTION_OK:")
                || criteria_text.contains("DIFF_PATCH_OK:")
                || criteria_text.contains("REPLACE_LINES_OK:"))
        {
            conditions.push(CompletionCondition::PatchMarkerAcquired);
        }
    }

    for target in extract_all_named_targets(criteria_text, "SEARCH_CODE_OK:") {
        // Preserve the full "<path>:<term>" form. Stripping the path collapsed
        // `crates:unimplemented!` and `bins:unimplemented!` into one bare
        // term, so a single `crates` search satisfied both criteria and the
        // cortex declared terminal before the `bins` search ran. The DAG
        // verifier must see the same path binding. search_term_satisfied
        // already enforces the path:term contract.
        conditions.push(CompletionCondition::SearchTermAcquired { term: target });
    }

    for target in extract_all_named_targets(criteria_text, "SEARCH_CHECKED_OK:") {
        conditions.push(CompletionCondition::SearchCheckedAcquired { target });
    }

    if criteria_text.contains("SEARCH_MEMORY_OK") {
        conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
    }

    if criteria_text.contains("DAG_LINEAGE_OK")
        || criteria_text.contains("LINEAGE MODE: INHERIT_ONLY")
    {
        conditions.push(CompletionCondition::LineageEvidenceAcquired);
    }

    if let Some(pos) = criteria_text.find("READ_FUNCTION_OK:") {
        let remainder = &criteria_text[pos + "READ_FUNCTION_OK:".len()..];
        let target =
            remainder.lines().next().unwrap_or("").trim().trim_matches('`').trim_matches('"');
        let mut parts = target.splitn(2, ':');
        let path = parts.next().unwrap_or("").trim().to_string();
        let function_name = parts.next().unwrap_or("").trim().to_string();
        if !path.is_empty() && !function_name.is_empty() {
            conditions
                .push(CompletionCondition::ReadFunctionMarkerAcquired { path, function_name });
        }
    }

    if criteria_text.contains("CMD_OK") {
        if let Some(command) = extract_required_command(full_text) {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        } else {
            conditions.push(CompletionCondition::CommandMarkerAcquired);
        }
    }

    if conditions.is_empty() {
        return None;
    }

    let only_search_markers = conditions.iter().all(|c| {
        matches!(
            c,
            CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
        )
    });
    let has_output = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::WritePathAcquired { .. }
                | CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )
    });
    let has_recon = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadMarkerAcquired
                | CompletionCondition::ReadFunctionMarkerAcquired { .. }
                | CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
                | CompletionCondition::SourceCodeEvidenceRequired
        )
    });

    if has_recon && !only_search_markers {
        let threshold = if has_output { 0.75 } else { 0.65 };
        conditions.push(CompletionCondition::MinBeliefScore(threshold));
    }

    // Analysis-intent contract must also require source-code evidence,
    // even when the criteria block declares only search markers.
    //
    // Confirmed defect (2026-11-13): a mission whose criteria were two
    // SEARCH_CHECKED_OK: targets plus ANALYSIS_OK produced a contract of
    // [SearchCheckedAcquired, SearchCheckedAcquired] that could be
    // satisfied without reading any file. Patch G added the same check
    // in infer_contract's intent-detection path, but that path is
    // bypassed because declared_criteria_contract returns early when
    // any recognized criterion is present. The fix must live HERE.
    //
    // SEARCH_CHECKED_OK accepts documented no-match as success, so it
    // cannot establish that source was inspected. SEARCH_CODE_OK
    // requires matches to be found, which is genuine evidence that
    // code exists at the target. Only the checked form needs the
    // additional constraint.
    let has_analysis_signal =
        criteria_text.contains("ANALYSIS_OK") || requires_semantic_verification(full_text);
    let has_checked_search = criteria_text.contains("SEARCH_CHECKED_OK:");
    let has_explicit_read_or_positive_search = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadMarkerAcquired
                | CompletionCondition::ReadFunctionMarkerAcquired { .. }
                | CompletionCondition::SearchTermAcquired { .. }
        )
    });
    let is_inherit_only = criteria_text.contains("DAG_LINEAGE_OK")
        || criteria_text.contains("LINEAGE MODE: INHERIT_ONLY");
    if (only_search_markers || has_output)
        && !has_explicit_read_or_positive_search
        && !is_inherit_only
        && has_analysis_signal
        && has_checked_search
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired))
    {
        conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
    }

    // ANALYSIS_OK means the deliverable is the halt report itself. A
    // node that declares ANALYSIS_OK must produce one, no matter what
    // other criteria it carries. Without this, a SEARCH_CHECKED_OK +
    // ANALYSIS_OK node can satisfy its physical criteria and terminate
    // without emitting the report its objective asked for.
    if criteria_text.contains("ANALYSIS_OK")
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
    {
        conditions.push(CompletionCondition::HaltDelivered);
    }

    let has_source_mutation = conditions.iter().any(|c| match c {
        CompletionCondition::PatchMarkerAcquired
        | CompletionCondition::PatchPathAcquired { .. } => true,
        CompletionCondition::WritePathAcquired { path } => path.trim().ends_with(".rs"),
        _ => false,
    });
    Some(SubgoalContract {
        node_id: node_id.to_string(),
        objective: full_text.to_string(),
        is_mutation_task: if read_only { has_source_mutation } else { has_output },
        read_only,
        conditions,
        required_artifact_paths,
    })
}

impl SubgoalCompletionEngine {
    fn infer_contract_raw(node_id: &str, objective: &str) -> SubgoalContract {
        let scopes = MissionScopes::parse(objective);
        let inference_text = scopes.inference_text();
        let objective: &str = &inference_text;

        let obj_lower = objective.trim().to_lowercase();
        let classify_text = obj_lower
            .strip_prefix("objective:")
            .or_else(|| obj_lower.strip_prefix("objective"))
            .unwrap_or(&obj_lower)
            .trim();

        let mut conditions = Vec::new();
        let mut is_mutation_task = false;

        // READ-ONLY INTENT DETECTION.
        //
        // When the mission declares read-only intent, set this flag on the
        // contract. The cortical loop's handle_execute refuses every write,
        // patch, and synthesize action when this flag is set, before the
        // ActionGate is consulted. This is an absolute block: it does not
        // depend on the strategist's proposal, the critic's approval, or
        // the planner's DAG shape.
        //
        // The heuristic matches the declaration forms used by real
        // missions. Matching is on the already-lowercased objective text,
        // so case is irrelevant. See also cortical_loop::handle_execute.
        // Marker-string authority lives in the criteria block, not in
        // the whole mission text. A mission that merely *discusses* a
        // marker (e.g. an audit documenting the executor) must not be
        // treated as declaring that marker as a requirement.
        // FOREVER FIX: only *source* mutation criteria force read_only=false.
        // A report WRITE_OK of a non-.rs path must not disarm read-only intent.
        let declared_source_mutation = scopes.criteria.contains("PATCH_FUNCTION_OK:")
            || scopes.criteria.contains("DIFF_PATCH_OK:")
            || scopes.criteria.contains("REPLACE_LINES_OK:")
            || scopes.criteria.lines().any(|l| {
                let t = l.trim_start();
                t.starts_with("WRITE_OK:")
                    && t.strip_prefix("WRITE_OK:")
                        .map(|p| p.trim().ends_with(".rs"))
                        .unwrap_or(false)
            });
        let read_only = !declared_source_mutation
            && (detect_read_only(objective)
                || detect_read_only(scopes.root_directive)
                || crate::cortical::read_only_gate::mission_read_only_intent(objective)
                || crate::cortical::read_only_gate::mission_read_only_intent(
                    scopes.root_directive,
                ));

        if let Some(contract) =
            declared_criteria_contract(node_id, scopes.criteria, objective, read_only)
        {
            return contract;
        }

        // Explicit PATCH_FUNCTION_OK contract.
        //
        // Guarded by !read_only so a READ-ONLY mission whose text also
        // mentions patch_function cannot produce a mutation condition.
        // Without this, the contract would carry PatchMarkerAcquired
        // alongside read_only = true, and the invariant "read-only never
        // mutates" would rely solely on the execute-time refusal in
        // cortical_loop::handle_execute rather than being true by
        // construction.
        if (scopes.criteria.contains("PATCH_FUNCTION_OK:")
            || (classify_text.contains("patch_function")
                && !classify_text.contains("read_function")))
            && !read_only
        {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::PatchMarkerAcquired],
                is_mutation_task: true,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // Explicit READ_FUNCTION_OK contract:
        if let Some(pos) = scopes.criteria.find("READ_FUNCTION_OK:") {
            let remainder = &scopes.criteria[pos + "READ_FUNCTION_OK:".len()..];
            let target =
                remainder.lines().next().unwrap_or("").trim().trim_matches('`').trim_matches('"');
            let mut parts = target.splitn(2, ':');
            let path = parts.next().unwrap_or("").trim().to_string();
            let func = parts.next().unwrap_or("").trim().to_string();
            if !path.is_empty() && !func.is_empty() {
                return SubgoalContract {
                    node_id: node_id.to_string(),
                    objective: objective.to_string(),
                    conditions: vec![CompletionCondition::ReadFunctionMarkerAcquired {
                        path,
                        function_name: func,
                    }],
                    is_mutation_task: false,
                    read_only,
                    required_artifact_paths: Vec::new(),
                };
            }
        }

        if objective.contains("LINEAGE MODE: INHERIT_ONLY")
            || classify_text.contains("lineage mode: inherit_only")
            || is_lineage_inherit_only_objective(classify_text)
        {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::LineageEvidenceAcquired],
                is_mutation_task: false,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // Negative-evidence probes (e.g. "read a nonexistent file, then halt"): the target
        // path is declared absent, so ReadPathAcquired can never be met. The halt that
        // quotes the substrate failure is the deliverable; the verifier still judges it.
        if is_negative_evidence_probe(classify_text) {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::HaltDelivered],
                is_mutation_task: false,
                read_only: true,
                required_artifact_paths: Vec::new(),
            };
        }

        // Inline-analysis contract: no reads, searches, report writes, or belief threshold.
        let has_non_source_write_ok = extract_all_named_targets(scopes.criteria, "WRITE_OK:")
            .into_iter()
            .any(|p| !p.trim().ends_with(".rs"));
        if scopes.criteria.contains("ANALYSIS_OK")
            && !scopes.criteria.contains("READ_OK:")
            && !scopes.criteria.contains("SEARCH_CODE_OK:")
            && !scopes.criteria.contains("SEARCH_CHECKED_OK:")
            && !has_non_source_write_ok
        {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::HaltDelivered],
                is_mutation_task: false,
                read_only: true,
                required_artifact_paths: Vec::new(),
            };
        }

        // Native host observation is a physical execution contract.
        // It must take precedence over generic "inspect/investigate" source
        // analysis because the requested facts exist only in live host state.
        if is_host_observation_objective(classify_text) {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::CommandExecutionVerified {
                    command: "uptime; df -h /; free -m".to_string(),
                }],
                is_mutation_task: false,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // A directive that LEADS with an explicit command verb
        // ("Execute ...", "Run ...") followed by a recognized binary is a
        // command objective, not a mutation objective, even when its
        // verification clause references a previously-applied "patch" as
        // a noun. This mirrors the precedence of `generate_hypotheses`,
        // which checks `extract_required_command` before any patch/write
        // intent detection. Without this check, `infer_contract` would
        // classify "Execute cargo check -p foo to verify the patch
        // compiles" as a mutation task and require PatchMarkerAcquired,
        // which command execution can never satisfy.
        //
        // The guard is intentionally narrow: only apply when the
        // directive *begins* with the command verb, so that a compound
        // directive like "Patch X and then run cargo check" is not
        // silently downgraded to a command-only contract that discards
        // the patch requirement.
        // The mathematical planner emits this explicit contract marker.
        // It is a protocol boundary, not inference from arbitrary evidence
        // strings such as "ALL TABLE".
        if objective.contains("MATHEMATICAL_EXECUTION_VERIFIED:") {
            if let Some(command) = extract_required_command(objective) {
                return SubgoalContract {
                    node_id: node_id.to_string(),
                    objective: objective.to_string(),
                    conditions: vec![CompletionCondition::MathematicalExecutionVerified {
                        command,
                    }],
                    is_mutation_task: false,
                    read_only,
                    required_artifact_paths: Vec::new(),
                };
            }
        }

        let leads_with_command_verb =
            classify_text.starts_with("execute ") || classify_text.starts_with("run ");
        if leads_with_command_verb {
            if let Some(command) = extract_required_command(objective) {
                return SubgoalContract {
                    node_id: node_id.to_string(),
                    objective: objective.to_string(),
                    conditions: vec![CompletionCondition::CommandExecutionVerified { command }],
                    is_mutation_task: false,
                    read_only,
                    required_artifact_paths: Vec::new(),
                };
            }
        }

        // Detect every material intent independently.
        //
        // A compound objective such as:
        //   read X, search Y, analyze findings, write Z
        //
        // must produce an AND contract:
        //   READ + SEARCH + WRITE + evidence threshold
        //
        // Previously the write/mutation branch was mutually exclusive with
        // reconnaissance, causing WRITE_OK to masquerade as full completion.

        let has_patch =
            any_word_unnegated(classify_text, &["patch", "apply", "fix", "remediate", "mutate"]);

        let has_write = any_word_unnegated(
            classify_text,
            &["write", "export", "save", "implement", "integrate", "create", "synthesize"],
        );

        let has_read_intent =
            any_word_unnegated(classify_text, &["read", "inspect", "examine", "review", "open"]);

        let has_search_memory_intent =
            any_word_unnegated(classify_text, &["searchmemory", "search_memory"])
                || (any_word_unnegated(classify_text, &["search"])
                    && any_word_unnegated(classify_text, &["memory"])
                    && !is_host_observation_objective(classify_text));

        let has_search_intent =
            any_word_unnegated(classify_text, &["search", "find", "scan", "grep", "locate"])
                && !has_search_memory_intent;

        let has_analysis_intent = any_word_unnegated(
            classify_text,
            &[
                "analyze",
                "analyse",
                "analysis",
                "investigate",
                "audit",
                "compare",
                "comparison",
                "synthesize",
                "synthesis",
            ],
        );

        // EXPLICIT NATIVE TOOL CONTRACT:
        // SearchMemory is authoritative when explicitly requested. Do not
        // reinterpret the directive as filesystem search, source analysis,
        // command execution, or a generic belief-threshold task.
        // SearchMemory is authoritative when explicitly requested -- BUT
        // when the mission ALSO names path-bound criteria (READ_OK:,
        // WRITE_OK:), do not discard them. Fall through so the intent
        // block below preserves every declared criterion.
        let has_explicit_path_bound = scopes.criteria.contains("READ_OK:")
            || scopes.criteria.contains("WRITE_OK:")
            || scopes.criteria.contains("SEARCH_CODE_OK:")
            || scopes.criteria.contains("SEARCH_CHECKED_OK:")
            || scopes.criteria.contains("SEARCH_MEMORY_OK:")
            || scopes.criteria.contains("PATCH_FUNCTION_OK:")
            || scopes.criteria.contains("READ_FUNCTION_OK:");
        if has_search_memory_intent && !has_explicit_path_bound {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::SearchMemoryMarkerAcquired],
                is_mutation_task: false,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // Detect explicit path-bound criteria. When present, they are
        // authoritative for their respective category: emit one typed
        // condition per named target instead of the path-blind default.
        // Every OTHER declared criterion is preserved.
        let read_targets = extract_all_named_targets(scopes.criteria, "READ_OK:");
        let write_targets = extract_all_named_targets(scopes.criteria, "WRITE_OK:");
        let search_code_terms = extract_all_named_targets(scopes.criteria, "SEARCH_CODE_OK:");
        let search_checked_targets =
            extract_all_named_targets(scopes.criteria, "SEARCH_CHECKED_OK:");
        let search_memory_terms = extract_all_named_targets(scopes.criteria, "SEARCH_MEMORY_OK:");
        let has_path_bound_reads = !read_targets.is_empty();
        let has_path_bound_writes = !write_targets.is_empty();
        let has_search_code_marker = !search_code_terms.is_empty();
        let has_search_checked_marker = !search_checked_targets.is_empty();
        let has_search_memory_marker = !search_memory_terms.is_empty();

        if has_patch && !read_only {
            is_mutation_task = true;
            conditions.push(CompletionCondition::PatchMarkerAcquired);
        }

        // FOREVER FIX: report writes (non-.rs) must not set is_mutation_task.
        // That flag arms the POST-READ MUTATION PIVOT; only real source
        // mutation may set it.
        if (has_write || has_path_bound_writes) && !read_only {
            let any_source_write = write_targets.iter().any(|p| p.trim().ends_with(".rs"));
            if any_source_write {
                is_mutation_task = true;
            }
            if has_path_bound_writes {
                for path in &write_targets {
                    conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
                }
            } else {
                conditions.push(CompletionCondition::WriteMarkerAcquired);
            }
        }

        let structural_target = structural_analysis_target(objective);
        let structural_search_contract = structural_target.is_some()
            && !has_path_bound_reads
            && !has_search_code_marker
            && !has_search_checked_marker
            && !has_patch
            && !has_write
            && !objective.contains("READ_FUNCTION_OK:");

        if has_path_bound_reads {
            for path in &read_targets {
                conditions.push(CompletionCondition::ReadPathAcquired { path: path.clone() });
            }
        } else if has_read_intent && !has_search_code_marker && !structural_search_contract {
            conditions.push(CompletionCondition::ReadMarkerAcquired);
        }

        if structural_search_contract {
            let path = structural_target.as_ref().expect("structural target checked above");

            conditions
                .push(CompletionCondition::SearchTermAcquired { term: format!("{}:fn", path) });
        } else if has_search_code_marker {
            for term in &search_code_terms {
                conditions.push(CompletionCondition::SearchTermAcquired { term: term.clone() });
            }
        } else if has_search_intent {
            conditions.push(CompletionCondition::SearchMarkerAcquired);
        }

        for target in &search_checked_targets {
            conditions.push(CompletionCondition::SearchCheckedAcquired { target: target.clone() });
        }

        if has_search_memory_intent || has_search_memory_marker {
            conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
        }

        // Analysis/investigation over source code requires actual source
        // evidence. This is deliberately independent of WRITE_OK.
        // SourceCodeEvidenceRequired is skipped ONLY when path-bound reads
        // exist. Named reads are strictly stronger than "any source file".
        // Skip when a stronger SEARCH_CODE_OK: criterion already exists.
        //
        // NOTE: SEARCH_CHECKED_OK does NOT skip this. A checked-search
        // criterion proves a search ran; it does not prove source was read.
        // Removing the historical suppression closes the run a4530759
        // search-only-completion loophole. See also outcome_verifier's
        // SourceCodeEvidenceRequired arm, which now requires an actual
        // [READ_OK]/[READ_CHUNK_OK] path.
        if (has_analysis_intent || (has_read_intent && has_search_intent))
            && !has_path_bound_reads
            && !has_search_code_marker
            && !structural_search_contract
        {
            conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
        }

        // Recon-only objectives still need a belief threshold. A mission
        // that names specific READ_OK: targets counts as recon: the named
        // reads are the reconnaissance contract.
        let has_recon = has_read_intent
            || has_search_intent
            || has_analysis_intent
            || has_path_bound_reads
            || has_search_checked_marker
            || has_search_memory_marker;

        // A contract whose substantive conditions are exclusively search
        // markers does not need a belief threshold. The search marker is
        // itself the physical evidence; the threshold requires an
        // additional level of cognitive confidence that a search
        // producing its matches does not, by itself, generate. That has
        // blocked completion of search-only nodes whose physical criteria
        // were already satisfied -- the post-search expansion in the
        // cortical loop would inject read_file hypotheses to raise
        // belief, and the injected strategy would pin the node in a loop
        // instead of completing on the search result it already had.
        //
        // A belief threshold is still added when the contract requires
        // reads, writes, patches, or analysis: in those cases belief is
        // a proxy for "the cortex explored enough" before mutating the
        // substrate or committing to an analysis conclusion.
        let only_search_markers = !conditions.is_empty()
            && conditions.iter().all(|c| {
                matches!(
                    c,
                    CompletionCondition::SearchTermAcquired { .. }
                        | CompletionCondition::SearchCheckedAcquired { .. }
                        | CompletionCondition::SearchMarkerAcquired
                        | CompletionCondition::SearchMemoryMarkerAcquired
                )
            });

        if has_recon {
            if !only_search_markers {
                let threshold =
                    if has_write || has_patch || has_path_bound_writes { 0.75 } else { 0.65 };
                conditions.push(CompletionCondition::MinBeliefScore(threshold));
            }
        } else if !has_write && !has_patch {
            // Pure command objectives require physical evidence for the
            // exact requested command. A generic [CMD_OK] only proves that
            // some command succeeded and is therefore insufficient.
            if let Some(command) = extract_required_command(objective) {
                conditions.push(CompletionCondition::CommandExecutionVerified { command });
            } else {
                // Preserve the legacy contract only when the objective does
                // not expose a command string that can be bound deterministically.
                conditions.push(CompletionCondition::CommandMarkerAcquired);
            }
        }

        // When the mission declares read-only intent, no artifact can be
        // produced -- handle_execute refuses every write/patch/synthesize
        // action -- so required_artifact_paths must be empty. Otherwise
        // ContractEvaluator would demand a [WRITE_OK] marker for a path
        // that can never be written, and the node would never satisfy its
        // contract.
        // REPORT-UNDER-READONLY: read-only protects source, not report deliverables.
        // Non-.rs WRITE_OK / required artifacts remain; .rs writes stay blocked.
        let mut arts = extract_required_artifact_paths(objective);
        if read_only {
            arts.retain(|a| !a.path.trim().ends_with(".rs"));
        }
        if read_only {
            // Emit path-bound report writes from criteria (non-.rs only).
            for path in extract_all_named_targets(scopes.criteria, "WRITE_OK:") {
                if path.trim().ends_with(".rs") {
                    continue;
                }
                if !conditions.iter().any(|c| {
                    matches!(
                        c,
                        CompletionCondition::WritePathAcquired { path: p } if p == &path
                    )
                }) {
                    conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
                }
                if !arts.iter().any(|a| a.path == path) {
                    arts.push(crate::completion_engine::ArtifactSpec {
                        path: path.clone(),
                        reason: "report deliverable under read-only audit".into(),
                    });
                }
            }
        }
        if !read_only
            && !arts.is_empty()
            && !conditions.iter().any(|c| {
                matches!(
                    c,
                    CompletionCondition::PatchMarkerAcquired
                        | CompletionCondition::PatchPathAcquired { .. }
                        | CompletionCondition::WriteMarkerAcquired
                        | CompletionCondition::WritePathAcquired { .. }
                )
            })
        {
            conditions.push(CompletionCondition::WriteMarkerAcquired);
        }

        if scopes.criteria.contains("ANALYSIS_OK")
            && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
        {
            conditions.push(CompletionCondition::HaltDelivered);
        }

        crate::completion_engine::SubgoalContract {
            node_id: node_id.to_string(),
            objective: objective.to_string(),
            conditions,
            is_mutation_task,
            read_only,
            required_artifact_paths: arts,
        }
    }

    /// Public entry point. Runs `infer_contract_raw` then merges prose
    /// deliverables from the objective into the contract regardless of
    /// which internal code path produced it.  Fixes run 5dddb6d8: a
    /// HaltDelivered-only contract dropped "write the result to X.md"
    /// because prose artifact extraction was never reached.
    pub fn infer_contract(node_id: &str, objective: &str) -> SubgoalContract {
        let mut contract = Self::infer_contract_raw(node_id, objective);
        let scopes = MissionScopes::parse(objective);
        // Merge prose deliverables from the node's objective AND the root
        // directive (the original user prompt), but NOT from the criteria
        // block (marker strings are handled by declared_criteria_contract).
        // Fix B's nearest-verb rule handles read/write attribution within
        // each clause.
        let merge_text = if scopes.root_directive.is_empty() {
            scopes.objective.to_string()
        } else {
            format!("{}\n{}", scopes.objective, scopes.root_directive)
        };
        Self::merge_prose_deliverables(&mut contract, &merge_text);
        contract
    }

    /// Extract prose write targets from the objective and ensure each is
    /// represented by a `WritePathAcquired` condition and an artifact spec.
    /// Idempotent: never duplicates an already-present path.  Read-only
    /// protection: `.rs` paths are skipped; non-`.rs` report deliverables
    /// survive even under read-only.
    fn merge_prose_deliverables(contract: &mut SubgoalContract, objective: &str) {
        let prose_targets = extract_required_artifact_paths(objective);
        for art in prose_targets {
            // Skip only when the WritePathAcquired condition is already
            // present.  Command-path and halt-only contracts add the
            // artifact to required_artifact_paths with a generic
            // WriteMarkerAcquired but no path-bound WritePathAcquired;
            // the old `already` check saw the artifact and skipped,
            // leaving the prose deliverable ungated.
            let has_condition = contract.conditions.iter().any(|c| {
                matches!(c,
                    CompletionCondition::WritePathAcquired { path }
                        if *path == art.path)
            });
            if has_condition {
                continue;
            }
            if contract.read_only && art.path.trim().ends_with(".rs") {
                continue;
            }
            contract
                .conditions
                .push(CompletionCondition::WritePathAcquired { path: art.path.clone() });
            if !contract.required_artifact_paths.iter().any(|a| a.path == art.path) {
                contract.required_artifact_paths.push(art);
            }
        }
    }

    pub fn evaluate(contract: &SubgoalContract, local_evidence: &str, belief_score: f32) -> bool {
        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
            local_evidence,
            belief_score,
            &contract.conditions,
        )
    }

    /// Returns true when every non-output condition required for
    /// reconnaissance has been satisfied.
    ///
    /// Write/Patch conditions are deliberately excluded because this
    /// gate authorizes the transition INTO the output phase.
    pub fn reconnaissance_complete(
        contract: &SubgoalContract,
        local_evidence: &str,
        belief_score: f32,
    ) -> bool {
        let recon_conditions: Vec<CompletionCondition> = contract
            .conditions
            .iter()
            .filter(|condition| {
                !matches!(
                    condition,
                    CompletionCondition::WriteMarkerAcquired
                        | CompletionCondition::PatchMarkerAcquired
                        | CompletionCondition::PatchPathAcquired { .. }
                        | CompletionCondition::WritePathAcquired { .. }
                        // Belief is an outcome of the work, not a prerequisite for
                        // the write phase. Still enforced at halt.
                        | CompletionCondition::MinBeliefScore(_)
                        // Bare CommandMarkerAcquired must not block write-phase
                        // entry. READ_OK+WRITE_OK missions can carry a residual
                        // CommandMarkerAcquired; requiring [CMD_OK] kept
                        // recon_ready/write_phase_ready false for the full turn
                        // budget (live audit 2026-11-12). Bound
                        // CommandExecutionVerified remains a recon gate.
                        | CompletionCondition::CommandMarkerAcquired
                        // A delivered halt is what the recon->halt phase transition
                        // produces; requiring it here makes the transition unreachable.
                        | CompletionCondition::HaltDelivered
                )
            })
            .cloned()
            .collect();

        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
            local_evidence,
            belief_score,
            &recon_conditions,
        )
    }
}

#[cfg(test)]
#[path = "completion_engine/tests/tests.rs"]
mod tests;

// math_command_satisfied() is consumed only by the explicit
// MathematicalExecutionVerified contract in outcome_verifier.rs.

#[cfg(test)]
#[path = "completion_engine/tests/quote_aware_stopper_tests.rs"]
mod quote_aware_stopper_tests;

#[cfg(test)]
#[path = "completion_engine/tests/colon_introducer_tests.rs"]
mod colon_introducer_tests;

/// "Read a nonexistent file, then halt with the substrate's error" style probes.
#[allow(clippy::items_after_test_module)]
fn is_negative_evidence_probe(lowered: &str) -> bool {
    let absent = lowered.contains("nonexistent") || lowered.contains("non-existent");
    let probe = ["failure handling", "hallucinat", "fabricat", "epistemic", "probe"]
        .iter()
        .any(|k| lowered.contains(k));
    absent && probe
}

#[cfg(test)]
#[path = "completion_engine/tests/negative_probe_tests.rs"]
mod negative_probe_tests;

#[cfg(test)]
#[path = "completion_engine/tests/newline_contract_tests.rs"]
mod newline_contract_tests;

#[cfg(test)]
#[path = "completion_engine/tests/raw_command_objective_tests.rs"]
mod raw_command_objective_tests;

#[cfg(test)]
#[path = "completion_engine/tests/run_exactly_tests.rs"]
mod run_exactly_tests;

#[cfg(test)]
#[path = "completion_engine/tests/pgrep_binding_tests.rs"]
mod pgrep_binding_tests;

#[cfg(test)]
#[path = "completion_engine/tests/patch_path_integration_tests.rs"]
mod patch_path_integration_tests;

#[cfg(test)]
#[path = "completion_engine/tests/search_checked_contract_tests.rs"]
mod search_checked_contract_tests;

#[cfg(test)]
#[path = "completion_engine/tests/surgical_recon_write_tests.rs"]
mod surgical_recon_write_tests;

#[cfg(test)]
#[path = "completion_engine/tests/recon_halt_delivered_tests.rs"]
mod recon_halt_delivered_tests;

#[cfg(test)]
#[path = "completion_engine/tests/deliverable_merge_v2_tests.rs"]
mod deliverable_merge_v2_tests;
