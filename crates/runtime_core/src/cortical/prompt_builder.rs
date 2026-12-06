// crates/runtime_core/src/cortical/prompt_builder.rs

use crate::cognition::epistemic_session::EpistemicSession;
use crate::contract_status::ContractStatus;

/// Synthesizes the enhanced mission prompt: enforces phase mandates (write deliverable,
/// coverage reading, or halt synthesis), injects function outlines for read audits,
/// and prepends critical historical vetoes.
pub fn build_enhanced_mission(
    mission: &str,
    session: &EpistemicSession,
    status: &ContractStatus,
    write_phase_ready: bool,
    unwritten_targets: &[String],
    coverage_gap: Option<(u32, u32)>,
) -> String {
    let enhanced = if write_phase_ready {
        let target = &unwritten_targets[0];
        let surgical_repair = !target.ends_with(".md")
            && !target.ends_with(".txt")
            && std::path::Path::new(target.as_str()).is_file()
            && crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .contains("[WRITE_CONFORMANCE_FAILED]")
            && std::fs::read_to_string(target.as_str())
                .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                .unwrap_or(false);
        if surgical_repair {
            let ev = crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .to_string();
            let mut snippets = String::new();
            if let Some(pos) = ev.rfind("[CONFORMANCE_PROGRESS]") {
                let src = std::fs::read_to_string(target.as_str()).unwrap_or_default();
                let lines: Vec<&str> = src.lines().collect();
                for l in ev[pos..].lines().skip(1).take_while(|l| l.starts_with("- test_")) {
                    if let Some(at) = l.find(" @ ") {
                        let n = l[at + 3..]
                            .split(" :: ")
                            .next()
                            .unwrap_or("")
                            .rsplit(':')
                            .next()
                            .and_then(|x| x.trim().parse::<usize>().ok());
                        if let Some(n) = n {
                            let name = l.trim_start_matches("- ").split(" @ ").next().unwrap_or("");
                            let def_prefix = format!("def {}(", name);
                            let (s, e) = match lines.iter().position(|x| x.starts_with(&def_prefix)) {
                                Some(st) => {
                                    let en = lines[st + 1..]
                                        .iter()
                                        .position(|x| {
                                            x.starts_with("def ")
                                                || x.starts_with('@')
                                                || x.starts_with("class ")
                                                || x.starts_with("# ---")
                                        })
                                        .map(|k| st + 1 + k)
                                        .unwrap_or(lines.len());
                                    (st + 1, en.max(st + 1))
                                }
                                None => (n.saturating_sub(14).max(1), (n + 3).min(lines.len())),
                            };
                            snippets.push_str(&format!("\n{}\nSOURCE lines {}-{}:\n", l, s, e));
                            for i in s..=e {
                                snippets.push_str(&format!("{:>5} | {}\n", i, lines[i - 1]));
                            }
                        }
                    }
                }
            }
            format!(
                "{}\n\n[PHASE MANDATE: SURGICAL REPAIR]\nThe deliverable `{}` already exists on disk and failed conformance. Fix ONLY the failing lines using `replace_lines` or `diff_patch` (do NOT rewrite the whole file with `write_file`). Do NOT propose read_file, read_file_chunk or search_code: the failing code is shown below. Emit one `diff_patch` per failing test in a single JSON array; copy the search text exactly from the SOURCE lines. For a test that needs more than two changed lines, emit one `patch_function` instead (fields: path, function_name, new_body): new_body is the complete function body WITHOUT the `def` line, written at column 0 with no leading indentation (the tool re-indents it).{}",
                mission,
                target,
                snippets
            )
        } else {
            format!(
                "{}\n\n[PHASE MANDATE: RECONNAISSANCE VERIFIED]\nThe deterministic reconnaissance contract has been satisfied. The required deliverable MUST now be produced at '{}' using the native `write_file` action.",
                mission,
                target
            )
        }
    } else if let Some((gap_s, gap_e)) = coverage_gap {
        let gap_len = (gap_e as i64 - gap_s as i64 + 1).clamp(1, 400);
        let gap_path = session
            .coverage
            .current_path()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "<the file being read>".to_string());
        format!(
            "{}\n\n[COVERAGE MANDATE] Unread evidence range {}-{} of {} in `{}`. Read this range before proposing any summary or halt.\nEmit exactly this action (a JSON array, key \"type\"):\n[{{\"type\":\"read_file_chunk\",\"path\":\"{}\",\"start_line\":{},\"max_lines\":{},\"reasoning\":\"Read the unread range to complete coverage.\"}}]",
            mission,
            gap_s,
            gap_e,
            session.coverage.total_lines().unwrap_or(0),
            gap_path,
            gap_path,
            gap_s,
            gap_len
        )
    } else if session.coverage.coverage_pct() >= 99.9
        && session.contract.read_only
        && crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
            &session.contract,
            &session.local_evidence,
            1.0,
        )
    {
        format!("{}\n\n[PHASE MANDATE: RECONNAISSANCE COMPLETE]\nYou have completed this node's required reconnaissance. Do NOT propose any further read actions unless fixing an unverified symbol defect. You MUST now synthesize ONLY findings and backticked symbols verified in THIS node's [READ_OK]/[READ_CHUNK_OK]/[SEARCH_CODE_OK] evidence (never summarize sibling nodes' unread files) and propose the `halt` action.", mission)
    } else if status == &ContractStatus::Satisfied && unwritten_targets.is_empty() {
        format!("{}\n\n[PHASE MANDATE: COMPLETION VERIFIED]\nThe deterministic contract has been satisfied. You MUST now propose the `halt` action. Do not propose any further reconnaissance.", mission)
    } else {
        mission.to_string()
    };

    // Deterministic outline for audit reports: read evidence carries no line numbers,
    // so models estimate them (and disagree run to run).
    let enhanced = if session.contract.read_only
        && session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_none()
    {
        let outline = crate::cortical::halt_claims::function_outline(&session.local_evidence, 20);
        if outline.is_empty() {
            enhanced
        } else {
            format!("{}\n\n{}", enhanced, outline)
        }
    } else {
        enhanced
    };

    let recent_vetoes: Vec<_> = session
        .local_evidence
        .lines()
        .rev()
        .take(30)
        .filter(|l| {
            l.contains("[LOOP_VETO]")
                || l.contains("[PARSE_FAULT]")
                || l.contains("[CRITIC_VETO")
                || l.contains("[CRITIC_REPEAT_VETO]")
                || l.contains("[STRATEGY_VIOLATION]")
                || l.contains("[HALT_REJECTED")
        })
        .collect();

    if !recent_vetoes.is_empty() {
        let mut rev_vetoes = recent_vetoes.clone();
        rev_vetoes.reverse();
        format!("{}\n\n[SYSTEM OVERRIDES - CRITICAL]\n{}", enhanced, rev_vetoes.join("\n"))
    } else {
        enhanced
    }
}

