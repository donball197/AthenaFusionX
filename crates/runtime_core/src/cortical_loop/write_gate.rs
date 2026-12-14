//! Write-gate helpers: truncation detection and deliverable contract checking.

/// Classify a deliverable body for the WRITE_TRUNCATION gate. Returns
/// (unclosed_fence, dangling_tail, tiny). `semantic` gates the tail/tiny
/// checks on the mission class.
///
/// NOTE (incident plan a6aa2926, 2026-11-29): the previous heuristic
/// required content to END with one of '.', ')', '!', '?', '`', '"'. A
/// mission that mandates its own terminator (e.g. the exact final line
/// `END OF REPORT`) can never satisfy that list, so two complete
/// deliverables were rejected as "cut off mid-sentence". The test is now
/// positive: only tails that dangle mid-structure are flagged.
fn ends_with_dangling_phrase(tail_lower: &str) -> bool {
    const DANGLING_PHRASES: &[&str] = &[
        "like",
        "such as",
        "including",
        "for example",
        "for instance",
        "e.g",
        "i.e",
        "via",
        "contains",
        "cites",
        "equals",
    ];
    DANGLING_PHRASES.iter().any(|p| {
        if tail_lower == *p {
            return true;
        }
        if let Some(prefix) = tail_lower.strip_suffix(p) {
            prefix.chars().next_back().is_some_and(|c| c.is_whitespace() || c == '(')
        } else {
            false
        }
    })
}

pub(super) fn deliverable_truncation_flags(content: &str, semantic: bool) -> (bool, bool, bool) {
    let unclosed_fence = content.matches("```").count() % 2 == 1;
    let tail = content.trim_end();
    let tail_lower = tail.to_ascii_lowercase();
    let last_line = tail.lines().last().unwrap_or("");
    let unclosed_last_line_paren = last_line.matches('(').count() > last_line.matches(')').count();
    let dangling_tail = tail.ends_with(['(', '[', '{', ',', ';', ':', '=', '\\'])
        || tail.ends_with("...")
        || tail_lower.ends_with("e.g.")
        || tail_lower.ends_with("i.e.")
        || ends_with_dangling_phrase(&tail_lower)
        || unclosed_last_line_paren
        || content.matches('`').count() % 2 == 1;
    let truncated_ending = semantic && !tail.is_empty() && dangling_tail;
    let tiny = content.trim().len() < 500 && semantic;
    // A stub under 200 bytes is always suspicious for a semantic deliverable --
    // the model overcorrected after a truncation rejection. Flag it even if
    // `semantic` is false so the gate can reject and request a full report.
    let tiny = tiny || content.trim().len() < 200;
    (unclosed_fence, truncated_ending, tiny)
}

fn expected_numbered_sections(scoped_objective: &str) -> Vec<(usize, String)> {
    let lower = scoped_objective.to_ascii_lowercase();
    if !lower.contains("section")
        && !lower.contains("exact order")
        && !lower.contains("must include")
    {
        return Vec::new();
    }
    let lines: Vec<&str> = scoped_objective.lines().map(str::trim).collect();
    let start_idx = lines
        .iter()
        .position(|l| {
            let ll = l.to_ascii_lowercase();
            ll.contains("section")
                || ll.contains("exact order")
                || ll.contains("must include")
        })
        .unwrap_or(0);
    let mut best_run: Vec<(usize, String)> = Vec::new();
    let mut cur_run: Vec<(usize, String)> = Vec::new();
    let mut expected_num = 1usize;

    for line in &lines[start_idx..] {
        let prefix = format!("{}. ", expected_num);
        if let Some(rest) = line.strip_prefix(&prefix) {
            let label = rest
                .split([':', '(', ';'])
                .next()
                .unwrap_or(rest)
                .trim()
                .trim_matches(['*', '`', ' '])
                .to_string();
            cur_run.push((expected_num, label));
            expected_num += 1;
        } else if !cur_run.is_empty() {
            if cur_run.len() > best_run.len() {
                best_run = std::mem::take(&mut cur_run);
            } else {
                cur_run.clear();
            }
            expected_num = 1;
            if let Some(rest) = line.strip_prefix("1. ") {
                let label = rest
                    .split([':', '(', ';'])
                    .next()
                    .unwrap_or(rest)
                    .trim()
                    .trim_matches(['*', '`', ' '])
                    .to_string();
                cur_run.push((1, label));
                expected_num = 2;
            }
        }
    }
    if cur_run.len() > best_run.len() {
        best_run = cur_run;
    }
    if best_run.len() >= 3 {
        best_run
    } else {
        Vec::new()
    }
}

