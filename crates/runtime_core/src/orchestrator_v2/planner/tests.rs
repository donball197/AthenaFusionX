pub(super) use super::rewrites::directive_is_read_only;
pub use super::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_observation_fallback_requires_cmd_ok() {
        let directive = "Perform a read-only investigation and report the current host uptime, filesystem capacity for /, available memory/RAM, and load average. Do not use SearchMemory.";

        assert_eq!(
            PlannerAgent::fallback_success_criteria(directive).unwrap(),
            vec!["CMD_OK".to_string()]
        );
    }

    fn parse(json: &str) -> Result<TaskGraph> {
        PlannerAgent::parse_task_graph(json, "test directive")
    }

    #[test]
    fn mathematical_derivation_directive_is_detected() {
        let directive =
            "Verify the six-state ALL/ANY algebra, compute the full 6x6 ANY table, and check duality.";

        assert!(PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn ordinary_verify_directive_is_not_treated_as_mathematical_derivation() {
        let directive = "Verify the router source contract using read-only source inspection.";

        assert!(!PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn assessment_algebra_review_with_supplied_table_uses_verification_fast_path() {
        let directive = r#"You are reviewing the Assessment enum from nexus_evidence_requirements.

States: SC, SP, RC, RP, NP, NN

ALL table (rows = left, cols = right):
        SC  SP  RC  RP  NP  NN
SC      SC  SP  RC  RP  NP  NN
SP      SP  SP  RC  RP  RP  RP
RC      RC  RC  RC  RC  RC  RC
RP      RP  RP  RC  RP  RP  RP
NP      NP  NP  RC  RP  NP  NN
NN      NN  NN  RC  RP  NN  NN

Tasks:
1. Verify ALL is commutative and idempotent.
2. Verify RC is absorbing for ALL.
3. Verify SC > SP > NP > NN ordering for non-rejection states.
4. Compute the full 6x6 ANY table using duality.
5. Check ANY is commutative and idempotent.
6. Verify SC is absorbing for ANY.
7. Check duality for all 36 pairs.
8. Report contradictions or edge cases."#;

        assert!(PlannerAgent::is_mathematical_derivation_directive(directive));

        let graph = PlannerAgent::create_mathematical_verification_graph(directive);
        let node = graph.nodes.get("task_1").expect("math verification node");

        assert_eq!(node.success_criteria, vec!["CMD_OK".to_string()]);
        assert!(node.objective.contains("SUPPLIED_RUST_ALL_MISMATCHES"));
        assert!(node.objective.contains("VERIFICATION_EXECUTED"));
        assert!(!node.objective.contains("WRITE_OK:"));
    }

    #[test]
    fn source_review_of_enum_is_not_treated_as_mathematical_derivation() {
        let directive =
            "Review the Assessment enum and verify the six-state ALL/ANY algebra and duality.";

        assert!(!PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn supplied_mathematical_table_is_not_replaced_by_synthetic_verification_command() {
        let directive =
            "Verify the six-state ALL/ANY algebra using the supplied ALL TABLE and ANY TABLE.";

        assert!(!PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn pure_mathematical_derivation_without_supplied_results_is_detected() {
        let directive =
            "Derive the six-state ALL/ANY algebra and verify its duality and commutativity.";

        assert!(PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn bare_all_or_any_words_do_not_trigger_the_math_fast_path() {
        let directive = "Verify all steps of the release.";

        assert!(!PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn software_lookup_table_is_not_a_mathematical_table() {
        let directive = "Verify the lookup table for routing.";

        assert!(!PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn requested_truth_table_still_takes_the_math_fast_path() {
        let directive = "Derive the six-state ALL/ANY truth table and verify its duality.";

        assert!(PlannerAgent::is_mathematical_derivation_directive(directive));
    }

    #[test]
    fn mathematical_derivation_creates_exact_deterministic_cmd_strategy() {
        let directive = "Verify the six-state ALL/ANY algebra and compute the full 6x6 ANY table.";

        let graph = PlannerAgent::create_mathematical_verification_graph(directive);
        let node = &graph.nodes["task_1"];

        assert!(
            node.objective.starts_with(
                "MATHEMATICAL_EXECUTION_VERIFIED: Execute `python3 - <<'ATHENAFUSIONX_MATH_VERIFY_EOF'"
            ),
            "mathematical nodes must contain an explicit mathematical execution contract and executable Python heredoc"
        );
        assert_eq!(node.success_criteria, vec!["CMD_OK".to_string()]);

        let command = crate::completion_engine::extract_required_command(&node.objective)
            .expect("mathematical node must expose an exact executable command");

        assert!(command.starts_with("python3 - <<'ATHENAFUSIONX_MATH_VERIFY_EOF'"));
        assert!(command.contains("ALL TABLE"));
        assert!(command.contains("ANY TABLE"));
        assert!(command.contains("DUALITY_ALL_36"));

        let strategies = nexus_strategy_algorithms::DirectiveStrategyCompiler::compile(
            &nexus_strategy_algorithms::DirectiveInputs {
                problem: node.objective.clone(),
                problem_lower: node.objective.to_lowercase(),
                required_command: Some(command.clone()),
                ..Default::default()
            },
        )
        .expect("exact command must compile deterministically");

        assert_eq!(strategies, vec![format!("execute_command:{}", command)]);

        let inferred = crate::completion_engine::SubgoalCompletionEngine::infer_contract(
            &node.id,
            &node.objective,
        );

        assert_eq!(
            inferred.conditions,
            vec![crate::completion_engine::CompletionCondition::MathematicalExecutionVerified {
                command,
            }],
            "mathematical execution node must require verification of the exact command"
        );
    }

    #[test]
    fn fallback_rejects_directives_without_deterministic_success_contract() {
        let directive =
            "Review the Assessment enum and verify the six-state ALL/ANY algebra and duality.";

        let result = PlannerAgent::create_fallback_graph(directive);

        assert!(
            result.is_err(),
            "fallback planning must fail closed when no deterministic success contract exists"
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Cannot construct a deterministic fallback success contract"),
            "fallback failure must preserve the deterministic-contract reason"
        );
    }

    #[test]
    fn explicit_search_memory_directive_creates_native_memory_node() {
        let directive = "Use the SearchMemory tool to recall prior memory about host observations.";

        let graph = PlannerAgent::create_search_memory_graph(directive);

        assert_eq!(graph.nodes.len(), 1);

        let node = &graph.nodes["task_1"];

        assert_eq!(node.required_agent, "CodeAnalyzer");
        assert_eq!(node.objective, directive);
        assert_eq!(node.success_criteria, vec!["SEARCH_MEMORY_OK".to_string()]);

        assert!(!node.success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn explicit_search_memory_directive_is_detected_before_model_planning() {
        assert!(PlannerAgent::is_explicit_search_memory_directive(
            "Run searchmemory for prior errors"
        ));
        assert!(PlannerAgent::is_explicit_search_memory_directive("Call search_memory now"));
        assert!(PlannerAgent::is_explicit_search_memory_directive("search memory for timeout fix"));
        assert!(!PlannerAgent::is_explicit_search_memory_directive(
            "STEP 1: READ_OK:crates/foo.rs and search memory"
        ));

        let source = include_str!("mod.rs");
        let gen_start =
            source.find("pub async fn generate_plan(").expect("generate_plan must exist");
        let region = &source[gen_start..];
        let guard_pos = region
            .find("Self::is_explicit_search_memory_directive(directive)")
            .expect("deterministic SearchMemory planner guard must exist");
        let graph_pos = region
            .find("Self::create_search_memory_graph(directive)")
            .expect("create_search_memory_graph fast path must exist");
        let payload_pos = region
            .find("Self::build_planner_payload(directive)")
            .expect("build_planner_payload must exist");

        assert!(guard_pos < graph_pos && graph_pos < payload_pos);
    }

    #[test]
    fn planner_rejects_legacy_self_attestation_criterion() {
        let result = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Read router.rs",
                        "success_criteria": ["NODE_OBJECTIVE_EXECUTED_AND_VERIFIED"]
                    }
                }
            }"#,
        );

        assert!(
            result.is_err(),
            "planner must reject a criterion that merely attests to its own completion marker"
        );
    }

    #[test]
    fn explicit_success_criteria_are_preserved() {
        let graph = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Read router.rs",
                        "success_criteria": ["READ_OK:crates/runtime_core/src/router.rs"]
                    }
                }
            }"#,
        )
        .expect("valid graph should parse");

        assert_eq!(
            graph.nodes["task_1"].success_criteria,
            vec!["READ_OK:crates/runtime_core/src/router.rs"]
        );
    }

    #[test]
    fn missing_success_criteria_are_rejected_for_real_nodes() {
        let result = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Read router.rs"
                    }
                }
            }"#,
        );

        assert!(result.is_err());
    }

    #[test]
    fn empty_success_criteria_are_rejected_for_real_nodes() {
        let result = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Read router.rs",
                        "success_criteria": []
                    }
                }
            }"#,
        );

        assert!(result.is_err());
    }

    #[test]
    fn planner_rejects_cmd_ok_for_read_only_audit_node() {
        let result = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Audit compiler remediation requirements 1 through 6 using read-only source inspection.",
                        "success_criteria": ["CMD_OK"]
                    }
                }
            }"#,
        );

        assert!(result.is_err());
    }

    #[test]
    fn planner_accepts_cmd_ok_for_explicit_command_node() {
        let graph = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Execute command `uptime; df -h /; free -m` and report host resources.",
                        "success_criteria": ["CMD_OK"]
                    }
                }
            }"#,
        )
        .expect("explicit command node should accept CMD_OK");

        assert_eq!(graph.nodes["task_1"].success_criteria, vec!["CMD_OK"]);
    }

    #[test]
    fn fallback_command_gets_cmd_contract() {
        let criteria =
            PlannerAgent::fallback_success_criteria("execute command `uptime; df -h /; free -m`")
                .expect("command fallback should produce a contract");

        assert_eq!(criteria, vec!["CMD_OK"]);
    }

    #[test]
    fn scoped_carve_out_directive_is_not_read_only_for_verify_node() {
        let directive = "Create tests/sample_unit.py. Do not modify any file other than tests/sample_unit.py. Then run pytest.";
        assert!(!directive_is_read_only(directive));
        let obj = format!(
            "Run cd repo && .venv/bin/python -m pytest tests/sample_unit.py -v\n\nROOT DIRECTIVE CONTEXT:\n{}",
            directive
        );
        let c = crate::completion_engine::SubgoalCompletionEngine::infer_contract("task_3", &obj);
        assert!(!c.read_only);
    }

    #[test]
    fn fallback_read_only_mission_never_gets_write_contract() {
        let directive = "Perform a READ-ONLY final audit. Do not modify any source files.                          Synthesize the final audit report in your response.";

        let result = PlannerAgent::fallback_success_criteria(directive);

        assert!(
            !matches!(
                result.as_ref(),
                Ok(criteria) if criteria.iter().any(|c| c.starts_with("WRITE_OK:"))
            ),
            "READ-ONLY fallback must never produce WRITE_OK"
        );
    }

    #[test]
    fn fallback_write_gets_write_contract() {
        let criteria = PlannerAgent::fallback_success_criteria("write model_routing_analysis.md")
            .expect("write fallback should produce a contract");

        assert_eq!(criteria, vec!["WRITE_OK:model_routing_analysis.md"]);

        let dotted =
            PlannerAgent::fallback_success_criteria("Write mission_04_worker_recovery.md.")
                .expect("write fallback should trim trailing sentence period");
        assert_eq!(dotted, vec!["WRITE_OK:mission_04_worker_recovery.md"]);
    }

    #[test]
    fn fallback_read_gets_read_contract() {
        let criteria =
            PlannerAgent::fallback_success_criteria("read crates/runtime_core/src/router.rs")
                .expect("read fallback should produce a contract");

        assert_eq!(criteria, vec!["READ_OK:crates/runtime_core/src/router.rs"]);
    }

    #[test]
    fn fallback_skips_python_module_names_and_keeps_pytest_target() {
        let d = "Write comprehensive pytest unit tests for glm53_flash.tokenizer and glm53_flash.evaluator into glm-5.3-flash-from-scratch/tests/test_zero_hints_eval.py and verify they pass with pytest -q glm-5.3-flash-from-scratch/tests/test_zero_hints_eval.py.";
        let criteria = PlannerAgent::fallback_success_criteria(d).expect("fallback criteria");
        assert_eq!(
            criteria,
            vec![
                "WRITE_OK:glm-5.3-flash-from-scratch/tests/test_zero_hints_eval.py".to_string(),
                "COMMAND_OK:pytest -q glm-5.3-flash-from-scratch/tests/test_zero_hints_eval.py"
                    .to_string(),
            ]
        );
        assert!(PlannerAgent::objective_requires_command(
            "Verify tests pass with pytest -q glm-5.3-flash-from-scratch/tests/test_zero_hints_eval.py"
        ));
    }

    #[test]
    fn fallback_rejects_ambiguous_directive() {
        let result = PlannerAgent::fallback_success_criteria(
            "analyze the architecture and provide recommendations",
        );

        assert!(result.is_err());
    }

    #[test]
    fn terminal_nodes_are_removed_before_contract_validation() {
        let graph = parse(
            r#"{
                "nodes": {
                    "task_1": {
                        "id": "task_1",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "halt"
                    },
                    "task_2": {
                        "id": "task_2",
                        "deps": [],
                        "required_agent": "CodeAnalyzer",
                        "objective": "Read router.rs",
                        "success_criteria": ["READ_OK:crates/runtime_core/src/router.rs"]
                    }
                }
            }"#,
        )
        .expect("terminal node should be stripped");

        assert_eq!(graph.nodes.len(), 1);
        assert!(graph.nodes.contains_key("task_2"));
        assert!(!graph.nodes.contains_key("task_1"));
    }
}

