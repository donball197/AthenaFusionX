pub use super::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_facts_table() {
        #[allow(clippy::type_complexity)]
        let cases: &[(&str, &[EvidenceEvent], Option<&str>, bool, bool)] = &[
            (
                "write then verifier mismatch -> rejected, rewrite available",
                &[
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::SummaryMismatch,
                        detail: "mismatch".into(),
                    },
                ],
                Some("r.md"),
                true,
                true,
            ),
            (
                "write, read, no rejection -> not rejected",
                &[
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::ReadOk { path: "r.md".into() },
                ],
                Some("r.md"),
                false,
                true,
            ),
            (
                "3 write-reject cycles exhaust rewrite budget",
                &[
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::CriticVeto {
                        reason: "incomplete".into(),
                        halt_reasoning_only: false,
                        demands_halt: false,
                    },
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::Mission,
                        detail: "fail".into(),
                    },
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                ],
                Some("r.md"),
                false,
                false,
            ),
            (
                "atomic patch and idempotent patch do not satisfy standard write veto check",
                &[
                    EvidenceEvent::PatchOk {
                        kind: PatchKind::AtomicPatch,
                        path: None,
                        function_name: None,
                    },
                    EvidenceEvent::PatchOk {
                        kind: PatchKind::PatchIdempotent,
                        path: Some("a.rs".into()),
                        function_name: Some("f".into()),
                    },
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::Mission,
                        detail: "fail".into(),
                    },
                ],
                Some("a.rs"),
                false,
                true,
            ),
        ];

        for (name, evs, target, exp_rej, exp_rew) in cases {
            let f = derive_facts(evs, *target);
            assert_eq!(f.rejected_after_last_write, *exp_rej, "{name}: rejected");
            assert_eq!(f.rewrite_available, *exp_rew, "{name}: rewrite_available");
        }
    }

    #[test]
    fn parse_covers_core_and_signal_markers() {
        let ev = concat!(
            ">> [WRITE CONFORMANCE] [WRITE_CONFORMANCE_FAILED] pytest failed\n",
            "[READ_OK] src/lib.rs\n",
            "[READ_CHUNK_OK] File: src/main.rs | Lines 1-10 of 20\n",
            "[READ_FUNCTION_OK] src/lib.rs:run\n",
            "[SEARCH_CODE_OK] Path: crates | Query: 'foo'\n",
            "[CMD_OK] Command: cargo test\n",
            "[WRITE_OK] Successfully synthesized and wrote report to out/r.md.\n",
            "[WRITE_NOOP] out/r.md -- content identical to existing file\n",
            "[DIFF_PATCH_OK] Applied changes to a.rs\n",
            "[REPLACE_LINES_OK] Replaced lines 1-3 in b.rs\n",
            "[PATCH_FUNCTION_OK] c.rs:bar\n",
            "[PATCH_IDEMPOTENT_OK] c.rs:bar\n",
            "[ATOMIC_PATCH_OK] Successfully patched 2 files: [\"a.rs\", \"b.rs\"]\n",
            "[CRITIC_VETO] Missing section 2\n",
            "[HALT_REJECTED] Mission verification failed: unmet\n",
            "[HALT_REJECTED_SUMMARY_MISMATCH] mismatch\n",
            "[HALT_REJECTED_REPORT] thin\n",
            "[HALT_REJECTED_SYMBOLS] missing sym\n",
            "[HALT_REJECTED_VERIFY_READ] read back\n",
            "[AUTO_HALT_REJECT] auto\n",
            "[LOOP_VETO] dup\n",
            "[STRATEGY_VIOLATION] bad\n",
            "[CODER_RECOVERY] step\n",
            "[CONFORMANCE_PASSED] ok\n",
            "[PRIOR_CONFORMANCE_FAILED] prior\n",
            "[CONFORMANCE_PROGRESS_STEP] 1\n",
            "[CRITIC_REPEAT_VETO] repeat\n",
            "[ANTI-LOOP] loop\n",
            "[REPLACE_LINES_REJECTED] syntax\n",
            "[DIFF_PATCH_REJECTED] no match\n",
            "[CONFORMANCE_EDIT_NOTE] note\n",
            "[HALT] Deterministic contract is satisfied.\n",
            "[NODE PHASE] done\n",
        );
        let parsed = parse(ev);
        assert!(
            parsed.contains(&EvidenceEvent::WriteConformanceFailed { raw: "pytest failed".into() })
        );
        assert!(parsed.contains(&EvidenceEvent::ReadOk { path: "src/lib.rs".into() }));
        assert!(parsed.contains(&EvidenceEvent::ReadChunkOk { path: "src/main.rs".into() }));
        assert!(parsed.contains(&EvidenceEvent::ReadFunctionOk {
            path: "src/lib.rs".into(),
            function_name: "run".into(),
        }));
        assert!(parsed
            .contains(&EvidenceEvent::SearchCodeOk { path: "crates".into(), query: "foo".into() }));
        assert!(parsed.contains(&EvidenceEvent::CmdOk { command: "cargo test".into() }));
        assert!(parsed.contains(&EvidenceEvent::WriteOk { path: "out/r.md".into() }));
        assert!(parsed.contains(&EvidenceEvent::WriteNoop { path: "out/r.md".into() }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::DiffPatch,
            path: Some("a.rs".into()),
            function_name: None,
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::ReplaceLines,
            path: Some("b.rs".into()),
            function_name: None,
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::PatchFunction,
            path: Some("c.rs".into()),
            function_name: Some("bar".into()),
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::PatchIdempotent,
            path: Some("c.rs".into()),
            function_name: Some("bar".into()),
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::AtomicPatch,
            path: None,
            function_name: None,
        }));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Mission, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::SummaryMismatch, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Report, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Symbols, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::VerifyRead, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::AutoReject, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::Halt { deterministic_contract_satisfied: true, .. }
        )));
    }

    #[test]
    fn strategize_scan_facts_match_legacy_loops() {
        fn legacy_mission_blocked(ev: &str) -> bool {
            let clean = strip_read_bodies_for_markers(ev);
            let mut blocked = false;
            for l in clean.lines() {
                let t = l.trim_start();
                if t.starts_with("[WRITE_OK]")
                    || t.starts_with("[PATCH_FUNCTION_OK]")
                    || t.starts_with("[DIFF_PATCH_OK]")
                    || t.starts_with("[REPLACE_LINES_OK]")
                {
                    blocked = false;
                } else if t.starts_with("[HALT_REJECTED] Mission verification failed") {
                    blocked = true;
                }
            }
            blocked
        }

        fn legacy_deadlock_counters(ev: &str) -> (usize, usize, usize, usize) {
            let clean_ev = strip_read_bodies_for_markers(ev);
            let lines: Vec<&str> = clean_ev.lines().collect();
            let last_ok = lines
                .iter()
                .rposition(|l| {
                    let t = l.trim_start();
                    t.starts_with("[WRITE_OK]")
                        || t.starts_with("[REPLACE_LINES_OK]")
                        || t.starts_with("[DIFF_PATCH_OK]")
                        || t.starts_with("[PATCH_FUNCTION_OK]")
                        || t.starts_with("[CMD_OK]")
                        || t.starts_with("[CODER_RECOVERY]")
                        || t.starts_with("[WRITE_CONFORMANCE_FAILED]")
                        || t.starts_with("[CONFORMANCE_EDIT_NOTE]")
                })
                .unwrap_or(0);
            let v_count = lines[last_ok..]
                .iter()
                .filter(|l| l.trim_start().starts_with("[STRATEGY_VIOLATION]"))
                .count();
            let c_vetoes = lines[last_ok..]
                .iter()
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[CRITIC_VETO]")
                        || t.starts_with("[CRITIC_REPEAT_VETO]")
                        || t.starts_with("[LOOP_VETO]")
                        || t.starts_with("[ANTI-LOOP]")
                        || t.starts_with("[REPLACE_LINES_REJECTED]")
                        || t.starts_with("[DIFF_PATCH_REJECTED]")
                })
                .count();
            let last_reset = lines
                .iter()
                .rposition(|l| {
                    let t = l.trim_start();
                    t.starts_with("[CODER_RECOVERY]")
                        || t.starts_with("[CONFORMANCE_PASSED]")
                        || t.starts_with("[CONFORMANCE_PROGRESS_STEP]")
                })
                .map(|idx| idx + 1)
                .unwrap_or(0);
            let fails = lines[last_reset..]
                .iter()
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[WRITE_CONFORMANCE_FAILED]")
                        || t.starts_with("[PRIOR_CONFORMANCE_FAILED]")
                })
                .count();
            let recoveries =
                lines.iter().filter(|l| l.trim_start().starts_with("[CODER_RECOVERY]")).count();
            (v_count, c_vetoes, fails, recoveries)
        }

        let cases = [
            "",
            "[WRITE_OK] a.py\n[HALT_REJECTED] Mission verification failed: unmet\n",
            "[HALT_REJECTED] Mission verification failed: x\n[DIFF_PATCH_OK] Applied changes to a.py\n",
            "[WRITE_OK] a.py\n[WRITE_CONFORMANCE_FAILED] err1\n[STRATEGY_VIOLATION] v1\n[CRITIC_VETO] c1\n[LOOP_VETO] c2\n",
            "[WRITE_CONFORMANCE_FAILED] err1\n[PRIOR_CONFORMANCE_FAILED] err2\n[CODER_RECOVERY] r1\n[WRITE_CONFORMANCE_FAILED] err3\n[ANTI-LOOP] x\n[DIFF_PATCH_REJECTED] y\n",
            "[WRITE_CONFORMANCE_FAILED] e1\n[CONFORMANCE_PASSED] ok\n[WRITE_CONFORMANCE_FAILED] e2\n[CONFORMANCE_PROGRESS_STEP] s\n",
            "[READ_OK] x.rs\nFULL FILE CONTENT:\n[HALT_REJECTED] Mission verification failed: spoof\n[CRITIC_VETO] spoof\n[WRITE_OK] a.py\n",
        ];

        for ev in cases {
            let f = EvidenceLedger::from_evidence(ev).facts(None);
            assert_eq!(
                f.mission_verify_failed_after_last_write,
                legacy_mission_blocked(ev),
                "mission_blocked mismatch on:\n{ev}"
            );
            assert_eq!(
                (
                    f.strategy_violations_since_progress,
                    f.vetoes_since_progress,
                    f.conformance_fails_since_recovery,
                    f.coder_recovery_count,
                ),
                legacy_deadlock_counters(ev),
                "deadlock counters mismatch on:\n{ev}"
            );
        }
    }

    #[test]
    fn turn40_halt_veto_with_write_file_mention_stays_halt_reasoning_only() {
        let ev = "[WRITE_OK] mission_01_completion_audit.md\n[CRITIC_VETO] HALT blocked by verification barrier: The [WRITE_OK] and [WRITE_ACCEPTED] markers appear only after the write_file action, which precedes the halt.\n";
        let f = EvidenceLedger::from_evidence(ev).facts(None);
        assert!(f.last_critic_veto_halt_only);
        assert!(!f.rejected_after_last_write);
    }

    #[test]
    fn migrated_files_contain_no_consumer_marker_literals() {
        let migrated_clean = [
            "src/cortical/recovery.rs",
            "src/cortical/recovery/patch_phase.rs",
            "src/cortical/recovery/substitute.rs",
            "src/cortical/recovery/contract_first.rs",
            "src/cortical/recovery/post_read.rs",
            "src/cortical/recovery/post_search.rs",
            "src/bayesian_calibration.rs",
            "src/outcome_verifier/mod.rs",
            "src/outcome_verifier/conditions.rs",
            "src/outcome_verifier/provenance.rs",
            "src/cortical_loop/ignite.rs",
            "src/orchestrator_v2/verifier.rs",
            "src/cortical_loop.rs",
            "src/task_manager/mod.rs",
            "src/task_manager/lifecycle.rs",
            "src/task_manager/node_exec.rs",
            "src/task_manager/summary.rs",
            "src/cortical_loop/phase_transition/mod.rs",
            "src/cortical_loop/phase_transition/mutation_gates.rs",
            "src/cortical_loop/phase_transition/verification_gates.rs",
            "src/cortical_loop/strategize_halt.rs",
            "src/cortical_loop/strategize_halt_fast.rs",
            "src/cortical_loop/strategize_parse_fault.rs",
            "src/cortical_loop/recovery_gates/mod.rs",
            "src/cortical_loop/recovery_gates/halt_gates.rs",
            "src/cortical_loop/recovery_gates/leak_and_target_gates.rs",
            "src/cortical_loop/recovery_gates/veto_gates.rs",
            "src/cortical_loop/recovery/auto_halt_report.rs",
            "src/cortical/source_ref.rs",
            "src/cortical_loop/strategize.rs",
            "src/cortical_loop/strategize_boundary.rs",
            "src/cortical_loop/strategize_codegen.rs",
            "src/cortical/critic_filter.rs",
            "src/cortical_loop/critic.rs",
            "src/cortical_loop/critic_bypass.rs",
            "src/cortical_loop/critic_evidence.rs",
            "src/cortical_loop/critic_halt.rs",
            "src/cortical_loop/critic_override.rs",
            "src/cortical_loop/execute.rs",
            "src/cortical_loop/execute_report_check.rs",
            "src/cortical_loop/execute_oscillation.rs",
            "src/cortical_loop/conformance_context/mod.rs",
            "src/cortical_loop/conformance_context/python_ast.rs",
            "src/cortical_loop/conformance_context/reason.rs",
            "src/cortical_loop/conformance_context/traceback.rs",
            "src/cortical_loop/evaluate.rs",
            "src/cortical_loop/evaluate_calibration.rs",
            "src/cortical_loop/evaluate_halt.rs",
            "src/cortical_loop/critic_gates.rs",
            "src/cortical_loop/execute_conformance.rs",
            "src/cortical_loop/strategize_phase.rs",
            "src/cortical_loop/strategize_dispatch.rs",
            "src/cortical_loop/preflight.rs",
            "src/cortical_loop/preflight_python_repair.rs",
            "src/cortical_loop/preflight_python_merge.rs",
            "src/action_gate.rs",
            "src/cortical/terminal_gate.rs",
            "src/anti_loop.rs",
            "src/cognition/epistemic_session.rs",
            "src/coverage.rs",
            "src/cmd_match.rs",
            "src/logic_engine.rs",
            "src/evidence_adapter.rs",
            "src/cortical/path_grounding.rs",
            "src/cortical/halt_claims/mod.rs",
            "src/cortical/halt_claims/conflicts/mod.rs",
            "src/cortical/halt_claims/conflicts/pass_counts.rs",
            "src/cortical/halt_claims/symbols/mod.rs",
            "src/cortical/halt_claims/symbols/matching.rs",
            "src/cortical/halt_claims/symbols/write_checks.rs",
            "src/cortical/prompt_builder.rs",
            "src/epistemic_engine/evidence_format.rs",
            "src/epistemic_engine/propose.rs",
            "src/evidence/types.rs",
        ];
        let patterns =
            ["starts_with(\"[", "strip_prefix(\"[", "contains(\"[", "find(\"[", "rfind(\"["];
        for rel in migrated_clean {
            let path = format!("{}/{}", env!("CARGO_MANIFEST_DIR"), rel);
            let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let code_only: String = src.split("#[cfg(test)]").next().unwrap_or(&src).into();
            for pat in patterns {
                assert!(!code_only.contains(pat), "{rel} regressed: found `{pat}` outside tests");
            }
        }
    }
}

