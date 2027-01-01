pub use crate::cortical::halt_claims::*;

#[cfg(test)]
mod claim_conflict_tests {
    use super::write_report_claim_conflicts;

    const P: &str = "mission_05_reliability_defect.md";
    const TEST_SRC: &str = "    #[test]\n    fn run_step_stops_tick_on_first_failure() {\n        let n = exec.run_step_with(|id| Err(id.to_string())).unwrap();\n    }\n";

    #[test]
    fn flags_uncited_existing_test() {
        let r = "1. Root cause\n`run_step_with` returns early.\n\n2. Evidence\nx\n";
        assert!(!write_report_claim_conflicts(P, r, TEST_SRC).is_empty());
    }

    #[test]
    fn allows_report_that_cites_the_test() {
        let r = "1. Root cause\n`run_step_with` returns early; see `run_step_stops_tick_on_first_failure`.\n\n2. Evidence\nx\n";
        assert!(write_report_claim_conflicts(P, r, TEST_SRC).is_empty());
    }

    #[test]
    fn flags_never_stored_when_source_assigns() {
        let ev = "            node.result_evidence = output;\n";
        let r = "1. Root cause\nThe code never stores `result_evidence` on failure.\n\n2. Evidence\nx\n";
        let c = write_report_claim_conflicts(P, r, ev);
        assert!(c.iter().any(|m| m.contains("result_evidence")));
    }

    #[test]
    fn no_conflict_without_assignment() {
        let r = "1. Root cause\nThe code never stores `result_evidence` on failure.\n\n2. Evidence\nx\n";
        assert!(write_report_claim_conflicts(P, r, "").is_empty());
    }

    #[test]
    fn flags_reconcile_alter_and_intended_design_paradox() {
        let r1 = "1. Root cause\n`run_step_with` returns Ok.\n".to_string()
            + "2. Tests\nPatch must reconcile `run_step_stops_tick_on_first_failure`.\n";
        let c1 = write_report_claim_conflicts(P, &r1, TEST_SRC);
        assert!(c1.iter().any(|m| m.contains("altering/invalidating")));
        let r2 = concat!(
            "1. Root cause\n`run_step_with` returns Ok.\n",
            "2. Patch\n```diff\n- return Ok(n);\n+ return Err(e);\n```\n",
            "8. Risks\nKeeping Ok is the intended design (not `run_step_stops_tick_on_first_failure`).\n"
        );
        let c2 = write_report_claim_conflicts(P, r2, TEST_SRC);
        assert!(c2.iter().any(|m| m.contains("is the intended design")));
        let ok = "1. Root cause\n`get_ready` hangs.\n2. Patch\n```diff\n- a\n+ b\n```\n8. Notes\nWhile X works as intended, Y hangs.\n";
        assert!(write_report_claim_conflicts(P, ok, "").is_empty());
    }

    #[test]
    fn audit_inventory_in_section_1_is_not_treated_as_defect_symbol() {
        let r = "1. Completion decision functions\n- `run_step_with` evaluates DAG steps.\n\n5. Verified defects\n- NO_DEFECT verified.\n\n6. Potential risks\n- None.\n";
        assert!(
            write_report_claim_conflicts("mission_01_completion_audit.md", r, TEST_SRC).is_empty()
        );
        let bad_s5 = "1. Completion decision functions\n- `other_fn` works.\n\n5. Verified defects\n- `run_step_with` always aborts.\n\n6. Potential risks\n- None.\n";
        assert!(!write_report_claim_conflicts("mission_01_completion_audit.md", bad_s5, TEST_SRC)
            .is_empty());
    }
}

#[cfg(test)]
mod rule_of_law_followup_tests {
    use super::*;

