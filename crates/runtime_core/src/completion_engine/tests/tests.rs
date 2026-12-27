use super::{requires_semantic_verification, CompletionCondition, SubgoalCompletionEngine};

#[test]
fn semantic_verification_classifier_requires_analysis_ok_semantic_gate() {
    assert!(
        requires_semantic_verification("ANALYSIS_OK"),
        "ANALYSIS_OK must require semantic verification"
    );
}

#[test]
fn semantic_verification_classifier_covers_analysis_objectives() {
    let semantic_objectives = [
        "Analyze the implementation",
        "Investigate the failure",
        "Perform a final audit",
        "Compare the two implementations",
        "Synthesize the findings",
        "Verify the stated invariant",
        "Compute the resulting value",
        "Check the contract",
        "Derive the conclusion",
    ];

    for objective in semantic_objectives {
        assert!(
            super::requires_semantic_verification(objective),
            "semantic objective was not classified: {objective}"
        );
    }
}

#[test]
fn semantic_verification_classifier_covers_host_investigation_and_reporting() {
    let semantic_objectives = [
            "Perform a read-only investigation and report the current host uptime, filesystem capacity for /, available memory/RAM, and load average.",
            "Determine the current host uptime and report the findings.",
            "Perform an investigation and report the results.",
        ];

    for objective in semantic_objectives {
        assert!(
            requires_semantic_verification(objective),
            "Expected semantic verification for: {objective}"
        );
    }
}

#[test]
fn semantic_verification_classifier_rejects_physical_only_objectives() {
    let physical_objectives = [
        "Read crates/runtime_core/src/lib.rs",
        "Search for SEARCH_CODE_OK:foo",
        "Execute cargo check -p nexus_runtime_core",
        "Run uptime; df -h /; free -m",
    ];

    for objective in physical_objectives {
        assert!(
            !super::requires_semantic_verification(objective),
            "physical-only objective was incorrectly classified as semantic: {objective}"
        );
    }
}