/// The loose "search" + "memory" heuristic is meant for short one-line requests
/// ("search memory for X"). A long structured mission mentions both words in
/// prose ("do not use semantic memory", "openfang-memory", "search the source")
/// and must reach the LLM planner instead of collapsing into one
/// SEARCH_MEMORY_OK node.
#[cfg(test)]
mod criterion_validation_tests {
    use super::PlannerAgent;

    #[test]
    fn drops_leaked_end_of_report_token_when_valid_criteria_exist() {
        let json = r#"{
            "nodes": {
                "t1": {
                    "id": "t1",
                    "deps": [],
                    "required_agent": "CodeAnalyzer",
                    "objective": "Read files and write tmp/review/b4.md",
                    "success_criteria": ["READ_OK:add.rs", "WRITE_OK:tmp/review/b4.md", "END_OF_REPORT"],
                    "priority": 1
                }
            }
        }"#;
        let graph =
            PlannerAgent::parse_task_graph(json, "Read files and write tmp/review/b4.md").unwrap();
        assert_eq!(
            graph.nodes["t1"].success_criteria,
            vec!["READ_OK:add.rs".to_string(), "WRITE_OK:tmp/review/b4.md".to_string()]
        );
    }

    #[test]
    fn rejects_node_with_only_unknown_criterion() {
        let json = r#"{
            "nodes": {
                "t1": {
                    "id": "t1",
                    "deps": [],
                    "required_agent": "CodeAnalyzer",
                    "objective": "Audit code",
                    "success_criteria": ["END_OF_REPORT"],
                    "priority": 1
                }
            }
        }"#;
        assert!(PlannerAgent::parse_task_graph(json, "Audit code").is_err());
    }
}
