use super::audit::*;
use super::criteria_filter::*;
use super::patch_criteria::*;
use super::workspace_paths::*;
use crate::orchestrator_v2::task_graph::TaskGraph;

mod audit_rewrite_tests {
    use super::*;
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn node_with(criteria: &[&str]) -> TaskNode {
        TaskNode {
            id: "t".to_string(),
            deps: vec![],
            required_agent: "CodeAnalyzer".to_string(),
            status: TaskStatus::Pending,
            objective: "test".to_string(),
            success_criteria: criteria.iter().map(|s| s.to_string()).collect(),
            execution_state: TaskExecutionState::default(),
            output_evidence: None,
            priority: 1,
        }
    }

    fn graph_with(criteria: &[&str]) -> TaskGraph {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert("t".to_string(), node_with(criteria));
        g
    }

    // ---- intent detection ---------------------------------------------

    #[test]
    fn audit_word_triggers_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase for stubs.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CHECKED_OK:bins:todo!".to_string()]);
    }

    #[test]
    fn survey_and_inventory_also_trigger() {
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!"]);
        apply_audit_search_rewrite(&mut g, "Survey the crates for unused code.");
        assert!(g.nodes["t"].success_criteria[0].starts_with("SEARCH_CHECKED_OK:"));
    }

    #[test]
    fn verify_triggers_rewrite_when_not_mutating_source() {
        let mut g =
            graph_with(&["SEARCH_CODE_OK:crates/runtime_core/src/mirror_bridge.rs:MirrorBridge"]);
        apply_audit_search_rewrite(&mut g, "Verify Mirror bridge delegation behavior.");
        assert!(g.nodes["t"].success_criteria[0].starts_with("SEARCH_CHECKED_OK:"));
    }

    #[test]
    fn report_alone_does_not_trigger_rewrite() {
        // "Write a report about X" is NOT an audit if the search is
        // expected to produce the report's content.
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Write a report about the foo module.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    #[test]
    fn analysis_alone_does_not_trigger_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Analyze the foo module and produce a summary.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    #[test]
    fn non_audit_find_keeps_strict() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Find all callers of foo.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    // ---- must-find override --------------------------------------------

    #[test]
    fn must_find_overrides_audit_intent() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:deprecated_fn"]);
        apply_audit_search_rewrite(&mut g, "Audit the code to locate every deprecated_fn usage.");
        assert_eq!(
            g.nodes["t"].success_criteria,
            vec!["SEARCH_CODE_OK:crates:deprecated_fn".to_string()]
        );
    }

    #[test]
    fn find_all_overrides_audit_intent() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Audit for foo, then find all usages of bar.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    // ---- mutation gate -------------------------------------------------

    #[test]
    fn patch_like_criteria_gate_the_rewrite() {
        let mut g =
            graph_with(&["SEARCH_CODE_OK:crates:todo!", "PATCH_FUNCTION_OK:crates/foo.rs:bar"]);
        apply_audit_search_rewrite(&mut g, "Audit and fix all stubs.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "PATCH_FUNCTION_OK must gate the rewrite"
        );
    }

    #[test]
    fn diff_patch_gates_the_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:todo!", "DIFF_PATCH_OK:crates/foo.rs"]);
        apply_audit_search_rewrite(&mut g, "Audit and fix stubs.");
        assert!(g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn replace_lines_gates_the_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:todo!", "REPLACE_LINES_OK:crates/foo.rs"]);
        apply_audit_search_rewrite(&mut g, "Audit and fix stubs.");
        assert!(g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn write_rs_path_gates_the_rewrite() {
        let mut g = graph_with(&[
            "SEARCH_CODE_OK:crates:todo!",
            "WRITE_OK:crates/runtime_core/src/new_file.rs",
        ]);
        apply_audit_search_rewrite(&mut g, "Audit and create the new source file.");
        assert!(g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn write_report_does_not_gate_the_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!", "WRITE_OK:full_system_audit.md"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase and write a report.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CHECKED_OK:")),
            "report write must NOT gate the audit rewrite"
        );
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c == "WRITE_OK:full_system_audit.md"),
            "the report write criterion itself must be preserved"
        );
    }

    #[test]
    fn no_search_criteria_is_noop() {
        let mut g = graph_with(&["READ_OK:foo.rs"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["READ_OK:foo.rs".to_string()]);
    }

    // ---- report deliverable criterion ----------------------------------

    const INLINE_AUDIT: &str =
        "READ-ONLY audit. Do not modify files. Return the final report in the response.";

    #[test]
    fn inline_report_audit_gets_analysis_ok_on_search_only_node() {
        let mut g = graph_with(&["SEARCH_CHECKED_OK:bins/:main", "SEARCH_CHECKED_OK:apps/:main"]);
        apply_report_deliverable_criterion(&mut g, INLINE_AUDIT);
        assert_eq!(g.nodes["t"].success_criteria.last().unwrap(), "ANALYSIS_OK");
        assert_eq!(g.nodes["t"].success_criteria.len(), 3);
    }

    #[test]
    fn report_criterion_is_not_duplicated() {
        let mut g = graph_with(&["READ_OK:a.rs", "ANALYSIS_OK"]);
        apply_report_deliverable_criterion(&mut g, INLINE_AUDIT);
        assert_eq!(g.nodes["t"].success_criteria, vec!["READ_OK:a.rs", "ANALYSIS_OK"]);
    }

    #[test]
    fn report_criterion_skips_write_and_command_nodes_and_plain_directives() {
        let mut w = graph_with(&["READ_OK:a.rs", "WRITE_OK:r.md"]);
        apply_report_deliverable_criterion(&mut w, INLINE_AUDIT);
        assert!(!w.nodes["t"].success_criteria.iter().any(|c| c == "ANALYSIS_OK"));

        let mut c = graph_with(&["CMD_OK"]);
        apply_report_deliverable_criterion(&mut c, INLINE_AUDIT);
        assert_eq!(c.nodes["t"].success_criteria, vec!["CMD_OK"]);

        let mut p = graph_with(&["READ_OK:a.rs"]);
        apply_report_deliverable_criterion(&mut p, "Read a.rs and summarize it.");
        assert_eq!(p.nodes["t"].success_criteria, vec!["READ_OK:a.rs"]);
    }

    #[test]
    fn report_criterion_goes_on_the_sink_node_only() {
        let mut g = graph_with(&["READ_OK:a.rs"]);
        let mut second = node_with(&["READ_OK:b.rs"]);
        second.id = "u".to_string();
        second.deps = vec!["t".to_string()];
        g.nodes.insert("u".to_string(), second);
        apply_report_deliverable_criterion(&mut g, INLINE_AUDIT);
        assert_eq!(g.nodes["t"].success_criteria, vec!["READ_OK:a.rs"]);
        assert_eq!(g.nodes["u"].success_criteria.last().unwrap(), "ANALYSIS_OK");
    }

    #[test]
    fn return_a_report_directive_triggers_inline_criterion() {
        assert!(directive_delivers_report_inline(
            "Return a structured audit report containing: 1. Executive summary. 2. Findings."
        ));
    }

    #[test]
    fn deliver_a_report_directive_triggers_inline_criterion() {
        assert!(directive_delivers_report_inline(
            "Deliver a comprehensive findings report in the final response."
        ));
    }

    #[test]
    fn write_report_to_disk_does_not_trigger_inline() {
        assert!(!directive_delivers_report_inline(
            "Write a report to disk at /tmp/audit_report.md."
        ));
        assert!(!directive_delivers_report_inline("Produce a report file named audit.json."));
    }

    #[test]
    fn return_a_report_to_a_file_does_not_trigger_inline() {
        assert!(!directive_delivers_report_inline("Return a report to the file audit_report.md."));
    }

    // ---- structural guard (call-site presence only, NOT routing) -------

    /// Guards against accidental removal of the call site. This is a
    /// source-presence check, not a routing proof -- the behavioral
    /// coverage of `apply_audit_search_rewrite` is provided by the tests
    /// above; the integration of the wrapper into `generate_plan` is
    /// covered by the `.map(...)` presence check just below.
    #[test]
    fn both_rewrites_have_call_sites() {
        let source = include_str!("../mod.rs");
        assert!(
            source.contains("apply_read_only_search_rewrite(&mut graph, directive);"),
            "apply_read_only_search_rewrite must have a call site"
        );
        assert!(
            source.contains("apply_audit_search_rewrite(&mut graph, directive);"),
            "apply_audit_search_rewrite must have a call site"
        );
    }

    /// Guards the plumbing: the outer `match text_res { ... }` in
    /// `generate_plan` must wrap into `.map(|mut graph| { ... })`. This
    /// is a source-shape check; it does not prove execution order, but a
    /// refactor that removes the wrapper will break this test.
    #[test]
    fn generate_plan_wraps_result_through_rewrite_map() {
        let source = include_str!("../mod.rs");
        assert!(
            source.contains(".map(|graph| Self::normalize_generated_graph(graph, directive))"),
            "generate_plan must wrap its result through normalize_generated_graph"
        );
    }

    // ---- read-only rewrite regression coverage -------------------------

    fn two_node_graph_with_source_mutation() -> TaskGraph {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "a".to_string(),
            TaskNode {
                id: "a".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: "search".to_string(),
                success_criteria: vec!["SEARCH_CODE_OK:crates:deprecated_fn".to_string()],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );
        g.nodes.insert(
            "b".to_string(),
            TaskNode {
                id: "b".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: "patch".to_string(),
                success_criteria: vec!["PATCH_FUNCTION_OK:crates/foo.rs:fix".to_string()],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 2,
            },
        );
        g
    }

    #[test]
    fn read_only_plus_must_find_keeps_strict() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:deprecated_fn"]);
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Find all usages of deprecated_fn.");
        assert_eq!(
            g.nodes["t"].success_criteria,
            vec!["SEARCH_CODE_OK:crates:deprecated_fn".to_string()],
            "read-only + must-find must keep strict"
        );
    }

    #[test]
    fn read_only_plus_source_mutation_elsewhere_keeps_strict() {
        let mut g = two_node_graph_with_source_mutation();
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Do not modify any files.");
        assert!(
            g.nodes["a"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "graph-wide mutation guard must leave node A strict"
        );
    }

    #[test]
    fn read_only_plus_report_artifact_keeps_strict() {
        // READ-ONLY contract: any WRITE_OK: criterion -- including a
        // report artifact -- is a prompt violation. The read-only rewrite
        // must not weaken a search in a malformed graph; the audit
        // helper (which does allow report writes) is the one that
        // distinguishes .md from .rs.
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!", "WRITE_OK:audit_report.md"]);
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Do not modify any files.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "READ-ONLY must keep strict when any WRITE_OK: is present"
        );
    }

    #[test]
    fn read_only_ordinary_inspection_rewrites_to_checked() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:todo!"]);
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Do not modify any files.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CHECKED_OK:")),
            "read-only ordinary inspection must rewrite to checked"
        );
    }

    #[test]
    fn audit_mission_plus_report_artifact_rewrites_to_checked() {
        // Audit policy: report writes do NOT gate the audit rewrite.
        // This is the mirror of read_only_plus_report_artifact_keeps_strict
        // and demonstrates that the two policies are intentionally distinct.
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!", "WRITE_OK:full_system_audit.md"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase and write a report.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CHECKED_OK:")),
            "audit + report write must rewrite to checked"
        );
    }

    #[test]
    fn combined_wrapper_preserves_strict_for_source_mutation_graph() {
        let mut g = two_node_graph_with_source_mutation();
        let directive = "READ-ONLY. Audit the crates.";
        apply_read_only_search_rewrite(&mut g, directive);
        apply_audit_search_rewrite(&mut g, directive);
        assert!(
            g.nodes["a"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "combined wrapper must preserve strict when graph has source mutation"
        );
    }
}