#[test]
fn semantic_verification_classifier_coverage_table() {
    // Coverage table for `requires_semantic_verification`.
    //
    // The classifier gates every terminal completion shortcut in
    // `cortical_loop.rs` (five call sites as of this writing). A
    // false negative here is a silent completion-authority leak: a
    // semantic objective completes on a single physical marker
    // without ever passing through `verify_outcome`. A false
    // positive merely costs turns.
    //
    // Broader than `semantic_verification_classifier_covers_analysis_objectives`:
    // sweeps additional verbs, present-participle forms, and compound
    // objectives. Collects ALL mismatches into a Vec before asserting,
    // so one run reveals every gap in the classifier's word list.
    let should_trigger: &[(&str, &str)] = &[
        // Base-form verbs already asserted by the sibling test.
        ("Analyze the implementation", "base verb: analyze"),
        ("Investigate the failure", "base verb: investigate"),
        ("Perform a final audit", "base verb: audit"),
        ("Compare the two implementations", "base verb: compare"),
        ("Synthesize the findings", "base verb: synthesize"),
        ("Verify the stated invariant", "base verb: verify"),
        ("Compute the resulting value", "base verb: compute"),
        ("Check the contract", "base verb: check"),
        ("Derive the conclusion", "base verb: derive"),
        ("Determine the root cause", "base verb: determine"),
        ("Report the results", "base verb: report"),
        // Verbs/nouns frequently emitted by the LLM planner that are
        // NOT exercised by the sibling test.
        ("Review the implementation and explain the failure modes", "review / explain"),
        ("Assess the remediation strategy", "assess"),
        ("Evaluate the compiler output", "evaluate"),
        ("Summarize the audit findings", "summarize"),
        ("Interpret the error trace", "interpret"),
        ("Reason about the invariant", "reason"),
        ("Critique the proposal", "critique"),
        ("Examine the call graph", "examine"),
        // Present-participle forms. The classifier's token matcher
        // compares whole tokens case-insensitively; if the word list
        // contains only the base form, these will not match.
        ("Analyzing the call graph", "present participle: analyzing"),
        ("Investigating the failure mode", "present participle: investigating"),
        ("Reviewing the implementation", "present participle: reviewing"),
        ("Evaluating the compiler output", "present participle: evaluating"),
        ("Assessing the remediation strategy", "present participle: assessing"),
        // Compound objectives: a semantic word must still trigger even
        // when a physical verb appears earlier in the same objective.
        ("Read the file and analyze the implementation", "compound: read + analyze"),
        ("Search for the symbol, then summarize the findings", "compound: search + summarize"),
    ];

    // Objectives that MUST NOT be classified as semantic: purely
    // physical work whose completion is provable from a single marker.
    let should_not_trigger: &[&str] = &[
        "Read crates/runtime_core/src/lib.rs",
        "Search for SEARCH_CODE_OK:foo",
        "Execute cargo check -p nexus_runtime_core",
        "Run uptime; df -h /; free -m",
        "READ_OK:crates/runtime_core/src/router.rs",
        "SEARCH_CODE_OK:compiler_critic",
        "PATCH_FUNCTION_OK:crates/runtime_core/src/foo.rs:bar",
    ];

    let mut missing: Vec<(&str, &str)> = Vec::new();
    for (objective, category) in should_trigger {
        if !requires_semantic_verification(objective) {
            missing.push((objective, category));
        }
    }

    let mut false_positives: Vec<&str> = Vec::new();
    for objective in should_not_trigger {
        if requires_semantic_verification(objective) {
            false_positives.push(objective);
        }
    }

    assert!(
        missing.is_empty(),
        "classifier missed {} semantic objective(s) - add the missing \
             word(s) to the `any_word_unnegated` list in \
             `requires_semantic_verification`:\n  - {}",
        missing.len(),
        missing
            .iter()
            .map(|(obj, cat)| format!("[{cat}] {obj}"))
            .collect::<Vec<_>>()
            .join("\n  - ")
    );
    assert!(
        false_positives.is_empty(),
        "classifier false-positived {} physical objective(s) - \
             these must short-circuit before the word check:\n  - {}",
        false_positives.len(),
        false_positives.join("\n  - ")
    );
}

#[test]
fn read_only_mission_sets_flag() {
    let mission = "Perform a READ-ONLY final audit of the compiler-remediation implementation.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(contract.read_only, "READ-ONLY mission must set read_only");
    assert!(
        !contract.is_mutation_task,
        "READ-ONLY mission must not be classified as a mutation task"
    );
}

#[test]
fn read_only_audit_only_phrase_sets_flag() {
    let mission = "Audit only. Do NOT modify any source files.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(contract.read_only);
}

#[test]
fn read_only_suppresses_write_even_with_synthesize_language() {
    // The exact shape that caused the 2026-09-14 audit-run report
    // write: a READ-ONLY mission whose DAG node objective also says
    // "synthesize the final report". The read-only declaration wins;
    // no write condition may be pushed and no required artifact may
    // be retained.
    let mission = "Perform a comprehensive READ-ONLY final audit.                        In section 3 synthesize the final report.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(contract.read_only, "READ-ONLY must be detected");
    assert!(
        !contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::WritePathAcquired { .. }
                | CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )),
        "read-only mission must not require any write or patch condition"
    );
    assert!(
        contract.required_artifact_paths.is_empty(),
        "read-only mission must not carry required artifact paths"
    );
}

#[test]
fn declared_patch_criterion_overrides_objective_scope_restriction() {
    let mission = r#"OBJECTIVE: Add a doc comment immediately above foo without changing its behavior or signature. Do not change any other code.

MANDATORY NODE SUCCESS CRITERIA:
PATCH_FUNCTION_OK:crates/foo.rs:foo
"#;

    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(!contract.read_only);
    assert!(contract.is_mutation_task);
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::PatchMarkerAcquired | CompletionCondition::PatchPathAcquired { .. }
    )));
}