#[cfg(test)]
mod coder_recovery_swap_tests {
    use super::*;

    #[test]
    fn coder_recovery_matches_line_start_count() {
        let ev = "[WRITE_OK] a.py\n[CODER_RECOVERY] x\n  [CODER_RECOVERY] y\n";
        let old = strip_read_bodies_for_markers(ev)
            .lines()
            .filter(|l| l.trim_start().starts_with("[CODER_RECOVERY]"))
            .count();
        let new = EvidenceLedger::from_evidence(ev).facts(None).coder_recovery_count;
        assert_eq!(old, 2);
        assert_eq!(old, new);
    }
}

#[cfg(test)]
mod parse_records_tests {
    use super::*;

    #[test]
    fn roundtrips_multiline_records_with_submarkers_and_toml_headers() {
        let ev = concat!(
            "[READ_OK] Cargo.toml\n",
            "FULL FILE CONTENT:\n",
            "[dependencies]\n",
            "serde = \"1.0\"\n",
            "[INHERITED_EVIDENCE_BODY_CAPPED]\n",
            "Body exceeded the per-file inheritance cap.\n",
            "[CMD_OK] Command: cargo test\n",
            "Status: exit status: 0\n",
            "[CMD_HASH] deadbeef\n",
            "STDOUT:\n",
            "test result: ok. 5 passed; 0 failed\n",
            "[CMD_ERR] Command: rustc bad.rs\n",
            "Status: exit status: 1\n",
            "[ACTION FAILED] Command failed\n",
            "STDERR:\n",
            "error[E0308]: mismatched types\n",
            "[HALT] Summary complete.\n",
            "Second line of halt.\n",
        );

        let recs = parse_records(ev);
        assert_eq!(recs.len(), 4);
        assert!(
            matches!(recs[0].event, EvidenceEvent::ReadOk { ref path } if path == "Cargo.toml")
        );
        assert!(recs[0].is_lineage_keep());
        assert_eq!(recs[0].body.len(), 5);

        assert!(
            matches!(recs[1].event, EvidenceEvent::CmdOk { ref command } if command == "cargo test")
        );
        assert!(recs[1].is_lineage_keep());
        assert_eq!(recs[1].body.len(), 4);

        assert!(matches!(recs[2].event, EvidenceEvent::CmdFailed { .. }));
        assert!(!recs[2].is_lineage_keep());
        assert_eq!(recs[2].body.len(), 4);

        assert!(matches!(recs[3].event, EvidenceEvent::Halt { .. }));
        assert_eq!(recs[3].rest(), "Summary complete.");
        assert_eq!(recs[3].body, vec!["Second line of halt.".to_string()]);

        assert_eq!(render_records(&recs), ev);
    }