/// Extract the most recent conformance failure and NOOP messages from
/// session evidence so the strategist prompt can include them. This closes
/// the P0 feedback gap: the model must see what went wrong before it can
/// generate a correction.
///
/// Returns a formatted block to prepend to the strategist prompt, or empty
/// if no failures are recorded.
pub fn conformance_feedback(evidence: &str) -> String {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let lines: Vec<&str> = clean.lines().map(str::trim_start).collect();

    let mut progress_summary: Option<String> = None;
    if let Some(p_start) = lines.iter().rposition(|l| l.starts_with("[CONFORMANCE_PROGRESS]")) {
        let mut plines = vec![lines[p_start].to_string()];
        for &l in &lines[p_start + 1..] {
            if l.starts_with("- ") && plines.len() < 12 {
                plines.push(l.to_string());
            } else {
                break;
            }
        }
        progress_summary = Some(plines.join("\n"));
    }

    let mut failures: Vec<String> = Vec::new();
    if let Some(f_start) = lines.iter().rposition(|l| l.starts_with("[WRITE_CONFORMANCE_FAILED]")) {
        let first = lines[f_start]
            .strip_prefix("[WRITE_CONFORMANCE_FAILED]")
            .unwrap_or("")
            .trim();
        let mut block = String::new();
        if !first.is_empty() {
            block.push_str(first);
        }
        for &l in &lines[f_start + 1..] {
            let is_next_marker = [
                "[CONFORMANCE_",
                "[PRIOR_",
                "[WRITE_",
                "[READ_",
                "[DIFF_",
                "[REPLACE_",
                "[SEARCH_",
                "[CMD_",
                "[PARSE_",
                "[LOOP_",
                "[ACTION_",
                "[CRITIC_",
                "[STRATEGY_",
                "[HALT_",
                "[CONF_STATE_HASH:",
                "[END_CONFORMANCE_FILE_SLICE]",
            ]
            .iter()
            .any(|p| l.starts_with(p));
            if is_next_marker {
                break;
            }
            if block.len() + l.len() + 1 > 4500 {
                block.push_str("\n... [conformance details truncated]");
                break;
            }
            if !block.is_empty() {
                block.push('\n');
            }
            block.push_str(l);
        }
        if !block.trim().is_empty() {
            failures.push(block);
        }
    }

    // NOOP / REPLACE_LINES_REJECTED count only if newer than the last real mutation.
    let last_ok = lines.iter().rposition(|l| {
        l.starts_with("[WRITE_OK]")
            || l.starts_with("[REPLACE_LINES_OK]")
            || l.starts_with("[DIFF_PATCH_OK]")
            || l.starts_with("[PATCH_FUNCTION_OK]")
    });
    let noop = lines
        .iter()
        .rposition(|l| l.starts_with("[WRITE_NOOP]"))
        .filter(|&i| last_ok.is_none_or(|o| i > o))
        .map(|i| lines[i]);
    let replace_rejected = lines
        .iter()
        .rposition(|l| {
            l.starts_with("[REPLACE_LINES_REJECTED]") || l.starts_with("[DIFF_PATCH_REJECTED]")
        })
        .filter(|&i| last_ok.is_none_or(|o| i > o))
        .map(|start| {
            lines[start..]
                .iter()
                .take(28)
                .take_while(|l| {
                    l.starts_with("[REPLACE_LINES_REJECTED]")
                        || l.starts_with("[DIFF_PATCH_REJECTED]")
                        || l.starts_with("Current file lines ")
                        || l.starts_with("[CURRENT_FILE_STATE]")
                        || l.starts_with("Search block ")
                        || l.is_empty()
                        || l.contains("| ")
                })
                .copied()
                .collect::<Vec<_>>()
                .join("\n")
        });

    if failures.len() < 2 {
        let last_progress = lines
            .iter()
            .rposition(|l| {
                l.starts_with("[WRITE_OK]")
                    || l.starts_with("[WRITE_NOOP]")
                    || l.starts_with("[READ_OK]")
                    || l.starts_with("[READ_CHUNK_OK]")
                    || l.starts_with("[CMD_OK]")
                    || l.starts_with("[SEARCH_CODE_OK]")
                    || l.starts_with("[SEARCH_MEMORY_OK]")
            })
            .map(|i| i + 1)
            .unwrap_or(0);
        for l in lines[last_progress..].iter().rev() {
            if let Some(rest) = l.strip_prefix("[CRITIC_VETO]") {
                let r = rest.trim();
                if r.contains("CONTENT CONSISTENCY GATE:")
                    || r.contains("GROUNDING GATE:")
                    || r.contains("Forbidden removal")
                    || r.contains("Path grounding")
                    || r.contains("Semantic support")
                {
                    let msg = r.to_string();
                    if !failures.contains(&msg) {
                        failures.push(msg);
                    }
                    if failures.len() == 3 {
                        break;
                    }
                }
            }
        }
    }

    if failures.is_empty() && noop.is_none() && replace_rejected.is_none() {
        return String::new();
    }

    let mut out = String::from("\n===== CRITICAL: YOUR PREVIOUS WRITE(S) FAILED =====\n");
    if noop.is_some() {
        out.push_str("Your last write was byte-identical to the file on disk. You MUST produce DIFFERENT content.\n");
    }
    if let Some(ref rej) = replace_rejected {
        out.push_str(&format!("Previous surgical edit was REJECTED (file unchanged):\n{}\n", rej));
    }
    if let Some(ref prog) = progress_summary {
        if !failures.is_empty() {
            out.push_str(prog);
            out.push('\n');
        }
    }
    for (i, f) in failures.iter().enumerate() {
        out.push_str(&format!("Defect {}: {}\n", i + 1, f));
    }
    let surgical_mode = replace_rejected.is_some()
        || failures.iter().any(|f| {
            f.contains("pytest check failed:")
                || f.contains("do NOT rewrite the whole file")
                || f.contains("[CONFORMANCE_FILE_SLICE]")
        });
    if surgical_mode {
        out.push_str("\nFIX REQUIREMENTS:\n- The file already exists on disk: use surgical `replace_lines` or `diff_patch` on ONLY the failing lines\n- Emit at most ONE `replace_lines` action per turn (multiple `replace_lines` in one turn shift line numbers), or use `diff_patch` for multiple independent hunks\n- Do NOT rewrite the whole file with `write_file`\n- Address EVERY defect listed above\n- When writing assertions on token counts, masking boundaries, or shapes, include a brief index-tracing comment showing which input indices map to which output positions\n- Before asserting on output shapes or constructor parameters, verify against the actual source signatures in evidence; do NOT guess API semantics\n");
        out.push_str("- `replace_lines` replaces the ENTIRE inclusive `start_line..=end_line` span verbatim: preserve exact leading indentation and do NOT delete matching `except:`/`finally:` lines\n- If an `assert False` inside a `try:` block ran, the call inside `try:` did NOT raise: inspect and fix the call arguments inside `try:` rather than editing the `except:` block\n");
    } else {
        out.push_str("\nFIX REQUIREMENTS:\n- Write the COMPLETE file in ONE write_file call\n- Address EVERY defect listed above\n");
    }
    if let Some(start) = clean.rfind("[CONFORMANCE_FILE_SLICE] ") {
        if let Some(end_rel) = clean[start..].find("[END_CONFORMANCE_FILE_SLICE]") {
            let slice_block = &clean[start..start + end_rel + "[END_CONFORMANCE_FILE_SLICE]".len()];
            out.push('\n');
            out.push_str(slice_block);
            out.push('\n');
        }
    }
    let python = failures
        .iter()
        .any(|f| f.contains(".py") || f.contains("SyntaxError") || f.contains("def "));
    if python {
        out.push_str("- Use REAL newlines between Python statements\n- NEVER join `import`, `def`, `class`, or `if` with semicolons on one line\n- Each `def` and `class` starts on its own line\n");
    }
    out.push_str("=====================================================\n");
    out
}