#[test]
fn read_only_patch_mission_does_not_produce_mutation_condition() {
    let mission =
        "READ-ONLY audit. Do not modify source. Apply a patch_function to fix any issues found.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(contract.read_only);
    assert!(!contract.is_mutation_task);

    assert!(!contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::PatchMarkerAcquired
            | CompletionCondition::WriteMarkerAcquired
            | CompletionCondition::WritePathAcquired { .. }
    )));
}

#[test]
fn non_read_only_mission_preserves_write_contract() {
    let mission = "Write model_routing_analysis.md documenting the results.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(!contract.read_only, "non-read-only mission must not set the flag");
}

#[test]
fn host_observation_directive_preserves_command_contract_but_requires_semantic_verification() {
    let directive = "Perform a read-only investigation and report the current host uptime, filesystem capacity for /, available memory/RAM, and load average. Do not use SearchMemory.";

    let contract = SubgoalCompletionEngine::infer_contract("task_1", directive);

    assert_eq!(
        contract.conditions,
        vec![CompletionCondition::CommandExecutionVerified {
            command: "uptime; df -h /; free -m".to_string(),
        }]
    );
    assert!(!contract.is_mutation_task);
    assert!(contract.required_artifact_paths.is_empty());
    assert!(requires_semantic_verification(directive));
}

#[test]
fn explicit_search_memory_directive_creates_marker_only_contract() {
    let directive = "READ-ONLY MEMORY TEST. Do not modify, create, delete, or write any files. Do not execute shell commands. Use the SearchMemory tool to recall prior memory specifically about host observations involving uptime, filesystem or disk capacity, available memory/RAM, and load average. This is a semantic-memory recall test only. After SearchMemory returns, report exactly what memory was retrieved and whether it contained actual host-metric observations.";

    let contract = SubgoalCompletionEngine::infer_contract("task_1", directive);

    assert_eq!(contract.conditions, vec![CompletionCondition::SearchMemoryMarkerAcquired]);
    assert!(!contract.is_mutation_task);
    assert!(contract.required_artifact_paths.is_empty());
}

// ------------------------------------------------------------------
// Path-bound READ_OK / WRITE_OK contract coverage
// ------------------------------------------------------------------

// Mission 2 shapes: the gate's two boundary cases, plus the belief
// convention the widened disjunction depends on. Fixtures mirror the
// existing SubgoalContract literals; only `conditions` varies.
fn mk(conditions: Vec<CompletionCondition>) -> crate::completion_engine::SubgoalContract {
    crate::completion_engine::SubgoalContract {
        node_id: "test_node".to_string(),
        objective: "test objective".to_string(),
        conditions,
        is_mutation_task: false,
        read_only: false,
        required_artifact_paths: Vec::new(),
    }
}

fn composed_audit_mission(root_context: &str) -> String {
    format!(
        r#"OBJECTIVE: Perform a deterministic code audit of the provided Rust logic.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
- SEARCH_CODE_OK:crates/runtime_core/src:Evidence

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.

ROOT DIRECTIVE CONTEXT:
{}

LINEAGE CONTEXT:
[NO COMPLETED OUTPUT AVAILABLE]"#,
        root_context
    )
}

#[test]
fn root_context_output_labels_do_not_mint_mutation_conditions() {
    let mission = composed_audit_mission(
        r#"Then provide exactly this output format:
ROOT_CAUSE: <both independent defects>
TRACE: <...>
FIX: <the minimal logical correction>
Do not modify any files."#,
    );
    let contract = SubgoalCompletionEngine::infer_contract("task_1", &mission);

    assert!(
        !contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::WritePathAcquired { .. }
        )),
        "root context must not mint mutation conditions: {:?}",
        contract.conditions
    );
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::SearchTermAcquired { term }
            if term == "crates/runtime_core/src:Evidence"
    )));
    assert!(contract.read_only, "root-level 'Do not modify any files.' must set read_only");
}

