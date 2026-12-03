use super::{CompletionCondition, SubgoalCompletionEngine};

#[test]
fn halt_only_path_preserves_prose_deliverable() {
    // Run 5dddb6d8: no criteria header; prose investigation +
    // "Write the result to X.md".  Previously produced
    // conditions=[HaltDelivered] with the deliverable lost.
    let mission = "Investigate the AthenaFusionX repository for the source of the current mission-completion decision. Read the relevant implementation and trace the complete path from mission requirements through execution evidence to final completion or HALT. Write the result to mission_01_completion_audit.md.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path }
                if path == "mission_01_completion_audit.md"
        )),
        "prose deliverable must survive halt-only path: {:?}",
        contract.conditions
    );
    assert!(
        contract.required_artifact_paths.iter().any(|a| a.path == "mission_01_completion_audit.md"),
        "artifact must be in required_artifact_paths"
    );
}

#[test]
fn command_path_preserves_prose_deliverable() {
    let mission = "Run the build and write the result to build_report.md.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path }
                if path == "build_report.md"
        )),
        "command-path contract must carry prose deliverable: {:?}",
        contract.conditions
    );
}

#[test]
fn only_declared_report_file_survives_readonly_prose() {
    let mission = "READ-ONLY audit. Do not modify any source files. The only file you may write is mission_01_completion_audit.md.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(contract.read_only, "read-only protection must remain active");
    assert!(!contract.is_mutation_task, "report authorization must not arm source mutation");
    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path }
                if path == "mission_01_completion_audit.md"
        )),
        "the explicitly authorized report must have a path-bound condition: {:?}",
        contract.conditions
    );
    assert!(
        contract.required_artifact_paths.iter().any(|a| a.path == "mission_01_completion_audit.md"),
        "the report must remain a required artifact: {:?}",
        contract.required_artifact_paths
    );
    assert!(
        !contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path }
                if path.ends_with(".rs")
        )),
        "read-only must continue blocking source-file writes"
    );
}

#[test]
fn no_prose_deliverable_is_noop() {
    let mission = "READ-ONLY audit. Do not modify any files. Inspect the router.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(contract.read_only);
    assert!(
        !contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::WritePathAcquired { .. })),
        "merge must not invent write conditions without prose deliverable"
    );
}

#[test]
fn rs_write_blocked_under_readonly_after_merge() {
    let mission = "READ-ONLY audit. Do not modify source files. Write the result to main.rs.";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(
        !contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path } if path.ends_with(".rs")
        )),
        ".rs writes blocked under read-only even from prose"
    );
}

#[test]
fn merge_is_idempotent_with_declared_write() {
    // Criteria already declare WRITE_OK:X.md; prose also mentions it.
    let mission = "OBJECTIVE: Write the result to out.md.\n\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\nWRITE_OK:out.md\n\nNODE COMPLETION RULE: x\n\nROOT DIRECTIVE CONTEXT:\nr\n\nLINEAGE CONTEXT:\n";
    let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

    let count = contract
        .conditions
        .iter()
        .filter(
            |c| matches!(c, CompletionCondition::WritePathAcquired { path } if path == "out.md"),
        )
        .count();
    assert_eq!(count, 1, "declared WRITE_OK must not be duplicated by merge");
}

#[test]
fn leaf_dag_read_node_does_not_inherit_root_write_deliverable() {
    let leaf = "OBJECTIVE: Read crates/runtime_core/src/completion_engine.rs in full with read_file.\n\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\n- READ_OK:crates/runtime_core/src/completion_engine.rs\n\nNODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.\n\nROOT DIRECTIVE CONTEXT:\nAudit completion logic and write the audit report to mission_01_completion_audit.md.\n\nLINEAGE CONTEXT:\n[NO COMPLETED OUTPUT AVAILABLE]";
    let c = SubgoalCompletionEngine::infer_contract("task_1", leaf);
    assert!(
        !c.conditions
            .iter()
            .any(|cond| matches!(cond, CompletionCondition::WritePathAcquired { .. })),
        "leaf read node must not inherit root WritePathAcquired: {:?}",
        c.conditions
    );

    let synth = "OBJECTIVE: Synthesize gathered evidence into the report mission_01_completion_audit.md.\n\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\n- WRITE_OK:mission_01_completion_audit.md\n\nNODE COMPLETION RULE: x\n\nROOT DIRECTIVE CONTEXT:\nAudit completion logic and write the audit report to mission_01_completion_audit.md.\n\nLINEAGE CONTEXT:\n";
    let s = SubgoalCompletionEngine::infer_contract("task_9", synth);
    assert!(
        s.conditions.iter().any(|cond| matches!(
            cond,
            CompletionCondition::WritePathAcquired { path } if path == "mission_01_completion_audit.md"
        )),
        "synthesis node must retain WritePathAcquired: {:?}",
        s.conditions
    );
}
