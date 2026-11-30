use super::{CompletionCondition, SubgoalCompletionEngine};

#[test]
fn checked_search_criterion_is_preserved() {
    let contract = SubgoalCompletionEngine::infer_contract(
        "checked_search",
        "SEARCH_CHECKED_OK:bins:unimplemented!",
    );

    assert!(contract.conditions.iter().any(|condition| {
        matches!(
            condition,
            CompletionCondition::SearchCheckedAcquired { target }
                if target == "bins:unimplemented!"
        )
    }));

    assert!(!contract
        .conditions
        .iter()
        .any(|condition| { matches!(condition, CompletionCondition::SearchTermAcquired { .. }) }));

    assert!(!contract
        .conditions
        .iter()
        .any(|condition| { matches!(condition, CompletionCondition::MinBeliefScore(_)) }));
}

#[test]
fn checked_and_positive_search_criteria_remain_distinct() {
    let contract = SubgoalCompletionEngine::infer_contract(
        "mixed_search",
        concat!("SEARCH_CODE_OK:crates:needle\n", "SEARCH_CHECKED_OK:bins:needle"),
    );

    assert!(contract.conditions.iter().any(|condition| {
        matches!(
            condition,
            CompletionCondition::SearchTermAcquired { term }
                if term == "crates:needle"
        )
    }));

    assert!(contract.conditions.iter().any(|condition| {
        matches!(
            condition,
            CompletionCondition::SearchCheckedAcquired { target }
                if target == "bins:needle"
        )
    }));
}

#[test]
fn objective_prose_mentioning_marker_does_not_mint_condition() {
    // Regression for Mission D failure mode (attempts 1 and 2):
    // a mission whose objective *discusses* a marker (audits, reports,
    // test fixtures) must not inherit that marker as a declared
    // completion condition. Marker mining is authoritative only in the
    // MANDATORY NODE SUCCESS CRITERIA block.
    let mission = concat!(
        "OBJECTIVE: Audit how the executor uses the CMD_OK marker in its evidence stream.\n",
        "ASSIGNED ROLE: CodeAnalyzer\n\n",
        "MANDATORY NODE SUCCESS CRITERIA:\n",
        "READ_OK:crates/runtime_core/src/executor.rs\n\n",
        "NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.\n",
    );
    let contract = SubgoalCompletionEngine::infer_contract("t", mission);

    // Objective prose mentions CMD_OK. Pre-fix, declared_criteria_contract
    // was called with the full inference_text, so this mention became a
    // CommandMarkerAcquired condition the agent could not satisfy by
    // reading files.
    assert!(
        !contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::CommandMarkerAcquired
                | CompletionCondition::CommandExecutionVerified { .. }
        )),
        "objective prose mentioning CMD_OK must not mint a command condition: {:?}",
        contract.conditions
    );

    // The declared criterion is still honored.
    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::ReadPathAcquired { path }
                if path == "crates/runtime_core/src/executor.rs"
        )),
        "declared READ_OK criterion must survive: {:?}",
        contract.conditions
    );
}

#[test]
fn single_line_directive_without_header_still_mines_markers() {
    // Guard rail: the scoping fix must not break the fallback path.
    // Missions with no MANDATORY NODE SUCCESS CRITERIA header parse
    // with scopes.criteria == raw (from MissionScopes::parse), so a
    // single-line directive keeps working.
    let contract = SubgoalCompletionEngine::infer_contract("t", "READ_OK:crates/foo.rs");
    assert!(
        contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::ReadPathAcquired { path }
                if path == "crates/foo.rs"
        )),
        "single-line directives must still mine markers: {:?}",
        contract.conditions
    );
}

