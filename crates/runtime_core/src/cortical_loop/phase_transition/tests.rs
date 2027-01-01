use super::{decide_phase_strategy, FsProbe, PhaseContext};

#[cfg(test)]
mod a4_phase_guard_tests {
    use super::{decide_phase_strategy, FsProbe, PhaseContext};
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};
    use crate::contract_status::ContractStatus;

    struct DummyFs;
    impl FsProbe for DummyFs {
        fn is_file(&self, _path: &str) -> bool { true }
        fn is_dir(&self, _path: &str) -> bool { false }
        fn read_to_string(&self, _path: &str) -> std::io::Result<String> { Ok(String::new()) }
    }

    #[test]
    fn patch_and_config_targets_do_not_trigger_report_rewrite_and_unread_artifact_forces_verify_read() {
        let contract = SubgoalContract {
            node_id: "task_1".to_string(),
            objective: "Create config.toml and config.json, patch both, then read both files and verify".to_string(),
            conditions: vec![
                CC::ReadPathAcquired { path: "tmp/stress/a4/config.toml".to_string() },
                CC::ReadPathAcquired { path: "tmp/stress/a4/config.json".to_string() },
                CC::WritePathAcquired { path: "tmp/stress/a4/config.toml".to_string() },
                CC::WritePathAcquired { path: "tmp/stress/a4/config.json".to_string() },
                CC::PatchPathAcquired {
                    kind: "ANY_PATCH".to_string(),
                    path: "tmp/stress/a4/config.toml".to_string(),
                    function_name: None,
                },
                CC::PatchPathAcquired {
                    kind: "ANY_PATCH".to_string(),
                    path: "tmp/stress/a4/config.json".to_string(),
                    function_name: None,
                },
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![
                ArtifactSpec { path: "tmp/stress/a4/config.toml".to_string(), reason: "toml".to_string() },
                ArtifactSpec { path: "tmp/stress/a4/config.json".to_string(), reason: "json".to_string() },
            ],
        };
        let ev = concat!(
            "[WRITE_OK] tmp/stress/a4/config.toml
",
            "[WRITE_OK] tmp/stress/a4/config.json
",
            "[DIFF_PATCH_OK] Applied changes to tmp/stress/a4/config.json
",
            "[DIFF_PATCH_OK] Applied changes to tmp/stress/a4/config.toml
",
            "[READ_OK] tmp/stress/a4/config.toml
retries = 5
",
            "[CRITIC_VETO] no READ_OK for config.json exists yet.
",
        );
        let auto_verify = Some("tmp/stress/a4/config.json".to_string());
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "diff_patch:tmp/stress/a4/config.json",
                status: ContractStatus::PartialEvidence,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &auto_verify,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: true,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &DummyFs,
        );
        assert_eq!(decision.active_strategy, "read_file:tmp/stress/a4/config.json");

        // Even with auto_verify_path = None, try_artifact_veto_rewrite must NOT force write_file:config.toml.
        let decision_no_auto = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "halt",
                status: ContractStatus::PartialEvidence,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &None,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: true,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &DummyFs,
        );
        assert_ne!(decision_no_auto.active_strategy, "write_file:tmp/stress/a4/config.toml");
    }
}