#[test]
fn failed_audit_run_contract_is_actually_satisfiable() {
    let mission = composed_audit_mission(
        r#"Provide the output format with a FIX: line.
Do not modify any files."#,
    );
    let contract = SubgoalCompletionEngine::infer_contract("task_1", &mission);

    let evidence = r#"[SEARCH_CODE_OK] Path: crates/runtime_core/src | Query: 'Evidence'
MATCHES:
lib.rs:1:enum Evidence
"#;
    assert!(
        SubgoalCompletionEngine::evaluate(&contract, evidence, 0.5),
        "conditions = {:?}",
        contract.conditions
    );
}

#[test]
fn fix_label_in_objective_alongside_declared_criteria_is_inert() {
    let mission = r#"OBJECTIVE: Identify the defects and report FIX: the correction.

MANDATORY NODE SUCCESS CRITERIA:
SEARCH_CODE_OK:src:gate"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(
        !contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::PatchMarkerAcquired | CompletionCondition::WriteMarkerAcquired
        )),
        "conditions = {:?}",
        contract.conditions
    );
}

#[test]
fn do_not_modify_any_files_sets_read_only() {
    let contract =
        SubgoalCompletionEngine::infer_contract("t", "Audit the report. Do not modify any files.");
    assert!(contract.read_only);
    assert!(contract.required_artifact_paths.is_empty());
}

#[test]
fn lineage_output_cannot_impose_read_only_on_child_node() {
    let mission = r#"OBJECTIVE: Write summary.md of the findings.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:summary.md

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.

ROOT DIRECTIVE CONTEXT:
Summarize the findings.

LINEAGE CONTEXT:
---
[DEPENDENCY LINEAGE FROM task_0]:
The upstream audit was read-only; do not modify any files.
---
"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(!contract.read_only, "lineage text must not impose read-only on the child");
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::WritePathAcquired { path } if path == "summary.md"
    )));
    assert_eq!(contract.required_artifact_paths.len(), 1);
}

#[test]
fn wrapped_command_node_preserves_original_criteria() {
    let mission = r#"OBJECTIVE: Execute `cargo check -p math_utils` and report the actual command used and its output as verifiable evidence.

MANDATORY NODE SUCCESS CRITERIA:
CMD_OK

Then complete the original objective:
READ_OK:crates/runtime_core/src/lib.rs

ROOT DIRECTIVE CONTEXT:
Fix the build failure.

LINEAGE CONTEXT:
"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::CommandExecutionVerified { command }
                if command == "cargo check -p math_utils"
        )),
        "conditions = {:?}",
        contract.conditions
    );
    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::ReadPathAcquired { path }
                if path == "crates/runtime_core/src/lib.rs"
        )),
        "conditions = {:?}",
        contract.conditions
    );
}

#[test]
fn mission_scopes_exclude_root_and_lineage() {
    let mission = composed_audit_mission("FIX: the correction.\nDo not modify any files.");
    let scopes = super::MissionScopes::parse(&mission);

    assert!(scopes.inference_text().contains("SEARCH_CODE_OK:"));
    assert!(!scopes.inference_text().contains("FIX:"), "leaked");
    assert!(scopes.root_directive.contains("FIX:"));
}

#[test]
fn write_only_declared_contract_carries_no_belief_threshold() {
    let mission = r#"MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:out.md"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(!contract
        .conditions
        .iter()
        .any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))));
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::WritePathAcquired { path } if path == "out.md"
    )));
}