fn contains_numbered_section_marker(content_lower: &str, num: usize, label: &str) -> bool {
    let label_lower = label.trim().to_ascii_lowercase();
    if label_lower.len() >= 4 && content_lower.contains(&label_lower) {
        return true;
    }
    let needle = format!("{}. ", num);
    content_lower.match_indices(&needle).any(|(idx, _)| {
        idx == 0
            || content_lower[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '#' || c == '*')
    })
}

fn contains_file_line_citation(s: &str) -> bool {
    let b = s.as_bytes();
    for (i, &ch) in b.iter().enumerate() {
        let next_dig = b.get(i + 1).is_some_and(u8::is_ascii_digit);
        if ch != b':' || !next_dig {
            continue;
        }
        let mut j = i;
        let mut steps = 0usize;
        while j > 0 && steps < 8 && b[j - 1].is_ascii_alphanumeric() {
            j -= 1;
            steps += 1;
        }
        if j > 1
            && b[j - 1] == b'.'
            && (1..=6).contains(&steps)
            && b[j].is_ascii_alphabetic()
            && (b[j - 2].is_ascii_alphanumeric()
                || matches!(b[j - 2], b'_' | b'-' | b'/'))
        {
            return true;
        }
    }
    false
}

fn is_num_sec_heading(line: &str, num: usize, label: &str) -> bool {
    let t = line.trim().trim_start_matches(['#', '*', '-', ' ']);
    let lower = t.to_ascii_lowercase();
    let dot = format!("{}.", num);
    let paren = format!("{})", num);
    if lower.starts_with(&dot) || lower.starts_with(&paren) {
        return true;
    }
    let lbl = label.trim().to_ascii_lowercase();
    let has_hash = line.trim_start().starts_with('#');
    has_hash && lbl.len() >= 4 && lower.contains(&lbl)
}

fn sections_asking_file_line(
    src: &str,
    sections: &[(usize, String)],
) -> (Vec<usize>, bool) {
    let mut per_sec = Vec::new();
    let mut global_req = false;
    let mut cur: Option<usize> = None;
    for raw in src.lines() {
        let t = raw.trim();
        for &(num, _) in sections {
            if t.starts_with(&format!("{}. ", num)) {
                cur = Some(num);
                break;
            }
        }
        if t.to_ascii_lowercase().contains("file:line") {
            if let Some(n) = cur {
                if !per_sec.contains(&n) {
                    per_sec.push(n);
                }
            } else {
                global_req = true;
            }
        }
    }
    (per_sec, global_req)
}