    #[test]
    fn proposed_helpers_and_fixture_ids_are_exempt_and_case_flip_hint_suppressed() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub enum Build { A }\npub fn get_ready_tasks() {}\n";
        let report = "5. Proposed patch\n- Add a helper `mark_blocked_dependents` that scans nodes.\n- Add a unit test with a task whose `id` is `child`.\n```diff\n+fn blocked_tasks() {}\n```\n";
        assert!(write_report_unverified_with_suggestions("audit.md", report, ev, "Audit", false)
            .is_empty());
        // Bare ungrounded claim outside proposal context is still flagged, without `child` -> `Build`.
        let bad = "1. Root cause\n`child` is broken in production.\n";
        let res = write_report_unverified_with_suggestions("audit.md", bad, ev, "Audit", false);
        assert_eq!(res.len(), 1, "{res:?}");
        assert_eq!(res[0].0, "child");
        assert_eq!(res[0].1, None);
    }

    #[test]
    fn claim_extract_tests_does_not_bleed_into_next_evidence_block() {
        let ev = concat!(
            "#[test]\n",
            "fn short_failure_is_unchanged() {\n",
            "    assert_eq!(failed_node_evidence(\"boom\".to_string()), \"boom\");\n",
            "}\n",
            "}}\n",
            "[READ_OK] src/graph.rs\n",
            "[PROPOSITION] Defined symbols: pub fn get_ready_tasks(&self)\n",
        );
        let rep = "1. Root cause\n`get_ready_tasks` hides missing deps.\n2. Details\nDone.\n";
        let conflicts = write_report_claim_conflicts("audit.md", rep, ev);
        assert!(
            !conflicts.iter().any(|c| c.contains("short_failure_is_unchanged")),
            "{conflicts:?}"
        );
    }

    #[test]
    fn halt_root_cause_mismatch_catches_contradiction_and_allows_match() {
        let art = "# Report\n## 1. Root cause\n- `get_ready_tasks` returns empty on missing or cyclic dependency.\n## 2. Supporting code evidence\n- `run_dag` prints generic stall message.\n";
        let bad_halt = "The report details the root cause (failure to store command stderr/exit status in result_evidence), supporting code evidence, and risks.";
        assert!(halt_root_cause_conflicts_with_artifact(bad_halt, art).is_some());

        let good_halt = "The report details the root cause (missing or cyclic dependency diagnostics in get_ready_tasks) and risks.";
        assert!(halt_root_cause_conflicts_with_artifact(good_halt, art).is_none());
    }

    #[test]
    fn grade_a_fixture_absence_stdlib_and_colon_root_cause() {
        let report = "## 1. Root cause\n- `graph.rs:40` `get_ready_tasks` skips `InProgress`.\n## 3. Trigger\n- Trigger: node `B` depends on node `A`; `A` fails. `B` is absent because `A` never completed.\n";
        let abs = write_report_unsupported_absences(
            "mission_05_reliability_defect.md",
            report,
            "[READ_OK] graph.rs\npub fn get_ready_tasks() {}",
        );
        assert!(abs.is_empty(), "expected fixture letters A/B exempt, got {:?}", abs);

        assert!(is_grounding_skip_token("position"));
        assert!(is_grounding_skip_token("filter_map"));

        let halt_proposed = "REGRESSION TEST DESIGN:\nAdd a test `downstream_tasks_recognize_failed_dependency` in `graph.rs`.";
        assert!(unverified_symbols_in_halt(halt_proposed, "pub fn get_ready_tasks() {}").is_empty());

        let art = "# Mission 05\n\n## 1. Root cause (file:line)\n- `crates/nexus_dag_orchestrator/src/executor.rs:206` `run_step_with`\n- `crates/nexus_dag_orchestrator/src/graph.rs:40` `get_ready_tasks`\n\n## 2. Supporting code evidence\n- other";
        let bad_colon = "ROOT CAUSE:\n`crates/nexus_dag_orchestrator/src/executor.rs:249-257` (`run_step_with`) and `crates/nexus_dag_orchestrator/src/bin/nexus_orchestrator.rs:84-98` (`run_dag`).";
        assert!(halt_root_cause_conflicts_with_artifact(bad_colon, art).is_some());
        let good_colon = "ROOT CAUSE:\n`crates/nexus_dag_orchestrator/src/executor.rs:206` (`run_step_with`) and `crates/nexus_dag_orchestrator/src/graph.rs:40` (`get_ready_tasks`).";
        assert!(halt_root_cause_conflicts_with_artifact(good_colon, art).is_none());
    }
}

