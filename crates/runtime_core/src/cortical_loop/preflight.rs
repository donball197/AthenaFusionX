//! Pre-flight, citation, and Python conformance helpers
//! for `CorticalLoop::handle_strategize`.

use super::recovery_gates::strip_read_bodies_for_markers;

#[path = "preflight_python_merge.rs"]
mod preflight_python_merge;
#[path = "preflight_python_repair.rs"]
mod preflight_python_repair;

#[allow(unused_imports)]
pub(super) use preflight_python_merge::{
    extract_min_test_target, extract_py_preamble_and_names, merge_preserving_passing_tests_with_evidence,
    merge_python_delta_batch, strip_output_format_rules,
};
#[allow(unused_imports)]
pub(crate) use preflight_python_repair::{
    ast_test_repair_enabled, failing_python_repair_symbols, is_deliverable_alias,
    next_failing_python_repair_symbol, stalled_python_repair_symbols,
    unresolved_pytest_conformance_failure, unresolved_pytest_conformance_needs_inspection,
};
#[allow(unused_imports)]
pub(super) use preflight_python_repair::{
    condense_pytest_output, has_direct_python_entrypoint, has_mostly_passing_episode,
    has_multi_name_or_import_fault, has_shared_pytest_failure_reason, latest_pytest_pass_fail,
    path_matches_python_target, py_ast_check, run_delegated_python_test_check_with_lf,
    run_direct_python_test_check, should_use_pytest_last_failed, unread_source_ref_for_write,
};

/// True when the strategist's raw proposal wire form contains control-token
/// leak markers. Such proposals fail `json_parser::extract_actions` and leave
/// `actions` empty, but auto-halt must NOT fire in that case: the model's
/// intent was to run a command (the command is embedded in the leaked halt
/// reasoning). Parsing failure means we cannot extract that intent, and the
/// only safe recovery is parse-fault handling (evidence marker + belief decay
/// + re-strategize), not a synthesized halt that discards the intent.
pub(super) fn proposal_was_malformed(raw: &str) -> bool {
    raw.contains("<|end|>")
        || raw.contains("<|start|>")
        || raw.contains("<rfl:")
        || raw.contains("to=execute_command")
        || raw.contains("to=halt")
        || raw.contains("to=read_file")
        || raw.contains("to=write_file")
        || raw.contains("assistant to=")
        || raw.contains("Assistant to=")
        || raw.contains("tool to=")
}

/// Strategist parse faults recorded since the last successful `[..._OK]` evidence.
pub(super) fn consecutive_parse_faults(evidence: &str) -> usize {
    let clean = strip_read_bodies_for_markers(evidence);
    let mut n = 0usize;
    for l in clean.lines() {
        let t = l.trim_start();
        if t.starts_with(crate::evidence_markers::tag::PARSE_FAULT)
            || t.starts_with(crate::evidence_markers::tag::PRIOR_PARSE_FAULT)
        {
            n += 1;
        } else if t
            .strip_prefix('[')
            .and_then(|r| r.split(']').next())
            .map(|m| m.ends_with("_OK"))
            .unwrap_or(false)
        {
            n = 0;
        }
    }
    n
}

fn is_deliverable_keep_header(ts: &str) -> bool {
    ts.starts_with(crate::evidence_markers::tag::CMD_OK)
        || ts.starts_with(crate::evidence_markers::tag::READ_OK)
        || ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        || ts.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
        || ts.starts_with(crate::evidence_markers::tag::SEARCH_CHECKED_OK)
        || ts.starts_with(crate::evidence_markers::tag::DAG_LINEAGE_PREFIX)
        || ts.starts_with(crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE)
}

fn is_deliverable_stop_marker(ts: &str) -> bool {
    !ts.starts_with(crate::evidence_markers::tag::CMD_HASH)
        && ts.starts_with('[')
        && ts.find(']').is_some_and(|idx| {
            idx >= 3
                && ts[1..idx].chars().all(|c| {
                    c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | ' ' | '-')
                })
        })
}