#[test]
fn live_criteria_header_alias_produces_read_and_write() {
    // Regression: live audit missions emit "CRITERIA:" not
    // "MANDATORY NODE SUCCESS CRITERIA:". Without the alias,
    // infer_contract collapsed to CommandMarkerAcquired only and
    // never required the report artifact.
    let mission = r#"OBJECTIVE:
Audit the DAG-node verifier and the contract-inference engine across two
runtime_core files, and write a compact findings report to
verifier_contract_audit.md.

CRITERIA:
READ_OK: crates/runtime_core/src/orchestrator_v2/verifier.rs
READ_OK: crates/runtime_core/src/completion_engine.rs
WRITE_OK: verifier_contract_audit.md

CONSTRAINTS:
- No source mutations. Report only.
"#;
    let c = SubgoalCompletionEngine::infer_contract("task_1", mission);
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::ReadPathAcquired { path }
                if path.contains("verifier.rs")
        )),
        "READ_OK verifier must become ReadPathAcquired: {:?}",
        c.conditions
    );
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::ReadPathAcquired { path }
                if path.contains("completion_engine.rs")
        )),
        "READ_OK completion_engine must become ReadPathAcquired: {:?}",
        c.conditions
    );
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::WritePathAcquired { path }
                if path.contains("verifier_contract_audit.md")
        )) || c
            .required_artifact_paths
            .iter()
            .any(|a| a.path.contains("verifier_contract_audit.md")),
        "WRITE_OK must become write condition or artifact: conditions={:?} arts={:?}",
        c.conditions,
        c.required_artifact_paths
    );
    assert!(
        !matches!(c.conditions.as_slice(), [CompletionCondition::CommandMarkerAcquired]),
        "must not collapse to CommandMarkerAcquired only: {:?}",
        c.conditions
    );
}

#[test]
fn checked_search_alone_is_not_analysis_evidence() {
    // Regression: search-only audit contracts must still require a read.
    // Without this, run a4530759 (audit mission, all criteria
    // SEARCH_CHECKED_OK) completed with no file ever read.
    let contract = SubgoalCompletionEngine::infer_contract(
        "run_a4530759_shape",
        "OBJECTIVE: Conduct a comprehensive read-only audit across bins/, apps/, crates/.\n\
             MANDATORY NODE SUCCESS CRITERIA:\n\
             SEARCH_CHECKED_OK:crates:router\n\
             SEARCH_CHECKED_OK:crates:Verifier\n\
             ANALYSIS_OK",
    );

    assert!(
        contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired)),
        "audit contract must require source-code evidence; got {:?}",
        contract.conditions
    );
    assert!(
        contract.conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered)),
        "ANALYSIS_OK audit must require the halt deliverable; got {:?}",
        contract.conditions
    );
}

#[test]
fn headerless_audit_discussing_markers_does_not_collapse_to_cmd_ok() {
    let mission = r#"Mission 01 (re-run): Code audit of the mission-completion decision path.

Scope:
Read each of these files in full with `read_file`:
- crates/runtime_core/src/completion_engine.rs
- crates/runtime_core/src/epistemic_engine.rs

Required report sections in `mission_01_completion_audit.md`, in this exact order:
2. Evidence flow: how `READ_OK`, `WRITE_OK`, `CMD_OK`, `WRITE_NOOP`, and `WRITE_CONFORMANCE_FAILED` markers reach the decision.

Rules:
- Read-only investigation. Read-only git commands (`git status`, `git diff`) are allowed.
- Do not modify any source, config, or Cargo file.
- The only file you may write is `mission_01_completion_audit.md`."#;

    let c = SubgoalCompletionEngine::infer_contract("task_1", mission);

    assert!(c.read_only);
    assert!(!c.is_mutation_task);
    assert!(
        !c.conditions.iter().any(|cond| matches!(
            cond,
            CompletionCondition::CommandMarkerAcquired
                | CompletionCondition::CommandExecutionVerified { .. }
        )),
        "backticked CMD_OK in prose must not mint a command condition: {:?}",
        c.conditions
    );
    assert!(
        c.conditions.iter().any(|cond| matches!(cond, CompletionCondition::ReadMarkerAcquired)),
        "read intent must be preserved: {:?}",
        c.conditions
    );
    assert!(
        c.conditions
            .iter()
            .any(|cond| matches!(cond, CompletionCondition::SourceCodeEvidenceRequired)),
        "audit must require source evidence: {:?}",
        c.conditions
    );
    assert!(
        c.conditions.iter().any(|cond| matches!(
            cond,
            CompletionCondition::WritePathAcquired { path }
                if path == "mission_01_completion_audit.md"
        )),
        "report write target must be preserved: {:?}",
        c.conditions
    );
}