#[cfg(test)]
mod audit_recon_floor_tests {
    use super::named_workspace_files;

    // cargo test runs with cwd = crates/runtime_core, which has a small Cargo.toml.
    #[test]
    fn names_existing_small_files_only() {
        let d = "Audit the repo: inspect Cargo.toml, write system_audit_report.md, find *.bak* files, see /etc/passwd and nope_missing.toml.";
        assert_eq!(named_workspace_files(d), vec!["Cargo.toml".to_string()]);
    }

    #[test]
    fn skips_reports_logs_locks_and_traversal() {
        let d = "Read report.md daemon.log Cargo.lock ../Cargo.toml .venv/bin/activate and e.g. nothing.";
        assert!(named_workspace_files(d).is_empty());
    }

    #[test]
    fn deduplicates_repeated_mentions() {
        let d = "Audit: Cargo.toml, then Cargo.toml again (Cargo.toml).";
        assert_eq!(named_workspace_files(d), vec!["Cargo.toml".to_string()]);
    }

    #[test]
    fn floor_merges_missing_named_files_even_when_one_read_exists() {
        use super::apply_audit_recon_floor;
        use crate::orchestrator_v2::task_graph::{TaskGraph, TaskNode};
        use std::collections::HashMap;

        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: Vec::new(),
                required_agent: "research".to_string(),
                status: crate::orchestrator_v2::task_graph::TaskStatus::Pending,
                objective: "Audit files and write report".to_string(),
                success_criteria: vec![
                    "READ_OK: src/lib.rs".to_string(),
                    "WRITE_OK: audit_report.md".to_string(),
                ],
                execution_state: Default::default(),
                output_evidence: None,
                priority: 0,
            },
        );
        let mut graph = TaskGraph { nodes };
        let d = "Audit codebase: read src/lib.rs and Cargo.toml and write audit_report.md.";
        apply_audit_recon_floor(&mut graph, d);
        let sc = &graph.nodes["task_1"].success_criteria;
        assert!(sc.iter().any(|c| c.contains("Cargo.toml")), "missing Cargo.toml in {:?}", sc);
        assert_eq!(
            sc.iter().filter(|c| c.contains("src/lib.rs")).count(),
            1,
            "src/lib.rs should not be duplicated in {:?}",
            sc
        );
    }
}