fn parse_chunk_start_line(ts: &str) -> usize {
    ts.split("| Lines ")
        .nth(1)
        .and_then(|rest| rest.split('-').next())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1)
}

pub(super) fn format_deliverable_evidence(raw: &str, max_chars: usize) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_keep = false;
    let mut next_line: Option<usize> = None;
    let mut pending_body = false;

    for line in raw.lines() {
        let ts = line.trim_start();
        if is_deliverable_keep_header(ts) {
            if in_keep && !cur.is_empty() {
                blocks.push(std::mem::take(&mut cur));
            }
            in_keep = true;
            next_line = None;
            pending_body = ts.starts_with(crate::evidence_markers::tag::READ_OK)
                || ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK);
            if ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK) {
                next_line = Some(parse_chunk_start_line(ts));
            } else if ts.starts_with(crate::evidence_markers::tag::READ_OK) {
                next_line = Some(1);
            }
            cur.push_str(line);
            cur.push('\n');
            continue;
        }
        if is_deliverable_stop_marker(ts) {
            if in_keep && !cur.is_empty() {
                blocks.push(std::mem::take(&mut cur));
            }
            in_keep = false;
            next_line = None;
            pending_body = false;
            continue;
        }
        if !in_keep {
            continue;
        }
        if pending_body {
            cur.push_str(line);
            cur.push('\n');
            if ts == "FULL FILE CONTENT:" || ts == "CONTENT:" {
                pending_body = false;
            } else if ts == "DIRECTORY LISTING:" {
                pending_body = false;
                next_line = None;
            }
            continue;
        }
        if ts.starts_with(crate::evidence_markers::tag::CONTENT_TRUNCATED_PREFIX)
            || ts.starts_with(crate::evidence_markers::tag::INHERITED_EVIDENCE_BODY_PREFIX)
        {
            next_line = None;
        }
        if let Some(n) = next_line {
            cur.push_str(&format!("L{}: {}\n", n, line));
            next_line = Some(n.saturating_add(1));
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if in_keep && !cur.is_empty() {
        blocks.push(cur);
    }
    if blocks.is_empty() {
        return raw.chars().take(120_000).collect();
    }
    let total: usize = blocks.iter().map(String::len).sum();
    if total <= max_chars {
        return blocks.concat();
    }
    let mut caps = vec![0usize; blocks.len()];
    let mut rem = max_chars;
    let mut active: Vec<usize> = (0..blocks.len()).collect();
    while !active.is_empty() {
        let share = (rem / active.len()).max(2_000);
        let mut next_active = Vec::new();
        let mut took_small = false;
        for idx in active {
            let len = blocks[idx].len();
            if len <= share {
                caps[idx] = len;
                rem = rem.saturating_sub(len);
                took_small = true;
            } else {
                next_active.push(idx);
            }
        }
        if !took_small {
            let even = rem / next_active.len().max(1);
            for idx in next_active {
                caps[idx] = even.max(2_000);
            }
            break;
        }
        active = next_active;
    }
    let mut out = String::with_capacity(max_chars.min(total));
    for (b, cap) in blocks.into_iter().zip(caps) {
        if out.len() >= max_chars {
            break;
        }
        let cap = cap.min(max_chars - out.len());
        if b.len() <= cap {
            out.push_str(&b);
        } else {
            let marker = "\n[... MIDDLE TRUNCATED ...]\n";
            let keep = cap.saturating_sub(marker.len());
            let head_chars = (keep * 7) / 10;
            let tail_chars = keep - head_chars;
            let head_s: String = b.chars().take(head_chars).collect();
            let tail_rev: String = b.chars().rev().take(tail_chars).collect();
            let tail_s: String = tail_rev.chars().rev().collect();
            out.push_str(&head_s);
            out.push_str(marker);
            out.push_str(&tail_s);
        }
    }
    out
}

