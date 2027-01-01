use super::halt_gates::*;
use super::leak_and_target_gates::*;
use super::veto_gates::*;
use super::{auto_halt_report_aggregated, strip_read_bodies_for_markers};

#[cfg(test)]
mod dir_child_tests {
    use super::is_dir_child_read;
    use crate::agent_protocol::AgentAction;

    fn act(v: serde_json::Value) -> AgentAction {
        serde_json::from_value(v).expect("action JSON must deserialize as AgentAction")
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn child_of_pinned_directory_is_allowed() {
        let d = temp_dir("dir_child_test_a");
        let strategy = format!("read_file:{}", d.to_string_lossy());
        let child = d.join("f.rs").to_string_lossy().to_string();
        let a = act(serde_json::json!({"type": "read_file", "path": child}));
        assert!(is_dir_child_read(&strategy, &a));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dir_itself_sibling_and_parent_escape_are_rejected() {
        let d = temp_dir("dir_child_test_b");
        let other = temp_dir("dir_child_test_c");
        let strategy = format!("read_file:{}", d.to_string_lossy());
        let itself = act(serde_json::json!({"type": "read_file", "path": d.to_string_lossy()}));
        let sibling = act(
            serde_json::json!({"type": "read_file", "path": other.join("x.rs").to_string_lossy()}),
        );
        let escape = act(serde_json::json!({
            "type": "read_file",
            "path": format!("{}/../dir_child_test_c/x.rs", d.to_string_lossy())
        }));
        assert!(!is_dir_child_read(&strategy, &itself));
        assert!(!is_dir_child_read(&strategy, &sibling));
        assert!(!is_dir_child_read(&strategy, &escape));
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn non_directory_or_non_read_strategies_never_match() {
        let d = temp_dir("dir_child_test_d");
        let child = d.join("f.rs").to_string_lossy().to_string();
        let read = act(serde_json::json!({"type": "read_file", "path": child.clone()}));
        let write = act(serde_json::json!({"type": "write_file", "path": child, "content": "x"}));
        // strategy path is not an existing directory
        assert!(!is_dir_child_read("read_file:/nonexistent_dir_xyz_123", &read));
        // action is a write, not a read
        assert!(!is_dir_child_read(&format!("read_file:{}", d.to_string_lossy()), &write));
        // strategy is not a read_file strategy
        assert!(!is_dir_child_read(&format!("search_code:{}", d.to_string_lossy()), &read));
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod halt_reforce_tests {
    use super::should_reforce_halt_after_rejection;

    #[test]
    fn reforces_halt_after_mission_verify_rejection_on_read_only_node() {
        let ev = "[READ_OK] a.rs\n[HALT_REJECTED] Mission verification failed: non-json\n";
        assert!(should_reforce_halt_after_rejection(ev, true));
        assert!(!should_reforce_halt_after_rejection(ev, false));
    }
}

#[cfg(test)]
mod halt_more_evidence_tests {
    use super::{rejection_requests_more_evidence, should_reforce_halt_after_rejection};

    #[test]
    fn missing_file_rejection_releases_forced_halt() {
        let ev = "[READ_OK] a.rs\n[HALT_REJECTED] only 5 of 8 have been physically read. The remaining 3 files must be inspected.\n";
        assert!(rejection_requests_more_evidence(ev));
        assert!(!should_reforce_halt_after_rejection(ev, true));
    }

    #[test]
    fn no_read_ok_veto_counts_as_requesting_more_evidence() {
        let ev = "[DIFF_PATCH_OK] Applied changes to tmp/stress/a4/config.json\n[CRITIC_VETO] no READ_OK for config.json exists yet. Demand re-derivation from [READ_OK] tmp/stress/a4/config.json.\n";
        assert!(rejection_requests_more_evidence(ev));
    }

    #[test]
    fn non_json_rejection_still_reforces_after_new_reads() {
        let ev = "[HALT_REJECTED] remaining 3 files must be inspected.\n[READ_OK] b.rs\n[HALT_REJECTED] Mission verification failed: non-json\n";
        assert!(!rejection_requests_more_evidence(ev));
        assert!(should_reforce_halt_after_rejection(ev, true));
    }
}

#[cfg(test)]
mod verify_read_veto_tests {
    use super::halt_rejected_since_last_write;

    #[test]
    fn verify_read_after_pending_veto_clears_halt_block() {
        let ev = "\
[WRITE_OK] /root/athena-research/LIVE_VERIFY.md\n\
[VERIFY_READ_PENDING] /root/athena-research/LIVE_VERIFY.md\n\
[NODE PHASE] The artifact was written. Read it back now.\n\
[CRITIC_VETO] The proposed action is a halt claiming LIVE_VERIFY.md is verified, but [VERIFY_READ_PENDING] is still pending.\n\
[READ_OK] /root/athena-research/LIVE_VERIFY.md\n\
FULL FILE CONTENT:\n\
# 1. Terminal Core Line Counts\n\
END OF REPORT\n\
[READ_OK] /root/athena-research/LIVE_VERIFY.md\n";
        assert!(!halt_rejected_since_last_write(ev));
    }

    #[test]
    fn duplicate_verify_read_pending_still_clears_halt_block() {
        let ev = "\
[WRITE_OK] /root/athena-research/LIVE_VERIFY.md\n\
[VERIFY_READ_PENDING] /root/athena-research/LIVE_VERIFY.md\n\
[NODE PHASE] The artifact was written. Read it back now.\n\
[CRITIC_VETO] The proposed action is a halt claiming LIVE_VERIFY.md is verified, but [VERIFY_READ_PENDING] is still pending.\n\
[VERIFY_READ_PENDING] /root/athena-research/LIVE_VERIFY.md\n\
[READ_OK] /root/athena-research/LIVE_VERIFY.md\n";
        assert!(!halt_rejected_since_last_write(ev));
    }

    #[test]
    fn artifact_veto_after_verify_read_stays_active() {
        let ev = "\
[WRITE_OK] /root/athena-research/LIVE_VERIFY.md\n\
[VERIFY_READ_PENDING] /root/athena-research/LIVE_VERIFY.md\n\
[READ_OK] /root/athena-research/LIVE_VERIFY.md\n\
[CRITIC_VETO] Missing section 2 in LIVE_VERIFY.md; rewrite required.\n";
        assert!(halt_rejected_since_last_write(ev));
    }
}

#[cfg(test)]
mod halt_release_tests {
    use super::halt_rejected_since_last_evidence;

    const REJECT: &str =
        "\n[HALT_REJECTED_REPORT] The halt `reasoning` field IS the deliverable.\n";

    #[test]
    fn no_rejection_means_no_release() {
        assert!(!halt_rejected_since_last_evidence("[READ_OK] a.rs\nFULL FILE CONTENT:\nx\n"));
        assert!(!halt_rejected_since_last_evidence(""));
    }

    #[test]
    fn rejection_after_the_last_evidence_releases_the_forced_halt() {
        let ev = format!("[READ_OK] a.rs\nFULL FILE CONTENT:\nx\n{}", REJECT);
        assert!(halt_rejected_since_last_evidence(&ev));
    }

    #[test]
    fn new_evidence_after_a_rejection_re_arms_the_forced_halt() {
        let ev = format!("[READ_OK] a.rs\nx\n{}[READ_OK] b.rs\nFULL FILE CONTENT:\ny\n", REJECT);
        assert!(!halt_rejected_since_last_evidence(&ev));
    }

    #[test]
    fn rejection_with_no_evidence_at_all_releases() {
        assert!(halt_rejected_since_last_evidence(REJECT));
    }
}

#[cfg(test)]
mod leaked_call_tests {
    use super::leaked_execute_command;

    #[test]
    fn recovers_the_command_from_a_leaked_tool_call_tail() {
        let raw = r#"[{"type":"read_file","path":"d","reasoning":"x.<|end|><|start|> assistant to=execute_command<|channel|>analysis <|constrain|>xml<|message|><rfl:parameter name=\"command\">\nfind crates/runtime_core/src/governance -type f | sort"}]"#;
        assert_eq!(
            leaked_execute_command(raw).as_deref(),
            Some("find crates/runtime_core/src/governance -type f | sort")
        );
    }

    #[test]
    fn a_leading_cd_into_the_workspace_is_dropped() {
        let cwd = std::env::current_dir().unwrap();
        let raw = format!(
            r#"[{{"type":"halt","reasoning":"x<|end|> to=execute_command<rfl:parameter name=\"command\">\ncd {} && find src -type f | sort"}}]"#,
            cwd.display()
        );
        assert_eq!(leaked_execute_command(&raw).as_deref(), Some("find src -type f | sort"));
    }

    #[test]
    fn decoded_text_with_a_closing_tag_is_handled() {
        let raw = "to=execute_command <rfl:parameter name=\"command\">ls -la</rfl:parameter>";
        assert_eq!(leaked_execute_command(raw).as_deref(), Some("ls -la"));
    }

    #[test]
    fn no_leaked_call_means_none() {
        assert_eq!(leaked_execute_command(r#"[{"type":"halt","reasoning":"x"}]"#), None);
        assert_eq!(leaked_execute_command("to=execute_command with no parameter"), None);
    }

    #[test]
    fn matching_forced_read_is_not_overwritten_by_leaked_execute_command() {
        let read_act: crate::agent_protocol::AgentAction =
            serde_json::from_str(r#"{"type":"read_file","path":"src/mod.rs","reasoning":"x"}"#)
                .unwrap();
        assert!(!super::should_recover_leaked_execute_command(
            true,
            "read_file:src/mod.rs",
            std::slice::from_ref(&read_act),
        ));
        assert!(super::should_recover_leaked_execute_command(
            true,
            "read_file:src/other.rs",
            &[read_act],
        ));
    }
}

#[cfg(test)]
mod artifact_vetoed_predicate_tests {
    use super::*;

    /// True when any rejection marker appears AFTER the last write.
    /// Covers all 8 orderings the real evidence stream can produce.
    #[test]
    fn no_write_at_all_is_not_vetoed() {
        // Only a rejection, no [WRITE_OK]. The branch must not fire.
        assert!(!artifact_vetoed_after_last_write("[CRITIC_VETO] x"));
        assert!(!artifact_vetoed_after_last_write("[HALT_REJECTED] x"));
    }

    #[test]
    fn write_then_critic_veto_is_vetoed() {
        assert!(artifact_vetoed_after_last_write("[WRITE_OK] a.md\n[CRITIC_VETO] content wrong"));
    }

    #[test]
    fn write_then_halt_rejected_is_vetoed() {
        // This is the exact case that motivated the fix.
        assert!(artifact_vetoed_after_last_write(
            "[WRITE_OK] a.md\n[HALT_REJECTED] absence claims not paired"
        ));
    }

    #[test]
    fn write_then_both_rejections_is_vetoed() {
        assert!(artifact_vetoed_after_last_write(
            "[WRITE_OK] a.md\n[CRITIC_VETO] x\n[HALT_REJECTED] y"
        ));
    }

    #[test]
    fn rejection_before_write_is_stale() {
        // Rejection predates the write. Nothing to correct; do not fire.
        assert!(!artifact_vetoed_after_last_write("[CRITIC_VETO] x\n[WRITE_OK] a.md"));
        assert!(!artifact_vetoed_after_last_write("[HALT_REJECTED] x\n[WRITE_OK] a.md"));
    }

    #[test]
    fn write_without_rejection_is_not_vetoed() {
        assert!(!artifact_vetoed_after_last_write("[WRITE_OK] a.md"));
    }

    #[test]
    fn empty_evidence_is_not_vetoed() {
        assert!(!artifact_vetoed_after_last_write(""));
    }

    #[test]
    fn latest_of_either_marker_wins() {
        // Two writes, a rejection between them, and a final rejection after
        // the second write. The final rejection must be the one compared.
        let ev =
            "[WRITE_OK] a.md\n[HALT_REJECTED] first try\n[WRITE_OK] a.md\n[CRITIC_VETO] second try";
        assert!(artifact_vetoed_after_last_write(ev));

        // Two writes, rejection between them, nothing after the second write.
        let ev2 = "[WRITE_OK] a.md\n[CRITIC_VETO] first try\n[WRITE_OK] a.md";
        assert!(!artifact_vetoed_after_last_write(ev2));
    }
}

#[cfg(test)]
mod strategize_hardening_tests {
    use super::{
        action_tool_and_target, artifact_denied_by_policy, artifact_vetoed_after_last_write,
    };
    use crate::agent_protocol::AgentAction;
    use crate::cortical_loop::CorticalLoop;

    #[test]
    fn policy_denied_artifact_blocks_write_phase_ready() {
        let mut session = crate::cognition::epistemic_session::EpistemicSession::new(
            "Write report to /tmp/phase1_audit.md",
        );
        session.local_evidence.push_str(
            "[ACTION FAILED] path=/tmp/phase1_audit.md OS rejected action: PATH_TRAVERSAL_DENIED: /tmp/phase1_audit.md resolves outside the workspace root\n",
        );
        assert!(artifact_denied_by_policy(&session.local_evidence, "/tmp/phase1_audit.md"));
        let filtered: Vec<String> = session
            .contract
            .required_artifact_paths
            .iter()
            .map(|a| a.path.clone())
            .filter(|p| !artifact_denied_by_policy(&session.local_evidence, p))
            .collect();
        assert!(!CorticalLoop::write_phase_ready(&session.contract, &filtered, true));
    }

    #[test]
    fn artifact_vetoed_ignores_critic_veto_inside_read_body() {
        let ev = "[WRITE_OK] report.md\n                  [READ_OK] src/strategize.rs\n                  FULL FILE CONTENT:\n                  // literal text [CRITIC_VETO] inside read file\n                  [PROPOSITION] src/strategize.rs -> Defined symbols: fn a()\n";
        assert!(!artifact_vetoed_after_last_write(ev));
    }

    #[test]
    fn unmodeled_action_variants_have_distinct_identities() {
        let vmo: AgentAction =
            serde_json::from_value(serde_json::json!({"type": "vmo_create", "size": 64})).unwrap();
        let ent: AgentAction = serde_json::from_value(
            serde_json::json!({"type": "calculate_entropy", "handle": "h1"}),
        )
        .unwrap();
        let git: AgentAction =
            serde_json::from_value(serde_json::json!({"type": "git_rollback"})).unwrap();
        assert_ne!(action_tool_and_target(&vmo).0, action_tool_and_target(&ent).0);
        assert_ne!(action_tool_and_target(&vmo).0, action_tool_and_target(&git).0);
        assert_ne!(action_tool_and_target(&ent).0, action_tool_and_target(&git).0);
    }
}

#[cfg(test)]
mod veto_pivot_tests {
    use super::{veto_mandated_pivot_ok, veto_pivot_strategy};
    use crate::agent_protocol::AgentAction;
    use crate::cognition::epistemic_session::EpistemicSession;

    #[test]
    fn admits_critic_mandated_command_and_releases_forced_tool() {
        let mut session = EpistemicSession::new("Patch src/lib.rs and verify");
        session.contract.read_only = false;
        let rejected = AgentAction::PatchFunction {
            _thought_process: None,
            path: "src/lib.rs".into(),
            function_name: "calc".into(),
            new_body: "fn calc() {}".into(),
            reasoning: "patch".into(),
        };
        session.last_critic_rejected_actions =
            Some(vec![crate::cortical::action_identity::action_key(&rejected)]);
        session.local_evidence.push_str(
            "
[CRITIC_VETO] Use execute_command to run cargo test before patching.
",
        );

        let pivot = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "cargo test".into(),
            reasoning: "follow critic".into(),
            confidence: 0.9,
        };
        assert!(veto_mandated_pivot_ok(&pivot, &session));
        assert!(!veto_mandated_pivot_ok(&rejected, &session));
        assert!(!veto_pivot_strategy("patch_function:src/lib.rs:calc", &session)
            .starts_with("patch_function:"));
    }

    #[test]
    fn never_admits_mutation_under_read_only_contract() {
        let mut session = EpistemicSession::new("Read-only audit of src/lib.rs");
        session.contract.read_only = true;
        session.local_evidence.push_str(
            "
[CRITIC_VETO] Try write_file out.md
",
        );
        let write = AgentAction::WriteFile {
            _thought_process: None,
            path: "out.md".into(),
            content: "x".into(),
            reasoning: "bad".into(),
            confidence: 0.9,
        };
        assert!(!veto_mandated_pivot_ok(&write, &session));
    }
}

#[cfg(test)]
mod citation_recovery_tests {
    use super::{is_allowed_deliverable_target, is_citation_verify_recon_action};
    use crate::agent_protocol::AgentAction;
    use crate::cognition::epistemic_session::EpistemicSession;

    #[test]
    fn readonly_blocks_unlisted_deliverable_allows_declared() {
        let mut ro = EpistemicSession::new("Read-only audit of src/lib.rs");
        ro.contract.read_only = true;
        assert!(ro.contract.required_artifact_paths.is_empty());
        assert!(!is_allowed_deliverable_target(&ro, "notes.md"));
        let mut rep = EpistemicSession::new("Read src/lib.rs and write audit.md");
        rep.contract.read_only = true;
        assert!(is_allowed_deliverable_target(&rep, "audit.md"));
        assert!(!is_allowed_deliverable_target(&rep, "other.md"));
    }

    #[test]
    fn citation_verify_recon_tracks_write_feedback() {
        let mut s = EpistemicSession::new("Read src/lib.rs and write audit.md");
        let grep = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "grep -n fn src/lib.rs".into(),
            reasoning: "line".into(),
            confidence: 0.9,
        };
        let chunk = AgentAction::ReadFileChunk {
            _thought_process: None,
            path: "src/lib.rs".into(),
            start_line: 1,
            max_lines: 40,
            reasoning: "check".into(),
        };
        let mutating = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "cat << 'EOF' > audit.md".into(),
            reasoning: "bad".into(),
            confidence: 0.9,
        };
        let write = AgentAction::WriteFile {
            _thought_process: None,
            path: "audit.md".into(),
            content: "draft".into(),
            reasoning: "w".into(),
            confidence: 0.9,
        };
        assert!(!is_citation_verify_recon_action("write_file:audit.md", false, &s, &grep));
        s.local_evidence.push_str("\n[WRITE_TRUNCATION] bad\n");
        assert!(is_citation_verify_recon_action("write_file:audit.md", false, &s, &grep));
        assert!(is_citation_verify_recon_action("write_file:audit.md", false, &s, &chunk));
        assert!(!is_citation_verify_recon_action("write_file:audit.md", true, &s, &grep));
        assert!(!is_citation_verify_recon_action("read_file:src/lib.rs", false, &s, &grep));
        assert!(!is_citation_verify_recon_action("write_file:audit.md", false, &s, &mutating));
        assert!(!is_citation_verify_recon_action("write_file:audit.md", false, &s, &write));
        s.local_evidence.push_str("\n[WRITE_OK] audit.md\n");
        assert!(!is_citation_verify_recon_action("write_file:audit.md", false, &s, &grep));
    }
}

#[cfg(test)]
mod batch5_regression_tests {
    use crate::cortical_loop::preflight::strip_outer_markdown_fence;
    use crate::cortical_loop::write_gate::deliverable_truncation_flags;
    use super::veto_pivot_strategy;
    use crate::agent_protocol::AgentAction;
    use crate::cognition::epistemic_session::EpistemicSession;

    #[test]
    fn keeps_required_write_file_pinned_after_critic_veto_when_recon_complete() {
        let mut session = EpistemicSession::new("Read src/lib.rs and write audit.md");
        session.local_evidence.push_str("[READ_OK] src/lib.rs\nFULL FILE CONTENT:\nfn ok() {}\n");
        let rejected = AgentAction::WriteFile {
            _thought_process: None,
            path: "audit.md".into(),
            content: "Draft citing `ghost`".into(),
            reasoning: "draft".into(),
            confidence: 0.9,
        };
        session.last_critic_rejected_actions =
            Some(vec![crate::cortical::action_identity::action_key(&rejected)]);
        session.local_evidence.push_str(
            "\n[CRITIC_VETO] CONTENT CONSISTENCY GATE: report `audit.md` cites unverified symbol `ghost`.\n",
        );

        assert_eq!(veto_pivot_strategy("write_file:audit.md", &session), "write_file:audit.md");
    }

    #[test]
    fn strip_outer_markdown_fence_cleans_wrapper_and_preserves_body() {
        let raw = "markdown\n# Report\n\nSection body\n\nEND OF REPORT\n";
        assert_eq!(strip_outer_markdown_fence(raw), "# Report\n\nSection body\n\nEND OF REPORT\n");
        let normal = "# Heading\n\nBody line.\n";
        assert_eq!(strip_outer_markdown_fence(normal), normal);
    }

    #[test]
    fn mid_parenthetical_eg_cutoff_is_flagged_as_truncated() {
        let content = format!(
            "# Audit\n\n{}\n3.2 `merge_prose_deliverables` (line 210) adds write targets found in prose (e.g. ",
            "All required files were read in full and verified against source code. ".repeat(10),
        );
        let (fence, ending, tiny) = deliverable_truncation_flags(&content, true);
        assert!(!fence);
        assert!(ending, "expected `(e.g. ` cutoff to be flagged as truncated_ending");
        assert!(!tiny);
    }
}

#[cfg(test)]
mod auto_halt_symbol_tests {
    use crate::cortical_loop::preflight::{
        condense_pytest_output, unresolved_pytest_conformance_failure,
        unresolved_pytest_conformance_needs_inspection,
    };
    use super::auto_halt_report_aggregated;

    #[test]
    fn search_only_node_digest_reports_findings() {
        let ev = "[SEARCH_CODE_OK] Path: /r/src | Query: 'foo'\nNo code matches found in specified path.\n[PROPOSITION] Refuted: symbol 'foo' does not exist in '/r/src'\n";
        let r = auto_halt_report_aggregated(ev);
        assert!(r.contains("Query: 'foo'"), "{r}");
        assert!(r.contains("No code matches found"), "{r}");
        assert!(r.contains("Refuted"), "{r}");
        assert!(!r.contains("No physical command evidence"), "{r}");
        assert!(r.ends_with("END OF REPORT"), "{r}");
    }

    #[test]
    fn report_carries_backticked_symbols_and_terminator() {
        let ev = concat!(
            "[READ_OK] crates/runtime_core/src/completion_engine.rs\n",
            "FULL FILE CONTENT:\n",
            "pub struct ArtifactSpec { pub path: String, pub reason: String }\n",
            "pub fn evaluate(contract: &SubgoalContract) -> bool { true }\n",
            "fn infer_contract_raw(node_id: &str) -> SubgoalContract { todo!() }\n",
            "[CMD_OK] Command: grep -n fn completion_engine.rs\n",
            "Status: exit status: 0\n",
            "STDOUT:\n",
            "1843:pub fn evaluate\n",
        );
        let r = auto_halt_report_aggregated(ev);
        assert!(r.contains('`'), "report must contain backticked symbols");
        assert!(
            r.contains("ArtifactSpec") || r.contains("evaluate"),
            "report must cite symbols from evidence"
        );
        assert!(r.ends_with("END OF REPORT"), "report must end with terminator");
    }

    #[test]
    fn report_with_no_read_evidence_has_no_symbols() {
        let ev = "[CMD_OK] Command: echo hi\nStatus: exit status: 0\nSTDOUT:\nhi\n";
        let r = auto_halt_report_aggregated(ev);
        assert!(!r.contains("Key symbols"), "no reads = no symbols section");
    }

    #[test]
    fn pytest_output_condenser_keeps_top_import_errors_and_summary() {
        let mut raw = String::from("ERROR collecting tests/test_vision_unit.py\nImportError: cannot import name 'VisionSelfAttention'\n");
        raw.push_str(&("tensor([[1.0, 2.0]])\n".repeat(400)));
        raw.push_str("1 failed, 20 passed in 1.2s\n");
        let condensed = condense_pytest_output(&raw, 1200);
        assert!(condensed.contains("ImportError: cannot import name 'VisionSelfAttention'"));
        assert!(condensed.contains("1 failed, 20 passed"));
    }

    #[test]
    fn pytest_conformance_requires_inspection_before_edit_then_clears_after_read() {
        let ev_fail =
            "[WRITE_CONFORMANCE_FAILED] The file was written: pytest check failed: ImportError\n";
        assert!(unresolved_pytest_conformance_needs_inspection(ev_fail));
        let ev_after_read = format!("{}[READ_OK] pkg/__init__.py\n", ev_fail);
        assert!(!unresolved_pytest_conformance_needs_inspection(&ev_after_read));
    }

    #[test]
    fn pytest_conformance_failure_stays_unresolved_across_reads_until_repair_edit() {
        let ev_fail = "[WRITE_OK] tests/test_vision_unit.py\n[WRITE_CONFORMANCE_FAILED] The file was written: pytest check failed: AssertionError\n";
        assert!(unresolved_pytest_conformance_failure(ev_fail));
        let ev_after_read = format!("{}[READ_OK] tests/test_vision_unit.py\n", ev_fail);
        assert!(unresolved_pytest_conformance_failure(&ev_after_read));
        let ev_after_patch =
            format!("{}[REPLACE_LINES_OK] tests/test_vision_unit.py\n", ev_after_read);
        assert!(!unresolved_pytest_conformance_failure(&ev_after_patch));
    }

    #[test]
    fn halt_reasoning_only_critic_veto_does_not_trigger_artifact_rewrite() {
        let ev = "[READ_OK] a.rs\n[WRITE_OK] mission_01_completion_audit.md\n[CRITIC_VETO] The proposed action is a halt. The halt reasoning does not cite specific evidence proving completion conditions.\n";
        assert!(super::critic_vetoed_halt_reasoning_only(ev));
        assert!(!super::artifact_vetoed_after_last_write(ev));
    }
}

#[cfg(test)]
mod breaker_fix_tests {
    use super::{critic_vetoed_halt_reasoning_only, strategy_violation_count};

    #[test]
    fn backticked_halt_veto_is_halt_reasoning_only() {
        let ev = "[WRITE_OK] t.py\n[DIFF_PATCH_OK] t.py\n[CRITIC_VETO] The proposed action is a `halt` with reasoning about three test failures. However, the mission requires documentation.\n";
        assert!(critic_vetoed_halt_reasoning_only(ev));
    }

    #[test]
    fn violation_count_ignores_read_bodies() {
        let ev = "[READ_OK] a.rs\nFULL FILE CONTENT:\nlet x = 1;\n[CMD_OK] Command: x\n[STRATEGY_VIOLATION] Selected strategy `a` produced an incompatible action.\n";
        assert_eq!(strategy_violation_count(ev), 1);
    }
}

#[cfg(test)]
mod verify_read_and_barrier_tests {
    use super::{
        artifact_vetoed_after_last_write, critic_vetoed_halt_reasoning_only,
        is_locked_artifact_verify_read, veto_pivot_strategy,
    };

    #[test]
    fn halt_verification_barrier_does_not_force_artifact_rewrite() {
        let ev = concat!(
            "[WRITE_OK] audit_report.md\n",
            "[READ_OK] audit_report.md\n",
            "[CRITIC_VETO] HALT blocked by verification barrier: ",
            "The proposal is valid.\n"
        );
        assert!(critic_vetoed_halt_reasoning_only(ev));
        assert!(!artifact_vetoed_after_last_write(ev));
        let reject_ev = concat!(
            "[WRITE_OK] audit_report.md\n",
            "[CRITIC_VETO] HALT blocked by verification barrier: ",
            "incomplete report missing section 4.\n"
        );
        assert!(!critic_vetoed_halt_reasoning_only(reject_ev));
        assert!(artifact_vetoed_after_last_write(reject_ev));
    }

    #[test]
    fn locked_verify_read_survives_prior_critic_veto() {
        let mut session = crate::cognition::epistemic_session::EpistemicSession::new(
            "Write report to audit_report.md\nWRITE_OK: audit_report.md",
        );
        session.last_critic_rejected_actions = Some(vec!["halt".to_string()]);
        session
            .local_evidence
            .push_str("[WRITE_OK] audit_report.md\n[VERIFY_READ_PENDING] audit_report.md\n");
        assert!(is_locked_artifact_verify_read("read_file:audit_report.md", &session));
        assert_eq!(
            veto_pivot_strategy("read_file:audit_report.md", &session),
            "read_file:audit_report.md"
        );
        session.local_evidence.push_str("[READ_OK] audit_report.md\n");
        assert!(!is_locked_artifact_verify_read("read_file:audit_report.md", &session));
    }
}

#[cfg(test)]
mod rewrite_episode_tests {
    use super::artifact_rewrite_available;

    #[test]
    fn duplicate_write_ok_echoes_count_as_one_attempt() {
        let ev = concat!(
            "[WRITE_OK] m.md\n[WRITE_ACCEPTED] m.md\n[WRITE_OK] m.md\n",
            "[HALT_REJECTED] bad 1\n",
            "[WRITE_OK] m.md\n[WRITE_ACCEPTED] m.md\n[WRITE_OK] m.md\n",
            "[HALT_REJECTED] bad 2\n",
        );
        assert!(artifact_rewrite_available(ev, "m.md"));
        let ev3 = format!("{}[WRITE_OK] m.md\n[HALT_REJECTED] bad 3\n", ev);
        assert!(!artifact_rewrite_available(&ev3, "m.md"));
    }
}

#[cfg(test)]
mod summary_mismatch_tests {
    use super::*;
    #[test]
    fn summary_mismatch_counts_as_artifact_veto() {
        let ev = "[WRITE_OK] r.md\n[HALT_REJECTED_SUMMARY_MISMATCH] Deterministic artifact verifier failed: x.\n";
        assert!(artifact_vetoed_after_last_write(ev));
        assert!(artifact_rewrite_available(ev, "r.md"));
        let ev2 = format!("{ev}[WRITE_OK] r.md\n");
        assert!(!artifact_vetoed_after_last_write(&ev2));
    }

    #[test]
    fn halt_text_only_summary_mismatch_preserves_artifact_and_allows_halt() {
        let ev = "[WRITE_OK] b4.md\n[READ_OK] b4.md\n[HALT_REJECTED_SUMMARY_MISMATCH] HALT text mismatch: quoted signature foo not found. Rewrite the HALT text only to match READ_OK evidence. Do not modify or rewrite files.\n";
        assert!(!artifact_vetoed_after_last_write(ev));
        assert!(!halt_rejected_since_last_write(ev));
    }
}

#[cfg(test)]
mod ledger_differential_tests {
    use super::*;

    fn critic_vetoed_halt_reasoning_only_legacy(evidence: &str) -> bool {
        let cleaned = strip_read_bodies_for_markers(evidence);
        let last_write =
            ["[WRITE_OK]", "[PATCH_FUNCTION_OK]", "[DIFF_PATCH_OK]", "[REPLACE_LINES_OK]"]
                .iter()
                .filter_map(|m| cleaned.rfind(m))
                .max();
        let Some(w) = last_write else {
            return false;
        };
        let Some(v) = cleaned.rfind("[CRITIC_VETO]") else {
            return false;
        };
        if v <= w {
            return false;
        }
        let veto_line =
            cleaned[v..].lines().next().unwrap_or("").to_ascii_lowercase().replace('`', "");
        let targets_halt = veto_line.contains("proposed action is a halt")
            || veto_line.contains("proposed halt is vetoed")
            || veto_line.contains("halt reasoning")
            || veto_line.contains("proposal is a halt")
            || veto_line.contains("halt blocked by verification barrier");
        let non_halt_action = veto_line.contains("write_file")
            || veto_line.contains("diff_patch")
            || veto_line.contains("replace_lines");
        let rejects_artifact_or_requests_edit = (!targets_halt && non_halt_action)
            || veto_line.contains("missing section")
            || veto_line.contains("incomplete report")
            || veto_line.contains("content consistency gate")
            || veto_line.contains("path grounding check")
            || veto_line.contains("semantic report support");
        targets_halt && !rejects_artifact_or_requests_edit
    }

    fn artifact_vetoed_after_last_write_legacy(evidence: &str) -> bool {
        if critic_vetoed_halt_reasoning_only_legacy(evidence) {
            return false;
        }
        let cleaned = strip_read_bodies_for_markers(evidence);
        let last_write =
            ["[WRITE_OK]", "[DIFF_PATCH_OK]", "[REPLACE_LINES_OK]", "[PATCH_FUNCTION_OK]"]
                .iter()
                .filter_map(|m| cleaned.rfind(m))
                .max();
        let last_reject = ["[CRITIC_VETO]", "[HALT_REJECTED]", "[HALT_REJECTED_SUMMARY_MISMATCH]"]
            .iter()
            .filter_map(|m| cleaned.rfind(m))
            .max();
        match (last_write, last_reject) {
            (Some(w), Some(r)) => r > w,
            _ => false,
        }
    }

    fn artifact_rewrite_available_legacy(evidence: &str, target: &str) -> bool {
        if target.is_empty() {
            return false;
        }
        let mut writes = 0usize;
        let mut awaiting = true;
        for l in strip_read_bodies_for_markers(evidence).lines() {
            let t = l.trim_start();
            if t.starts_with("[CRITIC_VETO]")
                || t.starts_with("[HALT_REJECTED")
                || t.starts_with("[WRITE_CONFORMANCE_FAILED]")
            {
                awaiting = true;
            } else if t.starts_with("[WRITE_OK]") && t.contains(target) && awaiting {
                writes += 1;
                awaiting = false;
            }
        }
        writes < 3
    }

    #[test]
    fn artifact_vetoed_and_halt_only_match_legacy_across_edge_cases() {
        let cases = [
            "",
            "[WRITE_OK] r.md\n",
            "[WRITE_OK] r.md\n[CRITIC_VETO] missing section\n",
            "[WRITE_OK] r.md\n[CRITIC_VETO] Proposed action is a HALT; halt reasoning insufficient\n",
            "[WRITE_OK] r.md\n[HALT_REJECTED] bad\n[CRITIC_VETO] Proposed action is a HALT; halt reasoning insufficient\n",
            "[WRITE_OK] r.md\n[HALT_REJECTED] Mission verification failed\n",
            "[WRITE_OK] r.md\n[HALT_REJECTED_SUMMARY_MISMATCH] summary diverges\n",
            "[WRITE_OK] r.md\n[HALT_REJECTED_REPORT] thin findings\n",
            "[WRITE_OK] r.md\n[HALT_REJECTED_SYMBOLS] missing symbol\n",
            "[WRITE_OK] r.md\n[HALT_REJECTED_VERIFY_READ] read back\n",
            "[WRITE_OK] r.md\n[CRITIC_VETO] bad\n[WRITE_OK] r.md\n",
            "[READ_OK] x.rs\nFULL FILE CONTENT:\n[CRITIC_VETO] inside file\n[WRITE_OK] r.md\n",
            "[ATOMIC_PATCH_OK] Successfully patched 2 files: [\"a.rs\", \"b.rs\"]\n[HALT_REJECTED] fail\n",
            "[PATCH_IDEMPOTENT_OK] a.rs:f\n[HALT_REJECTED] fail\n",
            "[WRITE_NOOP] r.md -- content identical to existing file\n[CRITIC_VETO] bad\n",
            "[DIFF_PATCH_OK] Applied changes to a.rs\n[HALT_REJECTED] fail\n",
            "[REPLACE_LINES_OK] Replaced lines 1-3 in a.rs\n[CRITIC_VETO] bad\n",
            "[PATCH_FUNCTION_OK] a.rs:f\n[HALT_REJECTED_SUMMARY_MISMATCH] mismatch\n",
        ];
        for ev in cases {
            assert_eq!(
                critic_vetoed_halt_reasoning_only(ev),
                critic_vetoed_halt_reasoning_only_legacy(ev),
                "halt_only mismatch on:\n{ev}"
            );
            assert_eq!(
                artifact_vetoed_after_last_write(ev),
                artifact_vetoed_after_last_write_legacy(ev),
                "artifact_vetoed mismatch on:\n{ev}"
            );
        }
    }

    #[test]
    fn diff_patch_after_read_now_recognized_by_recovery_gates() {
        let ev = "[READ_OK] a.rs\nFULL FILE CONTENT:\nfn x(){}\n[DIFF_PATCH_OK] Applied changes to a.rs\n[HALT_REJECTED] fail\n";
        assert!(artifact_vetoed_after_last_write(ev));
        assert!(artifact_vetoed_after_last_write_legacy(ev));
    }

    #[test]
    fn artifact_rewrite_available_matches_legacy_on_paths_and_rejections() {
        let cases = [
            ("", "r.md"),
            ("[WRITE_OK] r.md\n", ""),
            ("[WRITE_OK] r.md\n[CRITIC_VETO] x\n[WRITE_OK] r.md\n[HALT_REJECTED] y\n[WRITE_OK] r.md\n", "r.md"),
            ("[WRITE_OK] r.md\n[WRITE_OK] r.md\n[WRITE_OK] r.md\n", "r.md"),
            ("[WRITE_OK] r.md\n[WRITE_CONFORMANCE_FAILED] x\n[WRITE_OK] r.md\n[CRITIC_VETO] y\n[WRITE_OK] r.md\n", "r.md"),
            ("[WRITE_OK] r.md\n[HALT_REJECTED_REPORT] x\n[WRITE_OK] r.md\n[HALT_REJECTED_SYMBOLS] y\n[WRITE_OK] r.md\n", "r.md"),
            ("[WRITE_OK] /root/AthenaFusionX/r.md\n[CRITIC_VETO] x\n[WRITE_OK] ./r.md\n[HALT_REJECTED] y\n[WRITE_OK] r.md\n", "r.md"),
            ("[WRITE_OK] Successfully synthesized and wrote report to r.md\n[CRITIC_VETO] x\n[WRITE_OK] r.md\n[CRITIC_VETO] y\n[WRITE_OK] r.md\n", "r.md"),
            ("[PATCH_IDEMPOTENT_OK] r.md:f\n[CRITIC_VETO] x\n[PATCH_IDEMPOTENT_OK] r.md:f\n[CRITIC_VETO] y\n[PATCH_IDEMPOTENT_OK] r.md:f\n", "r.md"),
        ];
        for (ev, target) in cases {
            assert_eq!(
                artifact_rewrite_available(ev, target),
                artifact_rewrite_available_legacy(ev, target),
                "rewrite mismatch on target={target:?}, ev:\n{ev}"
            );
        }
    }

    #[test]
    fn artifact_rewrite_available_fixes_unsafe_substring_path_match() {
        let ev = "[WRITE_OK] final_report.md\n[CRITIC_VETO] x\n[WRITE_OK] final_report.md\n[CRITIC_VETO] y\n[WRITE_OK] final_report.md\n";
        assert!(artifact_rewrite_available(ev, "report.md"));
        assert!(!artifact_rewrite_available_legacy(ev, "report.md"));
    }
}