#[cfg(test)]
mod rule_of_law_anti_thrash_tests {
    use super::*;

    #[test]
    fn exempts_interposed_proposed_helper_signals_and_fixture_letters() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "4. Reproduction\n- Create two tasks: `A` (fails) and `B` (depends on `A`).\n",
            "- Send `SIGKILL` to the process.\n",
            "5. Proposed patch\n- Add a `reset_in_progress` helper in `graph.rs`.\n",
        );
        assert!(write_report_unverified_with_suggestions("audit.md", report, ev, "Audit", false)
            .is_empty());
    }

    #[test]
    fn exempts_identifiers_declared_on_diff_plus_lines_only() {
        let ev = "[READ_OK] src/graph.rs
FULL FILE CONTENT:
pub fn get_ready_tasks() {}
";
        let report = concat!(
            "## 5. Proposed patch
",
            "```diff
",
            "+    pub fn missing_dependencies(&self) -> Vec<(String, String)> {
",
            "+        self.bogus_unverified_call();
",
            "+        Vec::new()
",
            "+    }
",
            "     pub fn context_only_fn() {}
",
            "```
",
            "## 7. Regression tests
",
            "- Cycles yield an empty `missing_dependencies` result.
",
            "- Do not call `bogus_unverified_call` or `context_only_fn`.
",
            "- No `really_absent_fn` exists in `graph.rs`.
",
        );
        let unverified = write_report_unverified_symbols("audit.md", report, ev, "Audit", false);
        assert!(!unverified.iter().any(|s| s == "missing_dependencies"));
        assert!(unverified.iter().any(|s| s == "bogus_unverified_call"));
        assert!(unverified.iter().any(|s| s == "context_only_fn"));

        let absences = write_report_unsupported_absences("audit.md", report, ev);
        assert!(!absences.iter().any(|s| s == "missing_dependencies"));
        assert!(absences.iter().any(|s| s == "really_absent_fn"));
    }

    #[test]
    fn later_diff_declaration_does_not_exempt_earlier_production_claim() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "## 1. Root cause\n",
            "The production execution path calls `invented_helper`.\n",
            "## 5. Proposed patch\n",
            "```diff\n",
            "+fn invented_helper() {}\n",
            "```\n",
        );
        let unverified = write_report_unverified_symbols("audit.md", report, ev, "Audit", false);
        assert!(
            unverified.iter().any(|s| s == "invented_helper"),
            "a later proposed declaration must not validate an earlier production claim"
        );
    }

    #[test]
    fn later_diff_declaration_does_not_exempt_earlier_absence_claim() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "## 1. Source verification\n",
            "No `invented_helper` exists in the current production source.\n",
            "## 5. Proposed patch\n",
            "```diff\n",
            "+fn invented_helper() {}\n",
            "```\n",
        );
        let absences = write_report_unsupported_absences("audit.md", report, ev);
        assert!(
            absences.iter().any(|s| s == "invented_helper"),
            "a proposed declaration must not erase an earlier source-absence finding"
        );
    }

    #[test]
    fn negated_test_edit_language_is_allowed_but_real_edit_is_flagged() {
        let ev = concat!(
            "[READ_OK] src/executor.rs\nFULL FILE CONTENT:\n",
            "#[test]\nfn run_step_returns_zero_on_missing_dependency() {}\n",
            "#[test]\nfn run_dag_reports_failed() {}\n",
        );
        let safe = concat!(
            "## 7. Regression tests\n",
            "- Do not modify existing tests; the new assertions must agree with `run_step_returns_zero_on_missing_dependency`.\n",
            "- No change to `run_dag_reports_failed`.\n",
        );
        assert!(write_report_claim_conflicts("audit.md", safe, ev).is_empty());

        let unsafe_clause = concat!(
            "## 7. Regression tests\n",
            "- Do not modify other files; update `run_step_returns_zero_on_missing_dependency` to expect Err.\n",
            "- We should remove `run_dag_reports_failed`.\n",
        );
        let conflicts = write_report_claim_conflicts("audit.md", unsafe_clause, ev);
        assert!(conflicts
            .iter()
            .any(|c| c.contains("run_step_returns_zero_on_missing_dependency")));
        assert!(conflicts.iter().any(|c| c.contains("run_dag_reports_failed")));
    }

    #[test]
    fn fixture_letters_stay_exempt_across_lines_and_description_strings() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "## 3. Trigger\n",
            "- Trigger: node `B` depends on node `A`; `A` fails.\n",
            "- Only `A` is reported; `B` stays silent.\n",
            "- Second entry has description `second`.\n",
            "- Bogus `Z` and `fake_real_fn`.\n",
        );
        let unverified = write_report_unverified_symbols("audit.md", report, ev, "Audit", false);
        assert!(!unverified.iter().any(|s| s == "A"));
        assert!(!unverified.iter().any(|s| s == "B"));
        assert!(!unverified.iter().any(|s| s == "second"));
        assert!(unverified.iter().any(|s| s == "Z"));
        assert!(unverified.iter().any(|s| s == "fake_real_fn"));
    }

    #[test]
    fn compile_error_report_with_cmd_err_only_does_not_require_read_backticks() {
        let mut corpus = "[WRITE_OK] tmp/stress/a6/broken.rs\n[CMD_ERR] Command: rustc tmp/stress/a6/broken.rs\nStatus: exit status: 1\nSTDERR:\nerror[E0308]: mismatched types\n --> tmp/stress/a6/broken.rs:1:26\n1 | fn main() { let x: i32 = \"not a number\"; }\n".to_string();
        corpus.push_str(&"[CRITIC_VETO] chatter line\n".repeat(60));
        let rpt = "# Compilation Error Report\n\nInvoking `rustc tmp/stress/a6/broken.rs` failed with exit status 1 and emitted `error[E0308]: mismatched types` at line `1:26` due to assigning a string literal to an integer binding.\n\nEND OF REPORT\n";
        assert!(report_defects(rpt, &corpus).is_empty(), "{:?}", report_defects(rpt, &corpus));
    }
}

