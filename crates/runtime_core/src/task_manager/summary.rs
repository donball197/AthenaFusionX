fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

fn is_criteria_preamble(low: &str) -> bool {
    (low.contains("mandatory") && (low.contains("criteria") || low.contains("criterion")))
        || low.contains("physically evidenced")
}

fn is_criteria_checklist_line(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with("- [") || t.starts_with("* [") {
        return true;
    }
    let mut s = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).unwrap_or(t).trim_start();
    let digits_end = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_end > 0 {
        if let Some(after_dot) =
            s[digits_end..].strip_prefix('.').or_else(|| s[digits_end..].strip_prefix(')'))
        {
            s = after_dot.trim_start();
        }
    }
    let s = s.trim_start_matches(['*', '`']);
    [
        "READ_OK:",
        "READ_FULL_OK:",
        "READ_OK]",
        "READ_CHUNK_OK",
        "READ_FUNCTION_OK:",
        "SEARCH_CODE_OK:",
        "SEARCH_CHECKED_OK:",
        "SEARCH_MEMORY_OK",
        "WRITE_OK:",
        "WRITE_OK]",
        "CMD_OK",
        "COMMAND_OK:",
        "PATCH_FUNCTION_OK",
        "DIFF_PATCH_OK",
        "REPLACE_LINES_OK",
        "ANALYSIS_OK",
        "CMD_FAIL_OK",
        "DAG_LINEAGE_OK",
    ]
    .iter()
    .any(|prefix| s.starts_with(prefix))
}

fn is_skippable_halt_line(l: &str) -> bool {
    let t = l.trim();
    let low = t.to_ascii_lowercase();
    let is_table_divider = t.starts_with('|')
        && t.contains('-')
        && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
    t.starts_with('#')
        || t.starts_with("```")
        || is_table_divider
        || t == "ANALYSIS_OK"
        || t == "END OF REPORT"
        || is_criteria_checklist_line(t)
        || is_criteria_preamble(&low)
        || low.starts_with("**objective**")
        || low.starts_with("objective:")
        || low.starts_with("**evidence**")
        || low.starts_with("evidence:")
}

fn pick_halt_answer(halt_lines: &[String]) -> Option<String> {
    if halt_lines.is_empty()
        || halt_lines.first().is_some_and(|l| l.starts_with("## Grounded Evidence Audit Summary"))
    {
        return None;
    }

    for (idx, line) in halt_lines.iter().enumerate() {
        let low = line.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "## result"
                | "### result"
                | "## conclusion"
                | "### conclusion"
                | "## summary"
                | "### summary"
                | "## difference report"
                | "### difference report"
        ) {
            if let Some(next) = halt_lines.iter().skip(idx + 1).find(|l| !is_skippable_halt_line(l))
            {
                return Some(next.clone());
            }
        }
    }

    for prefixes in [
        &[
            "result:",
            "**result**:",
            "**result:**",
            "conclusion:",
            "**conclusion**:",
            "**conclusion:**",
            "verdict:",
            "**verdict**:",
            "**verdict:**",
            "summary:",
            "**summary**:",
            "**summary:**",
        ][..],
        &["fix:", "**fix**:", "**fix:**"][..],
    ] {
        if let Some(hit) = halt_lines.iter().find(|l| {
            let low = l.to_ascii_lowercase();
            prefixes.iter().any(|p| low.starts_with(p))
        }) {
            return Some(hit.clone());
        }
    }

    let normalize = |raw: &str| -> String {
        let mut s = raw.trim().trim_start_matches('\u{2060}').trim();
        loop {
            let next = s
                .strip_prefix(crate::evidence_markers::tag::HALT)
                .or_else(|| s.strip_prefix(crate::evidence_markers::tag::WRITE_OK))
                .or_else(|| s.strip_prefix("ANALYSIS_OK:"))
                .map(|r| r.trim().trim_start_matches('\u{2060}').trim());
            match next {
                Some(n) => s = n,
                None => break,
            }
        }
        s.to_string()
    };
    halt_lines
        .iter()
        .map(|l| normalize(l))
        .find(|l| !l.is_empty() && !l.ends_with(':') && !is_skippable_halt_line(l))
        .or_else(|| {
            halt_lines
                .iter()
                .map(|l| normalize(l))
                .find(|l| !l.is_empty() && !l.starts_with('#') && !l.ends_with(':') && l.as_str() != "ANALYSIS_OK")
        })
        .or_else(|| halt_lines.iter().find(|l| !is_skippable_halt_line(l)).cloned())
        .or_else(|| {
            halt_lines.iter().find(|l| !l.starts_with('#') && l.as_str() != "ANALYSIS_OK").cloned()
        })
}