#[cfg(test)]
mod noun_filter_tests {
    use super::checked_term_is_concrete;

    #[test]
    fn concrete_identifiers_pass() {
        assert!(checked_term_is_concrete("unimplemented!"));
        assert!(checked_term_is_concrete("tokio::spawn"));
        assert!(checked_term_is_concrete("Cargo.toml"));
        assert!(checked_term_is_concrete("crates/runtime_core/src"));
        assert!(checked_term_is_concrete("sanitize_in"));
        assert!(checked_term_is_concrete("SCREAMING_SNAKE"));
    }

    #[test]
    fn abstract_nouns_rejected() {
        assert!(!checked_term_is_concrete("worker"));
        assert!(!checked_term_is_concrete("reliability"));
        assert!(!checked_term_is_concrete("verify"));
        assert!(!checked_term_is_concrete("security"));
        assert!(!checked_term_is_concrete("robustness"));
    }

    #[test]
    fn multi_word_abstract_phrase_rejected() {
        assert!(!checked_term_is_concrete("verify complete"));
    }

    #[test]
    fn path_scoped_abstract_noun_is_rejected() {
        assert!(!checked_term_is_concrete("crates/runtime_core/src:worker"));
        assert!(!checked_term_is_concrete("bins/ide_backend:reliability"));
    }