pub(super) fn deliverable_contract_defects(objective: &str, content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    let scoped = objective
        .split("\nROOT DIRECTIVE CONTEXT:")
        .next()
        .unwrap_or(objective)
        .split("\nLINEAGE CONTEXT:")
        .next()
        .unwrap_or(objective);
    let scoped_lower = scoped.to_ascii_lowercase();
    let content_trimmed = content.trim_end();
    let line_count = content_trimmed.lines().count();
    if content_trimmed.len() >= 400 && line_count <= 3 {
        let hash_n_note = if content_trimmed.contains("#n") {
            " (replace literal `#n` with real JSON `\\n` newline escapes)"
        } else {
            ""
        };
        defects.push(format!(
            "deliverable collapsed onto {} line(s) for {} bytes{}; format with real Markdown newlines and section headings",
            line_count,
            content_trimmed.len(),
            hash_n_note
        ));
    }

    let terminator_scope =
        scoped.split("\nMANDATORY NODE SUCCESS CRITERIA:").next().unwrap_or(scoped);
    let term_lines: Vec<&str> = terminator_scope.lines().collect();

    for terminator in ["END OF REPORT", "ANALYSIS_OK"] {
        let term_lower = terminator.to_ascii_lowercase();
        let has_directive = |s: &str| {
            let sl = s.to_ascii_lowercase();
            sl.contains("exact line")
                || sl.contains("end the file")
                || sl.contains("end with")
                || sl.contains("ending with")
        };

        let mandated = term_lines.iter().enumerate().any(|(idx, raw_line)| {
            let trimmed = raw_line.trim();
            if trimmed == terminator {
                return true;
            }
            let lower = trimmed.to_ascii_lowercase();
            if let Some(pos) = lower.find(&term_lower) {
                let prefix = &lower[..pos];
                let window_start = prefix.len().saturating_sub(48);
                if has_directive(&prefix[window_start..]) {
                    return true;
                }
                if pos <= 2 && idx > 0 && has_directive(term_lines[idx - 1]) {
                    return true;
                }
            }
            false
        });

        if mandated && !content_trimmed.ends_with(terminator) {
            defects.push(format!("missing mandated terminator `{}` at end of file", terminator));
        }
    }

    let mut section_src = terminator_scope;
    let mut sections = expected_numbered_sections(scoped);
    if sections.is_empty() {
        if let Some(rs) = objective.find("\nROOT DIRECTIVE CONTEXT:") {
            let rt = &objective[rs + "\nROOT DIRECTIVE CONTEXT:".len()..];
            let rp = rt.split("\nLINEAGE CONTEXT:").next().unwrap_or(rt);
            let root_sections = expected_numbered_sections(rp);
            let root_lower = rp.to_ascii_lowercase();
            let shares_deliverable = scoped_lower
                .split_whitespace()
                .map(|w| {
                    w.trim_matches(|c: char| {
                        matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':')
                    })
                })
                .any(|w| {
                    (w.ends_with(".md") || w.ends_with(".txt"))
                        && root_lower.contains(w)
                });
            if !root_sections.is_empty()
                && (shares_deliverable
                    || scoped_lower.contains("synthesize")
                    || scoped_lower.contains("deliverable")
                    || scoped_lower.contains("audit report"))
            {
                sections = root_sections;
                section_src = rp
                    .split("\nMANDATORY NODE SUCCESS CRITERIA:")
                    .next()
                    .unwrap_or(rp);
            }
        }
    }
    let (sec_fl, global_fl) =
        sections_asking_file_line(section_src, &sections);
    if !sections.is_empty() {
        let content_lower = content.to_ascii_lowercase();
        let missing: Vec<String> = sections
            .iter()
            .filter(|(n, l)| {
                !contains_numbered_section_marker(&content_lower, *n, l)
            })
            .map(|(n, l)| format!("{}. {}", n, l))
            .collect();
        if !missing.is_empty() {
            defects.push(format!(
                "missing required section(s): {}",
                missing.join(", ")
            ));
        } else if !sec_fl.is_empty() {
            let doc_lines: Vec<&str> = content.lines().collect();
            let mut starts: Vec<(usize, usize, &str)> = Vec::new();
            for (num, label) in &sections {
                if let Some(idx) = doc_lines
                    .iter()
                    .position(|l| is_num_sec_heading(l, *num, label))
                {
                    starts.push((*num, idx, label.as_str()));
                }
            }
            for &req_num in &sec_fl {
                if let Some(&(_, s_idx, label)) =
                    starts.iter().find(|&&(n, _, _)| n == req_num)
                {
                    let e_idx = starts
                        .iter()
                        .filter(|&&(n, idx, _)| n != req_num && idx > s_idx)
                        .map(|&(_, idx, _)| idx)
                        .min()
                        .unwrap_or(doc_lines.len());
                    let body = doc_lines[s_idx..e_idx].join("\n");
                    if !contains_file_line_citation(&body) {
                        defects.push(format!(
                            "section `{}. {}` asks for `file:line` citations but contains none (cite real `path/file.ext:LINE`)",
                            req_num, label
                        ));
                    }
                }
            }
        }
    }
    if (global_fl || (sections.is_empty() && !sec_fl.is_empty()))
        && !contains_file_line_citation(content)
    {
        defects.push(
            "missing required `file:line` citations (cite real `path/file.ext:LINE`)"
                .to_string(),
        );
    }

    defects
}

/// Extract section headings from a draft report for size-budget guidance.
fn extract_sections(content: &str) -> Vec<String> {
    content
        .lines()
        .filter(|l| {
            let t = l.trim();
            t.starts_with('#')
                || (t.len() > 2 && t.as_bytes()[0].is_ascii_digit() && t.as_bytes()[1] == b'.')
        })
        .map(|l| l.trim().trim_start_matches('#').trim().to_string())
        .take(20)
        .collect()
}