#[cfg(test)]
mod conformance_feedback_tests {
    use super::conformance_feedback;

    #[test]
    fn failure_is_reported_and_deduped() {
        let ev = "[WRITE_OK] a.py\n[WRITE_CONFORMANCE_FAILED] a.py: missing def get_metrics\n[WRITE_CONFORMANCE_FAILED] a.py: missing def get_metrics\n";
        let f = conformance_feedback(ev);
        assert!(f.contains("missing def get_metrics"));
        assert_eq!(f.matches("Defect ").count(), 1);
        assert!(f.contains("semicolons"));
    }

    #[test]
    fn only_latest_conformance_failure_is_reported() {
        let ev = "[WRITE_OK] a.py\n[WRITE_CONFORMANCE_FAILED] a.py: IndentationError on line 10\n[REPLACE_LINES_OK] a.py\n[WRITE_CONFORMANCE_FAILED] a.py: pytest check failed: AssertionError\n";
        let f = conformance_feedback(ev);
        assert!(f.contains("AssertionError"));
        assert!(!f.contains("IndentationError"));
        assert_eq!(f.matches("Defect ").count(), 1);
    }

    #[test]
    fn noop_before_last_write_is_stale() {
        assert!(conformance_feedback("[WRITE_NOOP] a.py\n[WRITE_OK] a.py\n").is_empty());
    }

    #[test]
    fn marker_inside_read_body_is_ignored() {
        let ev = "[READ_OK] prompt_builder.rs\nFULL FILE CONTENT:\n[WRITE_CONFORMANCE_FAILED] x\n[PROPOSITION] p\n";
        assert!(conformance_feedback(ev).is_empty());
    }

    #[test]
    fn markdown_failure_gets_no_python_rules() {
        let f = conformance_feedback("[WRITE_CONFORMANCE_FAILED] report.md: too short\n");
        assert!(!f.contains("semicolons"));
    }

    #[test]
    fn pytest_failure_forces_surgical_edit_and_attaches_file_slice() {
        let ev = "[CONFORMANCE_FILE_SLICE] tests/test_vision_unit.py\n  10 | from foo.foo import bar\n[END_CONFORMANCE_FILE_SLICE]\n[WRITE_CONFORMANCE_FAILED] `tests/test_vision_unit.py`: pytest check failed: ModuleNotFoundError\n";
        let f = conformance_feedback(ev);
        assert!(f.contains("replace_lines"));
        assert!(!f.contains("Write the COMPLETE file in ONE write_file call"));
        assert!(f.contains("10 | from foo.foo import bar"));
    }
}