#[cfg(test)]
mod pass_count_tests {
    use super::pass_count_conflicts;

    #[test]
    fn exit_status_is_not_a_pass_count() {
        let ev = "[CMD_OK] Command: x\ntest result: ok. 3 passed; 0 failed";
        assert!(pass_count_conflicts("exit status 0, passing all 3 unit tests", ev).is_empty());
    }

    #[test]
    fn inline_invented_test_name_is_rejected() {
        let ev =
            "[CMD_OK] Command: x\ntest tests::real ... ok\ntest result: ok. 1 passed; 0 failed";
        let bad = "Output: \"running 1 test test tests::fake ... ok\"";
        assert!(!pass_count_conflicts(bad, ev).is_empty());
        assert!(pass_count_conflicts("test tests::real ... ok", ev).is_empty());
    }

    #[test]
    fn unrun_test_claim_is_rejected() {
        let ev = "[CMD_OK] Command: cat << 'EOF' > x\n(Command produced no output)";
        assert!(!pass_count_conflicts("resulting in 3 tests passing", ev).is_empty());
        assert!(!pass_count_conflicts("3 tests passed", ev).is_empty());
    }

    #[test]
    fn pass_count_must_match_command_output() {
        let ev = "[CMD_OK] Command: x\n[CMD_HASH] ab\nSTDOUT:\ntest result: ok. 1 passed; 0 failed\n[HALT] y\ntest result: ok. 3 passed;";
        assert!(!pass_count_conflicts("Pass count: 3", ev).is_empty());
        assert!(!pass_count_conflicts("3 tests ran and 3 passed.", ev).is_empty());
        assert!(pass_count_conflicts("1 passed", ev).is_empty());
    }
}