    #[test]
    fn path_scoped_concrete_term_passes() {
        assert!(checked_term_is_concrete("crates/runtime_core/src:unimplemented!"));
        assert!(checked_term_is_concrete("crates/runtime_core/src:sanitize_in"));
    }

    #[test]
    fn empty_rejected() {
        assert!(!checked_term_is_concrete(""));
        assert!(!checked_term_is_concrete("  "));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:"));
    }

    #[test]
    fn globs_and_trailing_slash_dirs_rejected() {
        assert!(!checked_term_is_concrete(".:mission_*.md"));
        assert!(!checked_term_is_concrete("mission_*.md"));
        assert!(!checked_term_is_concrete(".:test_evidence/"));
        assert!(!checked_term_is_concrete("foo?bar"));
    }

    #[test]
    fn prose_topic_phrases_rejected_and_code_phrases_accepted() {
        assert!(!checked_term_is_concrete("crates/runtime_core/src:mission-status reporting"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:planner output validation"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:critic verification"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:prompt/contract parsing"));
        assert!(checked_term_is_concrete("crates/runtime_core/src:fn verify_contract"));
        assert!(checked_term_is_concrete("END OF REPORT"));
    }
}

#[cfg(test)]
mod p1b_abstract_checked_tests {
    use super::*;

    #[test]
    fn predicate_rejects_abstract_and_accepts_identifiers() {
        assert!(!checked_term_is_concrete("reliability"));
        assert!(!checked_term_is_concrete("verify complete"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:worker"));
        assert!(checked_term_is_concrete("crates/runtime_core/src:unimplemented!"));
        assert!(checked_term_is_concrete("deprecated_fn"));
    }

    #[test]
    fn abstract_checked_criterion_is_dropped_when_others_remain() {
        let mut v = vec![
            "SEARCH_CHECKED_OK:crates/runtime_core/src:worker".to_string(),
            "SEARCH_CHECKED_OK:crates/runtime_core/src:unimplemented!".to_string(),
            "ANALYSIS_OK".to_string(),
        ];
        filter_abstract_checked(&mut v);
        assert_eq!(v.len(), 2);
        assert!(v.iter().all(|c| !c.ends_with(":worker")));
    }

    #[test]
    fn last_criterion_is_never_dropped() {
        let mut v = vec!["SEARCH_CHECKED_OK:reliability".to_string()];
        filter_abstract_checked(&mut v);
        assert_eq!(v.len(), 1);
    }

    #[test]
    fn search_code_criteria_are_untouched() {
        let mut v = vec![
            "SEARCH_CODE_OK:crates:worker".to_string(),
            "SEARCH_CHECKED_OK:crates:todo!".to_string(),
        ];
        filter_abstract_checked(&mut v);
        assert_eq!(v.len(), 2);
    }
}

#[cfg(test)]
mod normalize_patch_tests {
    use super::normalize_patch_criterion as n;

    #[test]
    fn config_key_becomes_diff_patch() {
        assert_eq!(
            n("PATCH_FUNCTION_OK:tmp/a4/config.toml:retries"),
            "DIFF_PATCH_OK:tmp/a4/config.toml"
        );
        assert_eq!(
            n("PATCH_FUNCTION_OK:tmp/a4/config.json:retries"),
            "DIFF_PATCH_OK:tmp/a4/config.json"
        );
    }
    #[test]
    fn real_functions_unchanged() {
        assert_eq!(n("PATCH_FUNCTION_OK:crates/foo.rs:bar"), "PATCH_FUNCTION_OK:crates/foo.rs:bar");
        assert_eq!(n("DIFF_PATCH_OK:a.toml"), "DIFF_PATCH_OK:a.toml");
    }
    #[test]
    fn missing_target_patch_becomes_write_ok_unless_created_upstream() {
        use super::{apply_patch_criterion_normalization, TaskGraph};
        use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskNode, TaskStatus};
        use std::collections::HashMap;
        let mk = |id: &str, deps: Vec<&str>, sc: Vec<&str>| TaskNode {
            id: id.to_string(),
            deps: deps.into_iter().map(str::to_string).collect(),
            required_agent: "CodeAnalyzer".to_string(),
            status: TaskStatus::Pending,
            objective: "work".to_string(),
            success_criteria: sc.into_iter().map(str::to_string).collect(),
            execution_state: TaskExecutionState::default(),
            output_evidence: None,
            priority: 1,
        };
        let mut nodes = HashMap::new();
        nodes.insert(
            "t1".to_string(),
            mk(
                "t1",
                vec![],
                vec![
                    "WRITE_OK:__absent_dir__/new.rs",
                    "DIFF_PATCH_OK:__absent_dir__/new.rs",
                    "PATCH_FUNCTION_OK:__absent_dir__/other.py:run",
                    "DIFF_PATCH_OK:Cargo.toml",
                ],
            ),
        );
        nodes.insert(
            "t2".to_string(),
            mk("t2", vec!["t1"], vec!["DIFF_PATCH_OK:__absent_dir__/new.rs"]),
        );
        let mut g = TaskGraph { nodes };
        apply_patch_criterion_normalization(&mut g, "Create files.");
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "WRITE_OK:__absent_dir__/new.rs",
                "WRITE_OK:__absent_dir__/other.py",
                "DIFF_PATCH_OK:Cargo.toml",
            ]
        );
        assert_eq!(g.nodes["t2"].success_criteria, vec!["DIFF_PATCH_OK:__absent_dir__/new.rs"]);
    }
}

#[cfg(test)]
mod planner_hygiene_tests {
    use super::{
        drop_placeholder_search_criteria, normalize_module_dir_read_criteria_with, TaskGraph,
    };
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn mk(sc: Vec<&str>) -> TaskGraph {
        let mut nodes = HashMap::new();
        nodes.insert(
            "t1".to_string(),
            TaskNode {
                id: "t1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: "audit".to_string(),
                success_criteria: sc.into_iter().map(str::to_string).collect(),
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );
        TaskGraph { nodes }
    }

    #[test]
    fn module_dir_read_criterion_expands_to_module_source_files_without_duplication() {
        let mut g = mk(vec![
            "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner.rs",
            "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/mod.rs",
            "READ_FULL_OK:crates/runtime_core/src/outcome_verifier.rs",
        ]);
        normalize_module_dir_read_criteria_with(
            &mut g,
            |p| {
                p == "crates/runtime_core/src/orchestrator_v2/planner/mod.rs"
                    || p == "crates/runtime_core/src/outcome_verifier.rs"
            },
            |stem| {
                if stem == "crates/runtime_core/src/orchestrator_v2/planner" {
                    vec![
                        "crates/runtime_core/src/orchestrator_v2/planner/mod.rs".into(),
                        "crates/runtime_core/src/orchestrator_v2/planner/deliverables.rs".into(),
                        "crates/runtime_core/src/orchestrator_v2/planner/rewrites.rs".into(),
                    ]
                } else {
                    Vec::new()
                }
            },
        );
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/mod.rs",
                "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/deliverables.rs",
                "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/rewrites.rs",
                "READ_FULL_OK:crates/runtime_core/src/outcome_verifier.rs",
            ]
        );
    }