#[test]
fn report_write_under_readonly_keeps_protection_but_is_a_required_artifact() {
    let mission = r#"OBJECTIVE: Produce the summary artifact.

MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:summary.md

ROOT DIRECTIVE CONTEXT:
Do not modify any files.
LINEAGE CONTEXT:
"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(contract.read_only, "root read-only protection must hold for source");
    assert!(!contract.is_mutation_task, "report write must not arm the mutation pivot");
    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path } if path == "summary.md"
        )),
        "report write must remain a required condition: {:?}",
        contract.conditions
    );
    assert!(
        contract.required_artifact_paths.iter().any(|a| a.path == "summary.md"),
        "report write must be an artifact so write_phase_ready can fire: {:?}",
        contract.required_artifact_paths
    );
}

#[test]
fn analysis_plus_report_write_under_readonly_keeps_report_artifact() {
    let mission = r#"OBJECTIVE: Read-only investigation of the repo. Write the result to mission_01_completion_audit.md.

MANDATORY NODE SUCCESS CRITERIA:
ANALYSIS_OK
WRITE_OK:mission_01_completion_audit.md
"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(contract.read_only, "source read-only protection must hold");
    assert!(!contract.is_mutation_task, "report write must not arm mutation pivot");
    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path }
                if path == "mission_01_completion_audit.md"
        )),
        "conditions = {:?}",
        contract.conditions
    );
    assert!(
        contract.conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered)),
        "conditions = {:?}",
        contract.conditions
    );
    assert!(
        contract.required_artifact_paths.iter().any(|a| a.path == "mission_01_completion_audit.md"),
        "artifacts = {:?}",
        contract.required_artifact_paths
    );
}

#[test]
fn declared_source_write_still_disarms_readonly() {
    let mission = r#"OBJECTIVE: Add a helper to lib.rs.

MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:crates/foo/src/lib.rs

ROOT DIRECTIVE CONTEXT:
Do not modify any files.
LINEAGE CONTEXT:
"#;
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(!contract.read_only, "a .rs write must disarm root read-only");
    assert!(contract.is_mutation_task, "a .rs write must arm the mutation pivot");
}

#[test]
fn belief_shortfall_reads_satisfied_at_the_gate() {
    // MinBeliefScore is the one condition no action can advance. Every
    // gate probe uses belief = 1.0, so it reads satisfied here and
    // proposals flow; the terminal gate passes the live belief, so
    // Complete still waits for the real propagation.
    let contract = mk(vec![
        CompletionCondition::CommandMarkerAcquired,
        CompletionCondition::MinBeliefScore(0.9),
    ]);
    let evidence = "[CMD_OK] Status: exit status: 0\n";
    assert!(SubgoalCompletionEngine::evaluate(&contract, evidence, 1.0));
}

#[test]
fn case_1_twelve_reads_produce_twelve_conditions() {
    let mission = "READ_OK:file1.rs\nREAD_OK:file2.rs\nREAD_OK:file3.rs\nREAD_OK:file4.rs\nREAD_OK:file5.rs\nREAD_OK:file6.rs\nREAD_OK:file7.rs\nREAD_OK:file8.rs\nREAD_OK:file9.rs\nREAD_OK:file10.rs\nREAD_OK:file11.rs\nREAD_OK:file12.rs";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    let paths: Vec<&str> = contract
        .conditions
        .iter()
        .filter_map(|c| match c {
            CompletionCondition::ReadPathAcquired { path } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(paths.len(), 12);
    assert_eq!(paths[0], "file1.rs");
    assert_eq!(paths[11], "file12.rs");
}

#[test]
fn case_2_reads_plus_search_code_preserve_both() {
    let mission = "READ_OK:a.rs\nREAD_OK:b.rs\nSEARCH_CODE_OK:compiler_critic";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert_eq!(
        contract
            .conditions
            .iter()
            .filter(|c| matches!(c, CompletionCondition::ReadPathAcquired { .. }))
            .count(),
        2
    );
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::SearchTermAcquired { term } if term == "compiler_critic"
    )));
}

