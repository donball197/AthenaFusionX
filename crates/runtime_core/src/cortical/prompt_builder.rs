// crates/runtime_core/src/cortical/prompt_builder.rs

use crate::cognition::epistemic_session::EpistemicSession;
use crate::contract_status::ContractStatus;
use crate::evidence_markers::tag;

/// Synthesizes the enhanced mission prompt: enforces phase mandates (write deliverable,
/// coverage reading, or halt synthesis), injects function outlines for read audits,
/// and prepends critical historical vetoes.
fn build_surgical_repair_mandate(
    mission: &str,
    target: &str,
    session: &EpistemicSession,
) -> String {
    let ev =
        crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence).to_string();
    let mut snippets = String::new();
    if let Some(pos) = ev.rfind(tag::CONFORMANCE_PROGRESS) {
        let src = std::fs::read_to_string(target).unwrap_or_default();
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
        "{}\n\n[PHASE MANDATE: SURGICAL REPAIR]\nThe deliverable `{}` already exists on disk and failed conformance. Fix the failing test(s) using `patch_function` (fields: path, function_name, new_body — supply the COMPLETE function item INCLUDING its `def <name>(...):` signature), `diff_patch`, or `replace_lines` (do NOT rewrite the whole file with `write_file`). Do NOT re-read the deliverable when the failing function is already shown below; use `search_code` on imported source modules if an API/shape detail is still missing.{}",
        mission, target, snippets
    )
}

fn build_coverage_mandate(
    mission: &str,
    session: &EpistemicSession,
    gap_s: u32,
    gap_e: u32,
) -> String {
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
}

fn append_outline_and_vetoes(enhanced: String, session: &EpistemicSession) -> String {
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

    let mut recent_vetoes: Vec<_> = session
        .local_evidence
        .lines()
        .rev()
        .take(30)
        .filter(|l| {
            l.contains(tag::LOOP_VETO)
                || l.contains(tag::PARSE_FAULT)
                || l.contains(tag::CRITIC_VETO_PREFIX)
                || l.contains(tag::CRITIC_REPEAT_VETO)
                || l.contains(tag::STRATEGY_VIOLATION)
                || l.contains(tag::HALT_REJECTED_PREFIX)
        })
        .collect();
    if recent_vetoes.is_empty() {
        enhanced
    } else {
        recent_vetoes.reverse();
        format!("{}\n\n[SYSTEM OVERRIDES - CRITICAL]\n{}", enhanced, recent_vetoes.join("\n"))
    }
}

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
                .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            && std::fs::read_to_string(target.as_str())
                .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                .unwrap_or(false);
        if surgical_repair {
            build_surgical_repair_mandate(mission, target, session)
        } else {
            let done: Vec<&str> = session
                .contract
                .required_artifact_paths
                .iter()
                .map(|a| a.path.as_str())
                .filter(|p| !unwritten_targets.iter().any(|u| u == *p))
                .collect();
            let note = if done.is_empty() {
                String::new()
            } else {
                format!(" Already written (DO NOT overwrite): {}.", done.join(", "))
            };
            let absent = crate::evidence_paths::confirmed_absent_paths(&session.local_evidence);
            let absent_note = if absent.is_empty() {
                String::new()
            } else {
                format!(
                    " CONFIRMED ABSENT ON DISK (PATH_NOT_FOUND): {}. Ignore any recalled prior memory about these path(s) — they DO NOT exist on disk. Report each confirmed-absent path as MISSING / absent; NEVER fabricate signatures, code, or Verified verdicts for them.",
                    absent.join(", ")
                )
            };
            format!(
                "{}\n\n[PHASE MANDATE: RECONNAISSANCE VERIFIED]\nThe deterministic reconnaissance contract has been satisfied.{}{} The NEXT required deliverable MUST now be produced at '{}' using the native `write_file` action.",
                mission, note, absent_note, target
            )
        }
    } else if let Some((gap_s, gap_e)) = coverage_gap {
        build_coverage_mandate(mission, session, gap_s, gap_e)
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

    append_outline_and_vetoes(enhanced, session)
}

/// Extract the most recent conformance failure and NOOP messages from
/// session evidence so the strategist prompt can include them. This closes
/// the P0 feedback gap: the model must see what went wrong before it can
/// generate a correction.
///
/// Returns a formatted block to prepend to the strategist prompt, or empty
/// if no failures are recorded.
fn simplify_torch_size_repr(s: &str) -> String {
    let mut out = s.trim().to_string();
    while let Some(pos) = out.find("torch.Size([") {
        let rest = &out[pos + "torch.Size([".len()..];
        let Some(end) = rest.find("])") else { break };
        let inner = rest[..end].trim();
        let tup = if inner.contains(',') {
            format!("({})", inner)
        } else if inner.is_empty() {
            "()".to_string()
        } else {
            format!("({},)", inner)
        };
        let full_end = pos + "torch.Size([".len() + end + 2;
        out.replace_range(pos..full_end, &tup);
    }
    out
}