#[cfg(test)]
mod tests {
    use super::{decide_phase_strategy, FsProbe, PhaseContext};
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};
    use crate::contract_status::ContractEvaluator;

    struct FakeFs<'a> {
        files: &'a [&'a str],
        dirs: &'a [&'a str],
        read_result: Option<&'a str>,
    }

    impl FsProbe for FakeFs<'_> {
        fn is_file(&self, path: &str) -> bool {
            self.files.contains(&path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.contains(&path)
        }
        fn read_to_string(&self, _path: &str) -> std::io::Result<String> {
            match self.read_result {
                Some(body) => Ok(body.to_string()),
                None => {
                    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "simulated read failure"))
                }
            }
        }
    }

    fn base_contract(path: &str, conds: Vec<CC>) -> SubgoalContract {
        SubgoalContract {
            node_id: "task_1".to_string(),
            objective: format!("Create and patch {path}"),
            conditions: conds,
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec {
                path: path.to_string(),
                reason: "test".to_string(),
            }],
        }
    }

    #[test]
    fn unmet_patch_with_critic_demands_halt_does_not_force_halt() {
        let p = "tmp/stress/a4/config.toml";
        let contract = base_contract(
            p,
            vec![
                CC::WritePathAcquired { path: p.to_string() },
                CC::PatchPathAcquired {
                    kind: "ANY_PATCH".to_string(),
                    path: p.to_string(),
                    function_name: None,
                },
            ],
        );
        let ev = "[WRITE_OK] tmp/stress/a4/config.toml\n\
                  [READ_OK] tmp/stress/a4/config.toml\n\
                  [CRITIC_VETO] anti-redundant-read; proceed directly to halt.\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "diff_patch:tmp/stress/a4/config.toml",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("retries = 3\n") },
        );
        assert_eq!(decision.active_strategy, "diff_patch:tmp/stress/a4/config.toml");
        assert!(decision.evidence_notes.is_empty());
    }

    #[test]
    fn unmet_patch_with_recon_complete_does_not_force_halt() {
        let p = "tmp/stress/a4/config.toml";
        let contract = base_contract(
            p,
            vec![
                CC::ReadPathAcquired { path: p.to_string() },
                CC::WritePathAcquired { path: p.to_string() },
                CC::PatchPathAcquired {
                    kind: "DIFF_PATCH_OK".to_string(),
                    path: p.to_string(),
                    function_name: None,
                },
            ],
        );
        let ev = "[WRITE_OK] tmp/stress/a4/config.toml\n\
                  [READ_OK] tmp/stress/a4/config.toml\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 1.0);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "diff_patch:tmp/stress/a4/config.toml",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("retries = 3\n") },
        );
        assert_eq!(decision.active_strategy, "diff_patch:tmp/stress/a4/config.toml");
        assert!(decision.evidence_notes.is_empty());
    }

    #[test]
    fn mutation_satisfied_and_all_checks_met_forces_halt() {
        let p = "tmp/stress/a4/config.toml";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "[WRITE_OK] tmp/stress/a4/config.toml\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 1.0);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:tmp/stress/a4/config.toml",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("retries = 5\n") },
        );
        assert_eq!(decision.active_strategy, "halt");
        assert_eq!(decision.logs.len(), 1);
        assert!(decision.logs[0].contains("Mutation complete"));
        assert_eq!(decision.evidence_notes.len(), 1);
        assert!(decision.evidence_notes[0].contains("mutation criteria are satisfied"));
    }

    #[test]
    fn earlier_rule_wins_when_multiple_rules_match() {
        let p = "src/out.rs";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let reread = Some("src/a.rs".to_string());
        let none_opt: Option<String> = None;
        let unwritten = vec![p.to_string()];
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:src/out.rs",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &unwritten,
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: true,
                write_phase_ready: true,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &reread,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_eq!(decision.active_strategy, "read_file:src/a.rs");
        assert!(decision.logs.iter().any(|l| l.contains("STUCK_FORCED_REREAD")));
    }

    #[test]
    fn fs_read_failure_preserves_existing_write_phase_behavior() {
        let p = "src/lib.rs";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "[WRITE_CONFORMANCE_FAILED] check failed\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let none_opt: Option<String> = None;
        let unwritten = vec![p.to_string()];
        let ctx = PhaseContext {
            contract: &contract,
            evidence: ev,
            h_content: "write_file:src/lib.rs",
            status,
            coverage_complete: true,
            has_interior_gap: false,
            has_gap: false,
            unwritten_targets: &unwritten,
            recon_ready_for_write: true,
            has_recon_conditions: false,
            pytest_inspect_pending: false,
            pytest_failure_unresolved: false,
            requires_structured_deliverable_early: false,
            unread_source_refs: &[],
            command_only_objective: false,
            write_phase_ready: true,
            auto_verify_path: &none_opt,
            read_loop_vetoed_since_edit: false,
            stuck_forced_reread_target: &none_opt,
            mutation_satisfied: false,
            pending_verify_cmd: &none_opt,
            compile_resolved: true,
        };

        let on_err =
            decide_phase_strategy(&ctx, &FakeFs { files: &[p], dirs: &[], read_result: None });
        assert_eq!(on_err.active_strategy, "edit_or_write:src/lib.rs");

        let on_multiline = decide_phase_strategy(
            &ctx,
            &FakeFs {
                files: &[p],
                dirs: &[],
                read_result: Some("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n"),
            },
        );
        assert_eq!(on_multiline.active_strategy, "surgical_edit:src/lib.rs");
    }

    #[test]
    fn deferred_evidence_note_and_log_match_original_branch_order() {
        let p = "tmp/report.md";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let auto_verify = Some(p.to_string());
        let none_opt: Option<String> = None;

        let ev_first = "[WRITE_OK] tmp/report.md\n";
        let d1 = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev_first,
                h_content: "halt",
                status: ContractEvaluator::evaluate(&contract, ev_first, 1.0),
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &auto_verify,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("report") },
        );
        assert_eq!(d1.active_strategy, "read_file:tmp/report.md");
        assert_eq!(d1.logs.len(), 1);
        assert!(d1.logs[0].contains("forcing verification read"));
        assert_eq!(d1.evidence_notes.len(), 1);
        assert!(d1.evidence_notes[0].contains("[VERIFY_READ_PENDING] tmp/report.md"));

        // Re-running after applying the deferred note must not emit a duplicate marker.
        let ev_second = format!("{ev_first}{}", d1.evidence_notes[0]);
        let d2 = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: &ev_second,
                h_content: "halt",
                status: ContractEvaluator::evaluate(&contract, &ev_second, 1.0),
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &auto_verify,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("report") },
        );
        assert_eq!(d2.active_strategy, "read_file:tmp/report.md");
        assert!(d2.evidence_notes.is_empty());
    }

    #[test]
    fn unresolved_compile_remediation_never_forces_halt() {
        let p = "tmp/stress/a2/lib.rs";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "[WRITE_OK] tmp/stress/a2/lib.rs\n[COMPILE_FAIL_ITERATION 1]\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 1.0);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:tmp/stress/a2/lib.rs",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: false,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("pub fn broken() {") },
        );
        assert_ne!(decision.active_strategy, "halt");
        assert_eq!(decision.active_strategy, "edit_or_write:tmp/stress/a2/lib.rs");
    }

    #[test]
    fn unwritten_target_defers_expected_failure() {
        let p = "tmp/stress/a6/broken.rs";
        let contract = SubgoalContract {
            node_id: "task_1".to_string(),
            objective: "Create tmp/stress/a6/broken.rs then compile it with rustc".to_string(),
            conditions: vec![
                CC::WritePathAcquired { path: p.to_string() },
                CC::ExpectedFailureEvidenced,
                CC::HaltDelivered,
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec {
                path: p.to_string(),
                reason: "test".to_string(),
            }],
        };
        let ev = "";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let none_opt: Option<String> = None;
        let unwritten = vec![p.to_string()];
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:tmp/stress/a6/broken.rs",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &unwritten,
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_eq!(decision.active_strategy, "write_file:tmp/stress/a6/broken.rs");
    }

    #[test]
    fn command_only_pending_does_not_force_halt() {
        let contract = SubgoalContract {
            node_id: "task_2".to_string(),
            objective: "Compile lib.rs and report the pass count.".to_string(),
            conditions: vec![CC::CommandExecutionVerified {
                command: "rustc --test lib.rs -o lib_test && ./lib_test".to_string(),
            }],
            is_mutation_task: false,
            read_only: false,
            required_artifact_paths: Vec::new(),
        };
        let ev = "";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.51);
        let d = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "execute_command:rustc --test lib.rs -o lib_test && ./lib_test",
                status,
                coverage_complete: false,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &None,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: false,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_ne!(d.active_strategy, "halt");
    }

    #[test]
    fn command_only_satisfied_with_zero_reads_forces_halt() {
        let contract = SubgoalContract {
            node_id: "task_2".to_string(),
            objective: "Compile lib.rs and report the pass count.".to_string(),
            conditions: vec![CC::CommandExecutionVerified {
                command: "rustc --test lib.rs -o lib_test && ./lib_test".to_string(),
            }],
            is_mutation_task: false,
            read_only: false,
            required_artifact_paths: Vec::new(),
        };
        let ev = "[CMD_OK] Command: rustc --test lib.rs -o lib_test && ./lib_test\nStatus: exit status: 0\nSTDOUT:\ntest result: ok. 3 passed; 0 failed\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.94);
        let d = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "execute_command:rustc --test lib.rs -o lib_test && ./lib_test",
                status,
                coverage_complete: false,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &None,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: false,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_eq!(d.active_strategy, "halt");
    }
}