#[test]
fn case_3_reads_plus_search_memory_preserve_both() {
    let mission = "READ_OK:a.rs\nSEARCH_MEMORY_OK:prior_lessons";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(contract
        .conditions
        .iter()
        .any(|c| matches!(c, CompletionCondition::ReadPathAcquired { path } if path == "a.rs")));
    assert!(contract
        .conditions
        .iter()
        .any(|c| matches!(c, CompletionCondition::SearchMemoryMarkerAcquired)));
}

#[test]
fn case_8_search_code_plus_search_memory_without_reads_preserves_both() {
    // Regression: when SEARCH_CODE_OK: and SEARCH_MEMORY_OK: are both
    // present without READ_OK:/WRITE_OK:, infer_contract must not take
    // the SearchMemory early-return and silently discard SEARCH_CODE_OK:.
    let mission = "SEARCH_CODE_OK:foo\nSEARCH_MEMORY_OK:bar";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::SearchTermAcquired { term } if term == "foo"
        )),
        "SEARCH_CODE_OK:foo must survive; conditions = {:?}",
        contract.conditions
    );

    assert!(
        contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::SearchMemoryMarkerAcquired)),
        "SEARCH_MEMORY_OK must survive; conditions = {:?}",
        contract.conditions
    );
}

#[test]
fn case_4_reads_plus_all_criteria_preserve_everything() {
    let mission = "READ_OK:a.rs\nREAD_OK:b.rs\nSEARCH_CODE_OK:foo\nSEARCH_MEMORY_OK:bar";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert_eq!(
        contract
            .conditions
            .iter()
            .filter(|c| matches!(c, CompletionCondition::ReadPathAcquired { .. }))
            .count(),
        2
    );
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::SearchTermAcquired { term } if term == "foo"
    )));
    assert!(contract
        .conditions
        .iter()
        .any(|c| matches!(c, CompletionCondition::SearchMemoryMarkerAcquired)));
}

#[test]
fn case_5_path_bound_reads_exclude_source_code_evidence_required() {
    let mission = "Perform a READ-ONLY audit.\nREAD_OK:a.rs\nREAD_OK:b.rs";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(
        !contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired)),
        "SourceCodeEvidenceRequired must be omitted when path-bound reads exist"
    );
}

#[test]
fn case_6_path_bound_reads_keep_belief_threshold() {
    let mission = "READ_OK:a.rs\nREAD_OK:b.rs";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(contract
        .conditions
        .iter()
        .any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))));
}

#[test]
fn search_contract_with_analysis_mission_skips_belief_threshold() {
    // Reproduces the external repository workspace-node failure: a mission whose
    // objective uses analysis words ("inspect", "determine") and
    // whose criteria block names a single SEARCH_CODE_OK: target.
    // Previously the analysis words caused has_recon to fire and the
    // contract acquired MinBeliefScore(0.65) on top of the search
    // marker. The search succeeded at low belief and the threshold
    // blocked completion; the post-search expansion then pinned the
    // node to an unrelated read_file strategy.
    let mission = "Inspect the workspace configuration under vendor/external_repo, \
                      determining the crate count and structure.\n\n\
                      MANDATORY NODE SUCCESS CRITERIA:\n\
                      SEARCH_CODE_OK:vendor/external_repo:Cargo.toml";
    let contract = SubgoalCompletionEngine::infer_contract("node_workspace", mission);

    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::SearchTermAcquired { term }
            if term == "vendor/external_repo:Cargo.toml"
    )));

    assert!(
        !contract.conditions.iter().any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))),
        "analysis-shaped search-only contract must not carry a belief threshold; conditions = {:?}",
        contract.conditions
    );

    let evidence = "[SEARCH_CODE_OK] Path: vendor/external_repo | Query: 'Cargo.toml'\nMATCHES:\nworkspace member listing\n";
    assert!(SubgoalCompletionEngine::reconnaissance_complete(&contract, evidence, 0.10,));
}