    #[test]
    fn audit_floor_uses_read_full_ok_only_when_full_read_explicitly_requested() {
        let mut normal = mk(vec![
            "READ_OK:src/coverage.rs",
            "WRITE_OK:audit_report.md",
        ]);
        super::apply_audit_recon_floor(
            &mut normal,
            "Audit src/coverage.rs and src/policy.rs and write audit_report.md.",
        );
        assert_eq!(
            normal.nodes["t1"].success_criteria,
            vec![
                "READ_OK:src/coverage.rs",
                "WRITE_OK:audit_report.md",
                "READ_OK:src/policy.rs",
            ]
        );

        let mut full = mk(vec![
            "READ_OK:src/coverage.rs",
            "WRITE_OK:audit_report.md",
        ]);
        super::apply_audit_recon_floor(
            &mut full,
            "Read src/coverage.rs and src/policy.rs in full before writing audit_report.md.",
        );
        assert_eq!(
            full.nodes["t1"].success_criteria,
            vec![
                "READ_FULL_OK:src/coverage.rs",
                "WRITE_OK:audit_report.md",
                "READ_FULL_OK:src/policy.rs",
            ]
        );
    }

    #[test]
    fn drops_unrequested_noop_echo_criterion_when_other_criteria_remain() {
        let mut g = mk(vec![
            "WRITE_OK:out/lib.rs",
            "CMD_OK:rustc --test out/lib.rs -o /tmp/t && /tmp/t",
            "CMD_OK:echo \"Test pass count: 3\"",
        ]);
        crate::orchestrator_v2::planner::deliverables::drop_planner_noop_echo_criteria(
            &mut g,
            "Create out/lib.rs, compile with rustc --test, run it, and report the pass count.",
        );
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "WRITE_OK:out/lib.rs",
                "CMD_OK:rustc --test out/lib.rs -o /tmp/t && /tmp/t",
            ]
        );

        let mut g2 = mk(vec!["CMD_OK:echo \"hello\""]);
        crate::orchestrator_v2::planner::deliverables::drop_planner_noop_echo_criteria(
            &mut g2,
            "Run `echo \"hello\"` and report stdout.",
        );
        assert_eq!(g2.nodes["t1"].success_criteria, vec!["CMD_OK:echo \"hello\""]);
    }

    #[test]
    fn strips_hallucinated_abs_path_and_glob_searches_on_audit_node() {
        let mut g = mk(vec![
            "READ_OK:crates/runtime_core/src/completion_engine.rs",
            "WRITE_OK:audit_report.md",
            "SEARCH_CODE_OK:/abs/path:report_*.md",
            "SEARCH_CODE_OK:/abs/path:test_evidence/",
            "SEARCH_CHECKED_OK:crates:report_*.md",
        ]);
        drop_placeholder_search_criteria(
            &mut g,
            "Audit runtime completion; write audit_report.md",
        );
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "READ_OK:crates/runtime_core/src/completion_engine.rs",
                "WRITE_OK:audit_report.md",
            ]
        );
    }
}