pub(super) fn strip_outer_markdown_fence(raw: &str) -> String {
    let mut t = raw.trim();
    for tag in ["</arg_value>", "</tool_call>", "</invoke>", "</parameter>", "<|end|>", "<|start|>"]
    {
        if let Some(idx) = t.rfind(tag) {
            if idx + tag.len() + 32 >= t.len() {
                t = t[..idx].trim_end();
            }
        }
    }
    if let Some((first_line, rest)) = t.split_once('\n') {
        let fl = first_line.trim();
        let is_fence_lang = matches!(fl, "markdown" | "md" | "text" | "txt")
            || (fl.starts_with("```") && t.trim_end().ends_with("```"));
        if is_fence_lang {
            t = rest.trim_start_matches(['\r', '\n']);
            if let Some(stripped) = t.trim_end().strip_suffix("```") {
                t = stripped.trim_end();
            }
        }
    }
    format!("{}\n", t.trim_end())
}
// A pinned `read_file:<dir>` strategy can only ever yield a directory listing,
// so it is operationalized by reading files INSIDE that directory. Admit a
// read_file / read_file_chunk whose path is strictly under the pinned
// directory (component-wise, no `..`). Every other mismatch still violates.

pub(super) fn strip_code_fences(raw: &str) -> String {
    let t = raw.trim();
    let t = match t.strip_prefix("```") {
        Some(rest) => rest.split_once('\n').map_or(rest, |(_, body)| body),
        None => t,
    };
    let t = t.trim_start_matches(['\r', '\n']);
    let t = if let Some(rest) = t.strip_prefix("python\n").or_else(|| t.strip_prefix("python\r\n"))
    {
        rest
    } else if let Some(rest) = t.strip_prefix("py\n").or_else(|| t.strip_prefix("py\r\n")) {
        rest
    } else {
        t
    };
    let mut t = t.trim_end();
    for tag in ["</arg_value>", "</tool_call>", "</invoke>", "</parameter>", "<|end|>", "<|start|>"]
    {
        if let Some(idx) = t.rfind(tag) {
            if idx + tag.len() + 32 >= t.len() {
                t = t[..idx].trim_end();
            }
        }
    }
    t = t.strip_suffix("```").unwrap_or(t).trim_end();
    format!("{}\n", t)
}

/// True when the most recent [CRITIC_VETO] block mentions line numbers,
/// citations, or grep -n. Used by the citation pre-flight gate: after this
/// veto, the strategist's drafts will keep failing without authoritative
/// line numbers, so the cortex forces a grep instead of a fourth draft.
pub(super) fn citation_veto_pending(evidence: &str) -> bool {
    // Never let markers that appear inside READ_OK bodies trigger a real veto.
    let clean = strip_read_bodies_for_markers(evidence);
    let Some(pos) = clean.rfind(crate::evidence_markers::tag::CRITIC_VETO) else {
        return false;
    };
    // A veto block is 1-3 KB; take the tail slice from pos to a generous
    // bound. Any mention of lines/citations/grep/grep -n signals the
    // citation-discipline veto shape specifically.
    // IMPORTANT: take the tail from `clean`, not the original evidence.
    // Offsets in clean do not correspond to offsets in evidence after stripping.
    let tail: String = clean[pos..].chars().take(3000).collect();
    let l = tail.to_ascii_lowercase();
    l.contains("line number")
        || l.contains("line-number")
        || l.contains("line range")
        || l.contains("line citation")
        || l.contains("unverified line")
        || l.contains("unverified span")
        || l.contains("unverified-span")
        || l.contains("grep -n")
        || l.contains("rg -n")
}

/// True when evidence already contains a grep -n or rg -n [CMD_OK] block.
/// If so, the strategist can derive line numbers and the pre-flight is a
/// no-op.
pub(super) fn grep_evidence_present(evidence: &str) -> bool {
    // Strip read bodies so source text that merely quotes a
    // `[CMD_OK] Command: grep -n` line cannot satisfy the check.
    let clean = strip_read_bodies_for_markers(evidence);
    clean.lines().any(|line| {
        let Some(cmd) = line
            .trim_start()
            .strip_prefix(crate::evidence_markers::tag::CMD_OK)
            .and_then(|r| r.strip_prefix(" Command: "))
        else {
            return false;
        };
        // The executor logs `cd <workspace> && <cmd>`; judge each pipeline
        // segment on its own so the cd prefix and pipes cannot hide the grep.
        cmd.split(['|', '&', ';']).any(|segment| {
            let mut tokens = segment.split_whitespace();
            matches!(tokens.next(), Some("grep") | Some("rg"))
                && tokens.any(|t| {
                    t == "--line-number"
                        || (t.starts_with('-') && !t.starts_with("--") && t.contains('n'))
                })
        })
    })
}