fn extract_node_answer(ev: &str) -> Option<String> {
    use crate::evidence_ledger::{parse_records_scoped, EvidenceEvent, ParseScope};

    let records = parse_records_scoped(ev, ParseScope::OwnOnly);
    let mut last_cmd: Option<(Option<String>, Vec<String>)> = None;
    let mut last_read: Option<(String, Vec<String>)> = None;
    let mut last_halt: Vec<String> = Vec::new();

    for rec in &records {
        match &rec.event {
            EvidenceEvent::CmdOk { .. } | EvidenceEvent::CmdFailed { .. } => {
                let (status, out) = rec.command_status_and_output();
                if status.is_some() || !out.is_empty() {
                    last_cmd = Some((status, out));
                }
            }
            EvidenceEvent::ReadOk { path } => {
                let body: Vec<String> = rec
                    .body
                    .iter()
                    .map(|l| l.trim())
                    .filter(|t| !t.is_empty() && *t != "FULL FILE CONTENT:")
                    .map(str::to_string)
                    .collect();
                if !body.is_empty() {
                    last_read = Some((path.clone(), body));
                }
            }
            EvidenceEvent::Halt { .. } => {
                let mut lines = Vec::new();
                let first = rec.rest();
                if !first.is_empty() {
                    lines.push(first.to_string());
                }
                for raw in &rec.body {
                    let t = raw.trim();
                    if !t.is_empty() {
                        lines.push(t.to_string());
                    }
                }
                if !lines.is_empty() {
                    last_halt = lines;
                }
            }
            _ => {}
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some((status_opt, cmd_out)) = last_cmd {
        if let Some(status) = status_opt {
            parts.push(status);
        }
        let test_line = cmd_out.iter().find(|l| {
            l.starts_with("test result:")
                || l.contains("assertions passed")
                || (l.contains(" passed") && (l.contains(" failed") || l.contains(" in ")))
        });
        let err_line = cmd_out.iter().find(|l| {
            l.starts_with("error[")
                || l.starts_with("error:")
                || l.starts_with("AssertionError")
                || l.starts_with("SyntaxError")
                || l.starts_with("Traceback")
        });
        if let Some(tl) = test_line {
            parts.push(truncate_chars(tl, 160));
        } else if let Some(el) = err_line {
            parts.push(truncate_chars(el, 160));
        } else if !cmd_out.is_empty() {
            let joined = cmd_out.iter().take(2).cloned().collect::<Vec<_>>().join("; ");
            parts.push(truncate_chars(&joined, 160));
        } else if let Some((rp, read_body)) = &last_read {
            if !read_body.is_empty() {
                let body = read_body.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
                parts.push(truncate_chars(&format!("{}: {}", rp, body), 160));
            }
        }
    }

    if parts.is_empty() {
        if let Some(c) = pick_halt_answer(&last_halt) {
            parts.push(truncate_chars(&c, 200));
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(truncate_chars(&parts.join(" | "), 280))
    }
}

/// A sink that had to write a Markdown report answers from the file on disk,
/// because halt text can claim things the file does not contain.
fn report_file_answer(node: &crate::orchestrator_v2::task_graph::TaskNode) -> Option<String> {
    node.success_criteria.iter().find_map(|c| {
        let path = c.trim().strip_prefix("WRITE_OK:")?.trim().trim_matches('`');
        if !path.ends_with(".md") {
            return None;
        }
        let text = std::fs::read_to_string(path).ok()?;
        let lines: Vec<String> =
            text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
        let pick = pick_halt_answer(&lines)?;
        Some(format!("{path} ({} lines): {}", text.lines().count(), truncate_chars(&pick, 200)))
    })
}

pub(crate) fn summarize_mission_answer(
    graph: &crate::orchestrator_v2::task_graph::TaskGraph,
) -> Option<String> {
    let referenced: std::collections::HashSet<&str> =
        graph.nodes.values().flat_map(|n| n.deps.iter().map(String::as_str)).collect();

    let mut sinks: Vec<&crate::orchestrator_v2::task_graph::TaskNode> =
        graph.nodes.values().filter(|n| !referenced.contains(n.id.as_str())).collect();
    if sinks.is_empty() {
        sinks = graph.nodes.values().collect();
    }
    sinks.sort_by(|a, b| a.id.len().cmp(&b.id.len()).then_with(|| a.id.cmp(&b.id)));

    let summaries: Vec<String> = sinks
        .into_iter()
        .filter_map(|n| {
            report_file_answer(n)
                .or_else(|| n.output_evidence.as_deref().and_then(extract_node_answer))
        })
        .collect();

    if summaries.is_empty() {
        None
    } else {
        Some(truncate_chars(&summaries.join(" || "), 300))
    }
}

#[cfg(test)]
mod task_result_summary_tests {
    use super::*;
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn node(id: &str, deps: &[&str], ev: Option<&str>) -> TaskNode {
        TaskNode {
            id: id.to_string(),
            deps: deps.iter().map(|s| s.to_string()).collect(),
            required_agent: "CodeExecutor".to_string(),
            status: TaskStatus::Completed,
            objective: String::new(),
            success_criteria: Vec::new(),
            execution_state: TaskExecutionState::default(),
            output_evidence: ev.map(str::to_string),
            priority: 0,
        }
    }

    #[test]
    fn summarizes_test_pass_count_from_sink_ignoring_lineage() {
        let mut nodes = HashMap::new();
        nodes.insert("task_1".into(), node("task_1", &[], Some("[WRITE_OK] tmp/lib.rs")));
        nodes.insert(
            "task_2".into(),
            node(
                "task_2",
                &["task_1"],
                Some(
                    "[DAG LINEAGE INHERITED EVIDENCE sha256:abc]
                     [CMD_ERR]
Status: exit status: 99
STDERR:
error: stale
                     [DAG LINEAGE COMPLETE sha256:abc]
                     [CMD_OK] Command: rustc --test lib.rs && ./lib_test
                     Status: exit status: 0
                     STDOUT:
running 3 tests
test result: ok. 3 passed; 0 failed; 0 ignored
",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 0 | test result: ok. 3 passed; 0 failed; 0 ignored")
        );
    }

    #[test]
    fn summarizes_expected_compile_error_and_exit_code() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[WRITE_OK] broken.rs
                     [CMD_ERR] Command: rustc broken.rs
                     Status: exit status: 1
                     STDERR:
error[E0308]: mismatched types
 --> broken.rs:1:26
",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 1 | error[E0308]: mismatched types")
        );
    }

    #[test]
    fn summarizes_redirected_output_from_verification_read() {
        let mut nodes = HashMap::new();
        nodes.insert("task_1".into(), node("task_1", &[], Some("[WRITE_OK] data.json")));
        nodes.insert(
            "task_2".into(),
            node(
                "task_2",
                &["task_1"],
                Some(
                    "[CMD_OK] Command: python3 count.py > result.txt
                     Status: exit status: 0
                     (Command produced no output)
                     [WRITE_OK] tmp/stress/a8/result.txt
                     [READ_OK] tmp/stress/a8/result.txt
                     FULL FILE CONTENT:
3
",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 0 | tmp/stress/a8/result.txt: 3")
        );
    }

    #[test]
    fn report_sink_answers_from_the_file() {
        let path = std::env::temp_dir().join(format!("afx_report_{}.md", std::process::id()));
        std::fs::write(&path, "# Report\n\nResult: on disk\n").unwrap();
        let mut n = node("task_1", &[], Some("[HALT] Result: only in halt\n"));
        assert_eq!(report_file_answer(&n), None);
        n.success_criteria = vec![format!("WRITE_OK: {}", path.display())];
        let answer = report_file_answer(&n).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(answer.ends_with("(3 lines): Result: on disk"), "{answer}");
    }

    #[test]
    fn summarizes_halt_result_section_when_no_command_ran() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[HALT] ANALYSIS_OK\n\n## Result\n\n**No difference.** Both produce \"Hello, Ada!\".\n",
                ),
            ),
        );
        let g = TaskGraph { nodes };
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("**No difference.** Both produce \"Hello, Ada!\".")
        );
    }

    #[test]
    fn trailing_header_only_cmd_ok_does_not_clobber_a2_or_a8() {
        let mut g_a2 = TaskGraph { nodes: HashMap::new() };
        g_a2.nodes.insert(
            "task_2".into(),
            node(
                "task_2",
                &[],
                Some(
                    "[CMD_OK] Command: rustc --test lib.rs && ./lib_test\nStatus: exit status: 0\n[CMD_HASH] abc\nSTDOUT:\n\nrunning 3 tests\ntest result: ok. 3 passed; 0 failed; 0 ignored\n\n[CMD_OK] Command: rustc --test lib.rs && ./lib_test\n[HALT] ## Execution Summary\n\n**Objective**: Compile lib.rs.\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g_a2).as_deref(),
            Some("exit status: 0 | test result: ok. 3 passed; 0 failed; 0 ignored")
        );

        let mut g_a8 = TaskGraph { nodes: HashMap::new() };
        g_a8.nodes.insert(
            "task_3".into(),
            node(
                "task_3",
                &[],
                Some(
                    "[CMD_OK] Command: python3 count.py > result.txt\nStatus: exit status: 0\n[CMD_HASH] cb48\n(Command produced no output)\n[WRITE_OK] tmp/stress/a8/result.txt\n\n[CMD_OK] Command: python3 count.py > result.txt\n\n[VERIFY_READ_PENDING] tmp/stress/a8/result.txt\n[READ_OK] tmp/stress/a8/result.txt\nFULL FILE CONTENT:\n3\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g_a8).as_deref(),
            Some("exit status: 0 | tmp/stress/a8/result.txt: 3")
        );
    }

    #[test]
    fn action_failed_line_inside_cmd_err_does_not_hide_stderr() {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[CMD_ERR] Command: rustc broken.rs\nStatus: exit status: 1\n[ACTION FAILED] Command execution completed with status: exit status: 1\n\nSTDERR:\nerror[E0308]: mismatched types\n --> broken.rs:1:26\n\n[CMD_ERR] Command: rustc broken.rs\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("exit status: 1 | error[E0308]: mismatched types")
        );
    }

    #[test]
    fn summarizes_result_line_in_a5_halt_body() {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[HALT] ANALYSIS_OK\n\nAll mandatory criteria are physically evidenced:\n\n- [WRITE_OK] greet.py — confirmed written.\n\nRESULT: There is NO difference in output for the name \"Ada\".\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("RESULT: There is NO difference in output for the name \"Ada\".")
        );
    }

    #[test]
    fn skips_mandatory_criteria_preambles_and_bold_criteria_bullets() {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[HALT] ANALYSIS_OK\n\nAll three mandatory criteria have been physically evidenced:\n\n- **READ_OK:crates/nexus_dag_orchestrator/src/graph.rs** ✅ — Full file read.\n- **WRITE_OK:tmp/review/b2.md** ✅ — Written.\n\n**Defect:** Node cycle check is unreachable when dependencies are empty.\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g).as_deref(),
            Some("**Defect:** Node cycle check is unreachable when dependencies are empty.")
        );

        let mut g2 = TaskGraph { nodes: HashMap::new() };
        g2.nodes.insert(
            "task_1".into(),
            node(
                "task_1",
                &[],
                Some(
                    "[HALT] ANALYSIS_OK\n\nAll mandatory node success criteria have been physically evidenced:\n\nBoth mandatory node success criteria have been physically evidenced:\n\n1. **READ_OK:add.rs** — read\n\n**Verdict:** All three implementations match.\n",
                ),
            ),
        );
        assert_eq!(
            summarize_mission_answer(&g2).as_deref(),
            Some("**Verdict:** All three implementations match.")
        );
    }
}