/// Build the size hint for a draft deliverable. When the draft is severely
/// oversized, lists its sections and gives a concrete per-section budget so
/// the model can trim surgically instead of overcorrecting to a stub.
pub(super) fn build_size_hint(content: &str) -> String {
    let content_len = content.len();
    if content_len >= 7000 {
        let sections = extract_sections(content);
        let per_section = if sections.is_empty() {
            String::new()
        } else {
            let budget = 5000 / sections.len().max(1);
            format!(
                "\nYOUR DRAFT HAS {} SECTIONS:\n{}\nPER-SECTION BUDGET: ~{} bytes each (max 3 bullets per section).\n",
                sections.len(),
                sections
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("[{}] {}", i + 1, s))
                    .collect::<Vec<_>>()
                    .join("\n"),
                budget
            )
        };
        format!(
            "CRITICAL: Your draft ({} bytes) hit the ~8,000-byte single tool-call ceiling and was CUT OFF by the substrate before completing. This will keep failing.\n\
             HARD REQUIREMENT: the ENTIRE report including END OF REPORT must be under 5,500 bytes.\n\
             {}\
             To achieve this: (1) each numbered section = max 3 bullet points; (2) no tables; (3) no repeated context; (4) cite symbols inline like `fn_name` at file.rs not full paths; (5) cut section 7 to a single sentence listing unverified items.\n\
             Do NOT respond with a stub or summary -- write the FULL report at the reduced size.\n",
            content_len,
            per_section
        )
    } else if content_len >= 5500 {
        format!(
            "WARNING: Your draft is {} bytes. Reports over 5,500 bytes risk truncation by the tool-call substrate. Reduce to under 5,000 bytes.\n",
            content_len
        )
    } else if content_len < 200 {
        format!("Your draft is only {} bytes -- this looks like a stub. Do NOT write a stub after a truncation rejection. Write the FULL report at 2,500-5,000 bytes with every required section and the mandated terminator.\n", content_len)
    } else {
        String::new()
    }
}

/// Build the rejection observation for a truncated/incomplete deliverable.
pub(super) fn build_rejection_observation(
    path: &str,
    content: &str,
    reason: &str,
    size_hint: &str,
) -> String {
    format!(
        "[WRITE_TRUNCATION] write_file `{}` rejected: content is {} bytes{}.\n\
         {}\
         The deliverable must include every required section and end cleanly with any mission-mandated terminator (such as END OF REPORT).\n\
         Format with Markdown \\n newlines, and use backticks (`) instead of double quotes (\") for literal phrases inside prose so JSON tool arguments do not truncate.\n\
         Re-emit the entire file in one call.\n",
        path,
        content.len(),
        reason,
        size_hint
    )
}

#[cfg(test)]
mod write_truncation_gate_tests {
    use super::deliverable_truncation_flags;

    fn long_report(terminator: &str) -> String {
        format!(
            "# Audit\n\n{}\n\n{}\n",
            "All required files were read in full and every claim was verified against the source text. "
                .repeat(8),
            terminator
        )
    }

    #[test]
    fn mandated_end_of_report_terminator_is_complete() {
        let content = long_report("END OF REPORT");
        assert_eq!(deliverable_truncation_flags(&content, true), (false, false, false));
    }

    #[test]
    fn sentence_terminated_report_is_complete() {
        let content = long_report("All checks passed.");
        assert_eq!(deliverable_truncation_flags(&content, true), (false, false, false));
    }

    #[test]
    fn dangling_punctuation_is_truncated() {
        let content = long_report("let x =");
        let (fence, ending, tiny) = deliverable_truncation_flags(&content, true);
        assert!(!fence && ending && !tiny);
    }

    #[test]
    fn unclosed_fence_is_flagged() {
        let content =
            format!("{}\n```rust\nfn main() {{}}", long_report("END OF REPORT").trim_end());
        assert!(deliverable_truncation_flags(&content, true).0);
    }

    #[test]
    fn unbalanced_backticks_flag_tail() {
        let content = long_report("Uses `symbol oddly");
        assert!(deliverable_truncation_flags(&content, true).1);
    }

    #[test]
    fn tiny_semantic_report_is_flagged() {
        assert!(deliverable_truncation_flags("done.", true).2);
    }

    #[test]
    fn tiny_non_semantic_is_allowed() {
        // Over 200 bytes but under 500: non-semantic content passes the
        // tiny check. Under 200 is flagged as a stub regardless of semantic.
        let content = "done. ".repeat(40);
        assert_eq!(deliverable_truncation_flags(&content, false), (false, false, false));
    }

    #[test]
    fn stub_under_200_bytes_flagged_even_non_semantic() {
        assert!(deliverable_truncation_flags("done.", false).2);
    }

    #[test]
    fn dangling_phrases_like_cutoff_is_flagged() {
        let content = long_report("forces a halt when [CRITIC_VETO] contains phrases like ");
        let (fence, ending, tiny) = deliverable_truncation_flags(&content, true);
        assert!(!fence);
        assert!(ending, "expected `phrases like ` cutoff to be flagged");
        assert!(!tiny);
    }