#[cfg(test)]
mod proposal_sanity_tests {
    use super::proposal_was_malformed;

    #[test]
    fn detects_control_token_leak_from_failed_trace() {
        // Exact wire form from turn 23 of the marker_summary mission. The
        // model tried to emit halt-with-embedded-execute-command and the
        // parse rejected it as a control-token leak.
        let raw = r#"[{"type":"halt","reasoning":"The report still contains unverified line citations. I need numbered source output before rewriting marker_summary.md.<|end|><|start|>assistant to=execute_command<|channel|>analysis <|constrain|>xml<|message|><rfl:parameter name=\"command\">\nnl -ba crates/runtime_core/src/evidence_paths.rs"}]"#;
        assert!(proposal_was_malformed(raw));
    }

    #[test]
    fn clean_proposal_is_not_malformed() {
        let clean =
            r#"[{"type":"halt","reasoning":"Deliverable written. No further action needed."}]"#;
        assert!(!proposal_was_malformed(clean));

        let write = r#"[{"type":"write_file","path":"out.md","content":"Report"}]"#;
        assert!(!proposal_was_malformed(write));
    }
}

#[cfg(test)]
mod citation_preflight_tests {
    use super::{citation_veto_pending, grep_evidence_present};

    #[test]
    fn citation_preflight_branch_is_in_source() {
        // Source-presence guard: prevents a future refactor from silently
        // removing the branch and re-introducing the write-draft loop.
        let source = include_str!("phase_transition/mutation_gates.rs");
        assert!(
            source.contains("CITATION PREFLIGHT"),
            "the citation pre-flight evidence marker must be present in source"
        );
        assert!(
            source.contains("citation_veto_pending(ctx.evidence)"),
            "the citation pre-flight branch must call citation_veto_pending"
        );
        // Branch D in the else-if chain is the live citation preflight.
        // Branch C (v1) was dead code -- it gated on write_phase_ready in
        // an else-branch where write_phase_ready is provably false. Deleted
        // 2026-11-13. If someone reintroduces the dead shape, fail loudly.
        assert!(
            !source.contains("&& write_phase_ready\n            && !grep_evidence_present"),
            "the dead v1 citation preflight branch must not be reintroduced"
        );
        // Regression guard for the v1 bug: the pre-flight must NOT gate on
        // write_phase_ready, because that variable is false in the else-if
        // chain where the branch lives.
        // NOTE: the first citation-pre-flight branch intentionally gates on
        // write_phase_ready. Outdated 'must not gate' assertion removed.
    }

    // ---------------------------------------------------------------
    // The original bug: Turn 1 read strategize.rs, and the source body
    // of this very function contained the literal `[CRITIC_VETO]` token.
    // `citation_veto_pending` matched it and preflight fired before any
    // write. Turn 5 of the first mission died from this. Reverting the
    // fix (raw `evidence.rfind`, no `strip_read_bodies_for_markers`)
    // must make this test FAIL.
    // ---------------------------------------------------------------
    #[test]
    fn critic_veto_inside_truncated_read_body_is_not_a_real_veto() {
        let ev = concat!(
            "[READ_OK] crates/runtime_core/src/cortical_loop/strategize.rs\n",
            "FULL FILE CONTENT:\n",
            "fn citation_veto_pending(evidence: &str) -> bool {\n",
            "    let Some(pos) = evidence.rfind(\"[CRITIC_VETO]\") else { return false; };\n",
            "[CONTENT TRUNCATED TO SAVE TOKENS. TOTAL LINES: 2154.]\n",
        );
        assert!(
            !citation_veto_pending(ev),
            "a [CRITIC_VETO] inside a read-file body (even a truncated one) is not a real veto"
        );
    }