#[test]
fn case_7_search_only_contract_requires_search_marker_only() {
    let mission = "SEARCH_CODE_OK:some_term";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    // The search criterion is present.
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::SearchTermAcquired { term } if term == "some_term"
    )));

    // A search-only contract carries no belief threshold. The search
    // marker is the entire physical contract; requiring a confidence
    // gate above it has blocked completion of nodes whose criteria
    // were already satisfied.
    assert!(
        !contract.conditions.iter().any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))),
        "search-only contract must not carry a belief threshold; conditions = {:?}",
        contract.conditions
    );

    // Empty evidence does not satisfy the marker.
    assert!(!SubgoalCompletionEngine::reconnaissance_complete(&contract, "", 0.9));

    // Matching evidence satisfies the contract at any belief.
    let search_evidence = "[SEARCH_CODE_OK] Path: src | Query: some_term\nMATCHES:\nline 1\n";
    assert!(SubgoalCompletionEngine::reconnaissance_complete(&contract, search_evidence, 0.0));
    assert!(SubgoalCompletionEngine::reconnaissance_complete(&contract, search_evidence, 0.9));
}

#[test]
fn path_bound_reads_do_not_discard_patch_marker() {
    let mission = "PATCH_FUNCTION_OK:a.rs:foo\nREAD_OK:b.rs";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(contract.conditions.iter().any(|c| matches!(
        c,
        CompletionCondition::PatchMarkerAcquired | CompletionCondition::PatchPathAcquired { .. }
    )));
}

#[test]
fn leading_command_directive_with_patch_noun_gets_command_contract() {
    let directive = "Execute cargo check -p math_utils to verify that the AST patch compiles cleanly with zero errors.";
    let contract = SubgoalCompletionEngine::infer_contract("task_3", directive);

    assert_eq!(
        contract.conditions,
        vec![CompletionCondition::CommandExecutionVerified {
            command: "cargo check -p math_utils".to_string(),
        }]
    );
    assert!(!contract.is_mutation_task);
    assert!(contract.required_artifact_paths.is_empty());
}

#[test]
fn unquoted_cargo_command_extraction() {
    let directive =
            "Execute cargo check -p math_utils to verify that the AST patch compiles cleanly with zero errors.";

    let command = super::extract_required_command(directive);

    assert_eq!(command.as_deref(), Some("cargo check -p math_utils"));
}

#[test]
fn search_memory_evidence_satisfies_native_contract() {
    let directive = "Use the SearchMemory tool to recall prior host observations.";

    let contract = SubgoalCompletionEngine::infer_contract("task_1", directive);

    assert!(SubgoalCompletionEngine::evaluate(
        &contract,
        "[SEARCH_MEMORY_OK] Found semantic context: host_report.md",
        0.10,
    ));
}

#[test]
fn read_only_node_does_not_require_python_dash_c() {
    let objective = concat!(
        "Read both tmp/stress/a5/greet.py and tmp/stress/a5/greet.ts. ",
        "Then execute each file's greet function with the argument Ada ",
        "(e.g. run `python3 -c \"import sys; sys.path.insert(0,'tmp/stress/a5'); ",
        "from greet import greet; print(greet('Ada'))\"`). ",
        "Compare the outputs. Do not modify any files after the check.",
    );
    let contract = crate::completion_engine::SubgoalCompletionEngine::infer_contract(
        "task_verify",
        objective,
    );
    assert!(
        contract.read_only,
        "expected read_only from 'Do not modify any files'"
    );
    let has_unsafe_cmd = contract.conditions.iter().any(|c| matches!(
        c,
        crate::completion_engine::CompletionCondition::CommandExecutionVerified { command }
            if !crate::cortical::read_only_gate::is_read_only_safe_command(command)
    ));
    assert!(
        !has_unsafe_cmd,
        "read_only contract must not demand a command the gate will refuse: {:?}",
        contract.conditions
    );
}