    #[test]
    fn deliverable_contract_defects_catches_missing_sections_and_terminator() {
        let obj = "Write report to out.md.\nRequired report sections in exact order:\n1. Completion decision functions: details\n2. Evidence flow: details\n3. Bypass paths: details\n4. Verified defects: details\nEnd the file with the exact line:\nEND OF REPORT";
        let truncated = "1. Completion decision functions: ok\n2. Evidence flow: ok\n3. Bypass paths: stopped at phrases like ";
        let defects = super::deliverable_contract_defects(obj, truncated);
        assert!(defects.iter().any(|d| d.contains("END OF REPORT")), "{defects:?}");
        assert!(defects.iter().any(|d| d.contains("4. Verified defects")), "{defects:?}");

        let complete = "1. Completion decision functions: ok\n2. Evidence flow: ok\n3. Bypass paths: ok\n4. Verified defects: ok\nEND OF REPORT";
        assert!(super::deliverable_contract_defects(obj, complete).is_empty());
    }

    #[test]
    fn deliverable_contract_defects_inherits_numbered_sections_from_root_for_synthesis() {
        let synth_obj = "Synthesize gathered evidence into mission_01_completion_audit.md. End the file with 'END OF REPORT'.\n\nROOT DIRECTIVE CONTEXT:\nWrite mission_01_completion_audit.md.\nRequired report sections in exact order:\n1. Completion decision functions: details\n2. Evidence flow: details\n3. Bypass paths: details\n4. Verified defects: details\nLINEAGE CONTEXT:\n[READ_OK] x.rs";
        let missing_sec4 = "1. Completion decision functions: ok\n2. Evidence flow: ok\n3. Bypass paths: ok\nEND OF REPORT";
        let defects = super::deliverable_contract_defects(synth_obj, missing_sec4);
        assert!(defects.iter().any(|d| d.contains("4. Verified defects")), "{defects:?}");
    }

    #[test]
    fn deliverable_contract_defects_rejects_collapsed_single_line_report() {
        let obj = "Write mission_01_completion_audit.md.\nRequired report sections in exact order:\n1. Completion decision functions: details\n2. Evidence flow: details\n3. Bypass paths: details\n4. Verified defects: details\nEnd the file with the exact line:\nEND OF REPORT";
        let single_line = format!(
            "1. Completion decision functions: {} 2. Evidence flow: ok 3. Bypass paths: ok 4. Verified defects: ok END OF REPORT",
            "detail ".repeat(70)
        );
        let defects = super::deliverable_contract_defects(obj, &single_line);
        assert!(defects.iter().any(|d| d.contains("collapsed onto 1 line(s)")), "{defects:?}");
    }

    #[test]
    fn end_of_report_with_analysis_ok_criteria_does_not_mandate_analysis_ok_terminator() {
        let obj = "Synthesize the audit into mission_01_completion_audit.md, ending with the exact line END OF REPORT.\n\nMANDATORY NODE SUCCESS CRITERIA:\nANALYSIS_OK\nWRITE_OK:mission_01_completion_audit.md";
        let complete = "1. Completion decision functions: ok\nEND OF REPORT";
        assert!(super::deliverable_contract_defects(obj, complete).is_empty());
    }

    #[test]
    fn deliverable_contract_defects_enforces_file_line_per_section() {
        let obj = concat!(
            "Synthesize into out.md. The report must include:\n",
            "1. Files inspected: list files.\n",
            "2. Mechanism comparison: modeled in code (file:line).\n",
            "3. Concrete failure scenarios: file:line evidence.\n",
            "End with: END OF REPORT"
        );
        let miss3 = concat!(
            "## 1. Files Inspected\n- a.rs\n",
            "## 2. Mechanism Comparison\n- `verifier.rs:255`\n",
            "## 3. Concrete Failure Scenarios\n- `critic.rs` gap\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(obj, miss3);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].contains("3. Concrete failure scenarios"));
        let ok = concat!(
            "## 1. Files Inspected\n- a.rs\n",
            "## 2. Mechanism Comparison\n- `verifier.rs:255`\n",
            "## 3. Concrete Failure Scenarios\n- `critic.rs:118`\n",
            "END OF REPORT"
        );
        assert!(super::deliverable_contract_defects(obj, ok).is_empty());
        assert!(!super::contains_file_line_citation("127.0.0.1:8080"));
        assert!(!super::contains_file_line_citation("file.rs:line"));
    }
}