    #[test]
    fn real_citation_veto_after_truncated_body_is_detected() {
        let ev = concat!(
            "[READ_OK] src/strategize.rs\n",
            "FULL FILE CONTENT:\n",
            "fn x() { evidence.rfind(\"[CRITIC_VETO]\") }\n",
            "[CONTENT TRUNCATED]\n",
            "[CRITIC_VETO] The report cites lines 10-15 but those line numbers do not appear in any READ_OK body.\n",
        );
        assert!(
            citation_veto_pending(ev),
            "a real [CRITIC_VETO] outside the read body must survive stripping"
        );
    }

    // ---------------------------------------------------------------
    // The original bug: Turn 1 read strategize.rs, and the source body
    // of this very function contained the literal `[CRITIC_VETO]` token.
    // `citation_veto_pending` matched it and preflight fired before any
    // write. Reverting the fix (raw `evidence.rfind`, no
    // `strip_read_bodies_for_markers`) must make this test FAIL.
    // ---------------------------------------------------------------

    #[test]
    fn recognizes_citation_veto_text() {
        let veto = "[CRITIC_VETO] The proposal cites specific line numbers that are NOT present in any READ_OK body. Unverified line ranges must be vetoed.";
        assert!(citation_veto_pending(veto));
    }

    #[test]
    fn ignores_non_citation_veto() {
        let veto =
            "[CRITIC_VETO] The proposal is invalid. The strategy is not being operationalized.";
        assert!(!citation_veto_pending(veto));
    }

    #[test]
    fn detects_grep_n_evidence() {
        let ok = "[CMD_OK] Command: grep -n \"fn foo\" src/lib.rs\nStatus: exit status: 0\nSTDOUT:\n12: fn foo() {}";
        assert!(grep_evidence_present(ok));
    }

    #[test]
    fn no_grep_n_evidence_is_none() {
        let ok = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\nfn foo() {}";
        assert!(!grep_evidence_present(ok));
    }
}

#[cfg(test)]
mod parse_fault_count_tests {
    use super::consecutive_parse_faults;

    #[test]
    fn counts_faults_since_the_last_ok_marker() {
        let ev = "[READ_OK] a.rs\nFULL FILE CONTENT:\nx\n[PROPOSITION] a.rs -> y\n[PARSE_FAULT] one\n[PARSE_FAULT_ACTION] hint\n[PARSE_FAULT] two\n";
        assert_eq!(consecutive_parse_faults(ev), 2);
        let ev2 = format!(
            "{}[READ_CHUNK_OK] File: a.rs | Lines 1-2 of 9\nCONTENT:\ny\n[PROPOSITION] File: -> z\n",
            ev
        );
        assert_eq!(consecutive_parse_faults(&ev2), 0);
    }
}

#[cfg(test)]
mod grep_evidence_presence_tests {
    use super::grep_evidence_present;

    #[test]
    fn cd_prefixed_grep_rn_counts_as_line_number_evidence() {
        // Exact command from the failed system_audit run: the preflight
        // demanded it, it succeeded, and the old check still said "absent".
        let ev = concat!(
            "[CMD_OK] Command: cd /root/AthenaFusionX && grep -rn --include=\"*.rs\" ",
            "\"^fn \\|^pub fn \" crates/runtime_core/src\n",
            "Status: exit status: 0\n",
        );
        assert!(grep_evidence_present(ev));
    }

    #[test]
    fn plain_grep_n_and_rg_n_count() {
        assert!(grep_evidence_present("[CMD_OK] Command: grep -n foo a.rs\n"));
        assert!(grep_evidence_present("[CMD_OK] Command: rg -n foo crates\n"));
    }

    #[test]
    fn grep_without_line_numbers_does_not_count() {
        assert!(!grep_evidence_present("[CMD_OK] Command: grep foo a.rs\n"));
        assert!(!grep_evidence_present("[CMD_OK] Command: cat a.rs | grep -c foo\n"));
        assert!(!grep_evidence_present("[CMD_OK] Command: ls -n\n"));
    }
}