fn extract_observed_actual_constraints(failures: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |msg: String| {
        if out.len() < 8 && !out.contains(&msg) {
            out.push(msg);
        }
    };
    for block in failures {
        for line in block.lines() {
            let t = line.trim();
            if t.starts_with(tag::CONFORMANCE_FILE_SLICE) || t.starts_with("Fix failing tests") {
                break;
            }
            if let Some(rest) = t.strip_prefix("E   ") {
                let r = rest.trim();
                if let Some(msg) = r.strip_prefix("Actual message:") {
                    push(format!(
                        concat!(
                            "Actual exception message observed: {} ",
                            "— update match/assertion to match it."
                        ),
                        msg.trim()
                    ));
                } else if let Some(expr) = r.strip_prefix("assert ") {
                    let expr_t = expr.trim();
                    if let Some((lhs, rhs)) = expr_t.split_once(" == ") {
                        let lhs_s = simplify_torch_size_repr(lhs);
                        let rhs_s = simplify_torch_size_repr(rhs);
                        let lhs_note = if lhs_s != lhs.trim() {
                            format!("`{}` (from `{}`)", lhs_s, lhs.trim())
                        } else {
                            format!("`{}`", lhs_s)
                        };
                        push(format!(
                            concat!(
                                "Actual value observed: {} vs expected ",
                                "`{}` — update expected `{}` to `{}` or ",
                                "fix setup, NEVER just add comments."
                            ),
                            lhs_note, rhs_s, rhs_s, lhs_s
                        ));
                    } else {
                        let s: String = r.chars().take(160).collect();
                        push(format!(
                            concat!(
                                "Observed assertion: `{}` — update ",
                                "expected value/setup to match actual, ",
                                "NEVER just comments."
                            ),
                            s
                        ));
                    }
                } else if r.starts_with("Failed: DID NOT RAISE") {
                    push(format!(
                        concat!(
                            "Observed `{}` — current inputs inside ",
                            "`with pytest.raises(...)` succeeded; change ",
                            "inputs to violate validation."
                        ),
                        r
                    ));
                } else if r.starts_with("+  where ") || r.starts_with("+ where ") {
                    let s: String = r.chars().take(180).collect();
                    push(format!("Observed expression value: `{}`", s));
                } else if r.starts_with("Mismatched elements:")
                    || r.starts_with("Greatest absolute difference:")
                    || r.starts_with("Greatest relative difference:")
                {
                    let s: String = r.chars().take(180).collect();
                    push(format!("Observed numeric mismatch: `{}`", s));
                } else if r.starts_with("RuntimeError:")
                    || r.starts_with("ValueError:")
                    || r.starts_with("TypeError:")
                    || r.starts_with("IndexError:")
                    || r.starts_with("KeyError:")
                {
                    let s: String = r.chars().take(180).collect();
                    push(format!(
                        "Observed runtime exception: `{}` — inspect shape/dtype/API signature.",
                        s
                    ));
                } else if r.starts_with("AssertionError:")
                    && !r.contains("Regex pattern did not match")
                {
                    let s: String = r.chars().take(180).collect();
                    push(format!("Observed assertion error: `{}`", s));
                }
            }
        }
    }
    out
}

fn extract_conformance_progress(lines: &[&str]) -> Option<String> {
    let p_start = lines.iter().rposition(|l| l.starts_with(tag::CONFORMANCE_PROGRESS))?;
    let mut plines = vec![lines[p_start].to_string()];
    for &l in &lines[p_start + 1..] {
        if l.starts_with("- ") && plines.len() < 32 {
            plines.push(l.to_string());
        } else {
            break;
        }
    }
    Some(plines.join("\n"))
}