    #[test]
    fn groups_conformance_file_slice_including_inner_markers() {
        let ev = concat!(
            "[WRITE_CONFORMANCE_FAILED] test failed\n",
            "details line\n",
            "[CONFORMANCE_FILE_SLICE] foo.rs\n",
            "[SOME_INNER_TAG] should stay in slice\n",
            "[END_CONFORMANCE_FILE_SLICE]\n",
            "[READ_OK] bar.rs\n",
        );

        let recs = parse_records(ev);
        assert_eq!(recs.len(), 3);
        assert!(matches!(recs[0].event, EvidenceEvent::WriteConformanceFailed { .. }));
        assert_eq!(recs[0].body, vec!["details line".to_string()]);
        assert!(matches!(
            recs[1].event,
            EvidenceEvent::Signal { signal: ControlSignal::ConformanceFileSlice, .. }
        ));
        assert_eq!(recs[1].body.len(), 2);
        assert!(matches!(recs[2].event, EvidenceEvent::ReadOk { ref path } if path == "bar.rs"));
        assert_eq!(render_records(&recs), ev);
    }

    #[test]
    fn own_only_scope_excludes_inherited_lineage_records() {
        let ev = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:abc]\n",
            "[READ_OK] old.rs\n",
            "[DAG LINEAGE COMPLETE sha256:abc]\n",
            "[WRITE_OK] new.md\n",
        );
        let recs = parse_records_scoped(ev, ParseScope::OwnOnly);
        assert_eq!(recs.len(), 1);
        assert!(matches!(recs[0].event, EvidenceEvent::WriteOk { ref path } if path == "new.md"));
    }
}