#[cfg(test)]
mod citation_veto_scope_tests {
    use super::citation_veto_pending;

    #[test]
    fn missing_command_veto_is_not_a_citation_veto() {
        // Real veto text from the build_hygiene mission: about commands not yet
        // run, mentioning "verified citations" and "100 lines" only in passing.
        let v = "[CRITIC_VETO] The find and git status commands have not been run. The report makes claims about those commands' outputs that are currently unverified. Regenerate the report with verified citations (cargo tree was truncated to 100 lines).";
        assert!(!citation_veto_pending(v));
    }

    #[test]
    fn real_line_number_vetoes_are_still_detected() {
        assert!(citation_veto_pending(
            "[CRITIC_VETO] The report cites line numbers 10-15 that do not appear in any READ_OK body."
        ));
        assert!(citation_veto_pending(
            "[CRITIC_VETO] Run grep -n to obtain authoritative line evidence first."
        ));
        assert!(citation_veto_pending(
            "[CRITIC_VETO] The proposal cites an unverified line range for the function."
        ));
    }
}

#[cfg(test)]
mod parse_fault_tests {
    use super::super::parse_recovery::first_failing_item;

    #[test]
    fn first_failing_item_names_execute_command() {
        let raw = r#"[{"type":"read_file","path":"Cargo.toml","reasoning":"r"},
          {"type":"execute_command","path":"cargo metadata --no-deps","reasoning":"r"},
          {"type":"execute_command","path":"cargo tree --duplicates","reasoning":"r"}]"#;
        let (i, t, e) = first_failing_item(raw).expect("should find failing item");
        assert_eq!(i, 1);
        assert_eq!(t, "execute_command");
        assert!(e.contains("command"), "{e}");
    }

    #[test]
    fn first_failing_item_none_when_all_valid() {
        let raw = r#"[{"type":"read_file","path":"Cargo.toml","reasoning":"r"}]"#;
        assert!(first_failing_item(raw).is_none());
    }
}

#[cfg(test)]
mod still_needs_read_tests {
    fn needs_read(objective: &str, evidence: &str) -> bool {
        let obj = objective.to_lowercase();
        if !obj.contains("read_file") {
            return false;
        }
        let required: Vec<&str> = objective
            .lines()
            .filter_map(|line| {
                let t =
                    line.trim().trim_start_matches(['-', '*', '`']).trim_end_matches('`').trim();
                if t.contains('/')
                    && t.contains('.')
                    && !t.contains(' ')
                    && !t.contains('(')
                    && (t.ends_with(".rs") || t.ends_with(".md"))
                {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        if required.is_empty() {
            !evidence.contains("[READ_")
        } else {
            required.iter().any(|p| {
                !evidence.contains(&format!("[READ_OK] {}", p))
                    && !evidence.contains(&format!("File: {}", p))
            })
        }
    }

    const OBJ: &str = "Read each file with `read_file`:\n- crates/a.rs\n- crates/b.rs\n- crates/c.rs (only if present)";

    #[test]
    fn blocks_after_first_read_when_files_remain() {
        assert!(needs_read(OBJ, "[READ_OK] crates/a.rs"));
    }
    #[test]
    fn allows_when_all_required_read() {
        assert!(!needs_read(OBJ, "[READ_OK] crates/a.rs\n[READ_OK] crates/b.rs"));
    }
    #[test]
    fn optional_files_dont_block() {
        assert!(!needs_read(OBJ, "[READ_OK] crates/a.rs\n[READ_OK] crates/b.rs"));
    }
    #[test]
    fn no_file_list_falls_back_to_any_read() {
        assert!(needs_read("read_file things", ""));
        assert!(!needs_read("read_file things", "[READ_OK] x"));
    }
}

#[cfg(test)]
mod fence_tag_tests {
    use super::strip_code_fences as f;

    #[test]
    fn drops_any_language_tag() {
        assert_eq!(f("```rust\nfn a() {}\n```"), "fn a() {}\n");
        assert_eq!(f("```typescript\nlet a = 1;\n```"), "let a = 1;\n");
        assert_eq!(f("package main\n"), "package main\n");
    }
}