fn extract_latest_conformance_failure(lines: &[&str]) -> Option<String> {
    let f_start = lines
        .iter()
        .rposition(|l| l.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED))?;
    let first = lines[f_start]
        .strip_prefix(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .unwrap_or("")
        .trim();
    let mut block = String::new();
    if !first.is_empty() {
        block.push_str(first);
    }
    for &l in &lines[f_start + 1..] {
        let is_next_marker = [
            tag::CONFORMANCE_PREFIX,
            tag::PRIOR_PREFIX,
            tag::WRITE_PREFIX,
            tag::READ_PREFIX,
            tag::DIFF_PREFIX,
            tag::REPLACE_PREFIX,
            tag::SEARCH_PREFIX,
            tag::CMD_PREFIX,
            tag::PARSE_PREFIX,
            tag::LOOP_PREFIX,
            tag::ACTION_PREFIX,
            tag::CRITIC_PREFIX,
            tag::STRATEGY_PREFIX,
            tag::HALT_PREFIX,
            tag::CONF_STATE_HASH_PREFIX,
            tag::END_CONFORMANCE_FILE_SLICE,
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
    (!block.trim().is_empty()).then_some(block)
}

fn append_grounded_critic_vetoes(lines: &[&str], failures: &mut Vec<String>) {
    let last_progress = lines
        .iter()
        .rposition(|l| {
            l.starts_with(crate::evidence_markers::tag::WRITE_OK)
                || l.starts_with(crate::evidence_markers::tag::WRITE_NOOP)
                || l.starts_with(crate::evidence_markers::tag::READ_OK)
                || l.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                || l.starts_with(crate::evidence_markers::tag::CMD_OK)
                || l.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
                || l.starts_with(crate::evidence_markers::tag::SEARCH_MEMORY_OK)
        })
        .map(|i| i + 1)
        .unwrap_or(0);
    for l in lines[last_progress..].iter().rev() {
        if let Some(rest) = l.strip_prefix(crate::evidence_markers::tag::CRITIC_VETO) {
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

fn append_post_write_cmd_err(lines: &[&str], ok_i: usize, failures: &mut Vec<String>) {
    let Some(ce) = lines[ok_i + 1..]
        .iter()
        .rposition(|l| l.starts_with(tag::CMD_ERR) || l.starts_with(tag::ACTION_FAILED))
    else {
        return;
    };
    let mut blk = String::new();
    for &l in &lines[ok_i + 1 + ce..] {
        if crate::evidence_paths::is_marker_line(l) && !blk.is_empty() {
            break;
        }
        if blk.len() + l.len() + 1 > 3500 {
            break;
        }
        if !blk.is_empty() {
            blk.push('\n');
        }
        blk.push_str(l);
    }
    if !blk.trim().is_empty() {
        failures.push(blk);
    }
}

fn format_conformance_feedback_banner(
    clean: &str,
    failures: &[String],
    has_noop: bool,
    replace_rejected: Option<&str>,
    progress_summary: Option<&str>,
) -> String {
    let mut out = String::from("\n===== CRITICAL: YOUR PREVIOUS WRITE(S) FAILED =====\n");
    if has_noop {
        out.push_str("Your last write was byte-identical to the file on disk. You MUST produce DIFFERENT content.\n");
    }
    if let Some(rej) = replace_rejected {
        out.push_str(&format!("Previous surgical edit was REJECTED (file unchanged):\n{}\n", rej));
    }
    if let Some(prog) = progress_summary {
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
                || f.contains(tag::CONFORMANCE_FILE_SLICE)
        });
    let observed = extract_observed_actual_constraints(failures);
    if surgical_mode {
        if !observed.is_empty() {
            out.push_str("\n[OBSERVED ACTUAL VALUES - MUST MATCH]\n");
            for item in &observed {
                out.push_str(&format!("- {}\n", item));
            }
        }
        out.push_str("\nFIX REQUIREMENTS:\n- The file already exists on disk: use `patch_function` (supply the COMPLETE `def <name>(...):` function including signature via AST), `diff_patch` (multiple independent hunks), or `replace_lines`\n- Emit at most ONE `replace_lines` action per turn (multiple `replace_lines` in one turn shift line numbers), or use `diff_patch` / `patch_function`\n- Do NOT rewrite the whole file with `write_file`\n- Address EVERY defect listed above\n- When writing assertions on token counts, masking boundaries, or shapes, include a brief index-tracing comment showing which input indices map to which output positions\n- Before asserting on output shapes or constructor parameters, verify against the actual source signatures in evidence; do NOT guess API semantics\n");
        out.push_str("- `replace_lines` replaces the ENTIRE inclusive `start_line..=end_line` span verbatim: preserve exact leading indentation and do NOT delete matching `except:`/`finally:` lines\n- If an `assert False` inside a `try:` block ran, the call inside `try:` did NOT raise: inspect and fix the call arguments inside `try:` rather than editing the `except:` block\n");
    } else {
        out.push_str("\nFIX REQUIREMENTS:\n- Write the COMPLETE file in ONE write_file call\n- Address EVERY defect listed above\n");
    }
    if let Some(start) = clean
        .rmatch_indices(tag::CONFORMANCE_FILE_SLICE)
        .find(|&(i, _)| clean[i + tag::CONFORMANCE_FILE_SLICE.len()..].starts_with(' '))
        .map(|(i, _)| i)
    {
        if let Some(end_rel) = clean[start..].find(tag::END_CONFORMANCE_FILE_SLICE) {
            let slice_block =
                &clean[start..start + end_rel + tag::END_CONFORMANCE_FILE_SLICE.len()];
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

pub fn conformance_feedback(evidence: &str) -> String {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let lines: Vec<&str> = clean.lines().map(str::trim_start).collect();

    let progress_summary = extract_conformance_progress(&lines);
    let mut failures: Vec<String> =
        extract_latest_conformance_failure(&lines).into_iter().collect();

    // NOOP / REPLACE_LINES_REJECTED count only if newer than the last real mutation.
    let last_ok = lines.iter().rposition(|l| {
        l.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || l.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || l.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || l.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
    });
    let noop = lines
        .iter()
        .rposition(|l| l.starts_with(crate::evidence_markers::tag::WRITE_NOOP))
        .filter(|&i| last_ok.is_none_or(|o| i > o));
    let replace_rejected = lines
        .iter()
        .rposition(|l| {
            l.starts_with(tag::REPLACE_LINES_REJECTED) || l.starts_with(tag::DIFF_PATCH_REJECTED)
        })
        .filter(|&i| last_ok.is_none_or(|o| i > o))
        .map(|start| {
            lines[start..]
                .iter()
                .take(28)
                .take_while(|l| {
                    l.starts_with(tag::REPLACE_LINES_REJECTED)
                        || l.starts_with(tag::DIFF_PATCH_REJECTED)
                        || l.starts_with("Current file lines ")
                        || l.starts_with(tag::CURRENT_FILE_STATE)
                        || l.starts_with("Search block ")
                        || l.is_empty()
                        || l.contains("| ")
                })
                .copied()
                .collect::<Vec<_>>()
                .join("\n")
        });

    if failures.len() < 2 {
        append_grounded_critic_vetoes(&lines, &mut failures);
    }
    if failures.is_empty() && noop.is_none() && replace_rejected.is_none() {
        if let Some(ok_i) = last_ok {
            append_post_write_cmd_err(&lines, ok_i, &mut failures);
        }
    }
    if failures.is_empty() && noop.is_none() && replace_rejected.is_none() {
        return String::new();
    }

    format_conformance_feedback_banner(
        &clean,
        &failures,
        noop.is_some(),
        replace_rejected.as_deref(),
        progress_summary.as_deref(),
    )
}

#[cfg(test)]
mod conformance_feedback_tests {
    use super::conformance_feedback;

    #[test]
    fn conformance_feedback_simplifies_torch_size_assertions() {
        let ev = concat!(
            "[WRITE_CONFORMANCE_FAILED] tests/t.py: pytest check failed:\n",
            "E   assert torch.Size([1, 2]) == (2, 1)\n"
        );
        let fb = conformance_feedback(ev);
        assert!(fb.contains("`(1, 2)`"), "got: {fb}");
        assert!(fb.contains("`(2, 1)`"), "got: {fb}");
    }

    #[test]
    fn conformance_feedback_extracts_observed_actual_constraints() {
        let ev = concat!(
            "[WRITE_CONFORMANCE_FAILED] tests/t.py: pytest check failed:\n",
            "tests/t.py:10: in test_shape\n",
            "E   assert torch.Size([1, 2]) == (2, 1, 2)\n",
            "E   AssertionError: Regex pattern did not match.\n",
            "E     Actual message: 'each row must match'\n",
            "E   Failed: DID NOT RAISE ValueError\n",
        );
        let fb = conformance_feedback(ev);
        assert!(fb.contains("[OBSERVED ACTUAL VALUES - MUST MATCH]"));
        assert!(fb.contains("torch.Size([1, 2]) == (2, 1, 2)"));
        assert!(fb.contains("each row must match"));
        assert!(fb.contains("DID NOT RAISE ValueError"));
    }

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

    #[test]
    fn conformance_feedback_surfaces_diff_where_and_runtime_error() {
        let ev = concat!(
            "[WRITE_CONFORMANCE_FAILED] tests/t.py: pytest check failed:\n",
            "E   AssertionError: Tensor-likes are not close!\n",
            "E   Mismatched elements: 4 / 16 (25.0%)\n",
            "E   Greatest absolute difference: 0.42 at index (0, 3)\n",
            "E    +  where False = torch.equal(tensor([0, 1]), a)\n",
            "E   RuntimeError: mat1 and mat2 shapes mismatch\n",
        );
        let fb = conformance_feedback(ev);
        assert!(fb.contains("Mismatched elements: 4 / 16"), "{fb}");
        assert!(fb.contains("Greatest absolute difference: 0.42"));
        assert!(fb.contains("tensor([0, 1])"), "{fb}");
        assert!(fb.contains("mat1 and mat2 shapes mismatch"), "{fb}");
    }
}
