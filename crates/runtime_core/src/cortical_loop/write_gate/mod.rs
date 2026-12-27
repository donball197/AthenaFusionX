//! Write-gate helpers: truncation detection and deliverable contract checking.

mod citation_gate;
mod diff_gate;
mod truncation_gate;

pub(crate) use diff_gate::normalize_diff_hunk_headers;
pub(in crate::cortical_loop) use truncation_gate::{
    build_rejection_observation, build_size_hint, deliverable_truncation_flags,
};

fn is_section_list_intro(ll: &str) -> bool {
    ll.contains("section")
        || ll.contains("exact order")
        || ll.contains("in order")
        || ll.contains("must include")
        || ll.contains("must contain")
        || ((ll.contains(".md") || ll.contains(".txt") || ll.contains("report"))
            && (ll.contains("containing")
                || ll.contains("contain")
                || ll.contains("with:")
                || ll.contains("following")))
}

fn expected_numbered_sections(scoped_objective: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = scoped_objective.lines().map(str::trim).collect();
    let Some(start_idx) = lines.iter().position(|l| is_section_list_intro(&l.to_ascii_lowercase()))
    else {
        return Vec::new();
    };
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

fn contains_numbered_section_marker(content: &str, num: usize, label: &str) -> bool {
    let label_lower = label.trim().to_ascii_lowercase();
    content.lines().any(|line| {
        if is_num_sec_heading(line, num, label) {
            return true;
        }
        if label_lower.len() >= 4 {
            let t = line.trim().trim_start_matches(['#', '*', '-', ' ']);
            return t.to_ascii_lowercase().starts_with(&label_lower);
        }
        false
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
            && (b[j - 2].is_ascii_alphanumeric() || matches!(b[j - 2], b'_' | b'-' | b'/'))
        {
            return true;
        }
    }
    false
}

pub(super) fn is_num_sec_heading(line: &str, num: usize, label: &str) -> bool {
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

fn sections_asking_file_line(src: &str, sections: &[(usize, String)]) -> (Vec<usize>, bool) {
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

fn mandates_terminator(src: &str, terminator: &str) -> bool {
    let term_lines: Vec<&str> = src.lines().collect();
    let term_lower = terminator.to_ascii_lowercase();
    let has_dir = |s: &str| {
        let sl = s.to_ascii_lowercase();
        sl.contains("exact line")
            || sl.contains("end the file")
            || sl.contains("end with")
            || sl.contains("ending with")
    };
    term_lines.iter().enumerate().any(|(idx, raw_line)| {
        let trimmed = raw_line.trim();
        if trimmed == terminator {
            return true;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(&term_lower) {
            let prefix = &lower[..pos];
            let ws = prefix.len().saturating_sub(48);
            if has_dir(&prefix[ws..]) {
                return true;
            }
            if pos <= 2 && idx > 0 && has_dir(term_lines[idx - 1]) {
                return true;
            }
        }
        false
    })
}

fn inherited_root_scope<'a>(objective: &'a str, scoped_lower: &str) -> Option<&'a str> {
    let rs = objective.find("\nROOT DIRECTIVE CONTEXT:")?;
    let rt = &objective[rs + "\nROOT DIRECTIVE CONTEXT:".len()..];
    let rp = rt.split("\nLINEAGE CONTEXT:").next().unwrap_or(rt);
    let root_lower = rp.to_ascii_lowercase();
    let shares_deliv = scoped_lower
        .split_whitespace()
        .map(|w| {
            let t = w.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':'));
            t.strip_prefix("write_ok:").unwrap_or(t)
        })
        .any(|w| (w.ends_with(".md") || w.ends_with(".txt")) && root_lower.contains(w));
    if shares_deliv
        || scoped_lower.contains("synthesize")
        || scoped_lower.contains("deliverable")
        || scoped_lower.contains("audit report")
    {
        Some(rp)
    } else {
        None
    }
}

fn check_section_and_citation_requirements(
    content: &str,
    section_src: &str,
    sections: &[(usize, String)],
    defects: &mut Vec<String>,
) {
    let (sec_fl, global_fl) = sections_asking_file_line(section_src, sections);
    if !sections.is_empty() {
        let missing: Vec<String> = sections
            .iter()
            .filter(|(n, l)| !contains_numbered_section_marker(content, *n, l))
            .map(|(n, l)| format!("{}. {}", n, l))
            .collect();
        if !missing.is_empty() {
            defects.push(format!("missing required section(s): {}", missing.join(", ")));
        } else if !sec_fl.is_empty() {
            let doc_lines: Vec<&str> = content.lines().collect();
            let mut starts: Vec<(usize, usize, &str)> = Vec::new();
            for (num, label) in sections {
                if let Some(idx) = doc_lines.iter().position(|l| is_num_sec_heading(l, *num, label))
                {
                    starts.push((*num, idx, label.as_str()));
                }
            }
            for &req_num in &sec_fl {
                if let Some(&(_, s_idx, label)) = starts.iter().find(|&&(n, _, _)| n == req_num) {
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
            "missing required `file:line` citations (cite real `path/file.ext:LINE`)".to_string(),
        );
    }
}

pub(in crate::cortical_loop) fn deliverable_contract_defects(
    objective: &str,
    content: &str,
) -> Vec<String> {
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
    let root_scope = inherited_root_scope(objective, &scoped_lower);
    let root_term_scope =
        root_scope.map(|rp| rp.split("\nMANDATORY NODE SUCCESS CRITERIA:").next().unwrap_or(rp));

    for terminator in ["END OF REPORT", "ANALYSIS_OK"] {
        let mandated = mandates_terminator(terminator_scope, terminator)
            || root_term_scope.is_some_and(|rp| mandates_terminator(rp, terminator));
        if mandated && !content_trimmed.ends_with(terminator) {
            defects.push(format!("missing mandated terminator `{}` at end of file", terminator));
        }
    }

    let mut section_src = terminator_scope;
    let mut sections = expected_numbered_sections(scoped);
    if sections.is_empty() {
        if let Some(rp) = root_scope {
            let root_sections = expected_numbered_sections(rp);
            if !root_sections.is_empty() {
                sections = root_sections;
                section_src = rp.split("\nMANDATORY NODE SUCCESS CRITERIA:").next().unwrap_or(rp);
            }
        }
    }
    check_section_and_citation_requirements(content, section_src, &sections, &mut defects);

    if !content.trim().is_empty() {
        citation_gate::check_cited_file_lines_on_disk(objective, content, &mut defects);
        citation_gate::check_inspected_source_coverage(objective, content, &sections, &mut defects);
        diff_gate::check_minimal_diff_requirement(objective, content, &mut defects);
    }

    defects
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

    #[test]
    fn write_ok_token_and_containing_inherit_file_line_gate() {
        let obj = concat!(
            "OBJECTIVE: Read and analyze completion_engine.rs.\n",
            "MANDATORY NODE SUCCESS CRITERIA:\n",
            "- WRITE_OK:audit_report.md\n\n",
            "ROOT DIRECTIVE CONTEXT:\n",
            "Write `audit_report.md` containing:\n",
            "1. Files inspected.\n",
            "2. Mechanism comparison (`file:line`).\n",
            "3. Concrete failure scenarios (`file:line`).\n",
            "End with: `END OF REPORT`"
        );
        let bad = concat!(
            "## 1. Files Inspected\n- completion_engine.rs\n",
            "## 2. Mechanism Comparison\n- No line citation.\n",
            "## 3. Concrete Failure Scenarios\n- No line citation.\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(obj, bad);
        assert_eq!(d.len(), 2, "{d:?}");
        let no_term = bad.strip_suffix("END OF REPORT").unwrap();
        let d2 = super::deliverable_contract_defects(obj, no_term);
        assert_eq!(d2.len(), 3, "{d2:?}");
        assert!(d2.iter().any(|x| x.contains("terminator")), "{d2:?}");
    }

    #[test]
    fn validates_real_file_line_proximity_and_inspected_coverage() {
        let tmp = std::env::temp_dir().join("wg_real_src_test.rs");
        let mut lines = vec!["// header".to_string(); 145];
        lines[138] = "pub fn target_gate() {}".to_string();
        std::fs::write(&tmp, lines.join("\n")).unwrap();
        let tp = tmp.to_string_lossy().to_string();

        let obj = concat!(
            "Read in full:\n",
            "- src/a.rs\n- src/b.rs\n- src/c.rs\n\n",
            "Write report containing:\n",
            "1. Files inspected.\n",
            "2. Mechanism (`file:line`).\n",
            "3. Failures (`file:line`).\n",
            "End with: `END OF REPORT`"
        );
        let bad = format!(
            concat!(
                "## 1. Files Inspected\n- src/a.rs\n- src/b.rs\n",
                "- src/c.rs\n",
                "## 2. Mechanism\n- `target_gate` (`{tp}:105`) on `src/a.rs`",
                "\n",
                "## 3. Failures\n- `target_gate` (`{tp}:139`) on `src/a.rs`",
                "\nEND OF REPORT"
            ),
            tp = tp
        );
        let d = super::deliverable_contract_defects(obj, &bad);
        assert!(d.iter().any(|x| x.contains("line 139")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("src/b.rs")), "{d:?}");

        let ok = format!(
            concat!(
                "## 1. Files Inspected\n- src/a.rs\n- src/b.rs\n",
                "- src/c.rs\n",
                "## 2. Mechanism\n- `target_gate` (`{tp}:139`) in ",
                "`src/a.rs`, `src/b.rs`\n",
                "## 3. Failures\n- `target_gate` (`{tp}:139`) in `src/c.rs`",
                "\nEND OF REPORT"
            ),
            tp = tp
        );
        assert!(super::deliverable_contract_defects(obj, &ok).is_empty());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn resolves_short_cited_paths_via_known_sources() {
        let dir = std::env::temp_dir().join(format!("af_short_cite_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("short_target_mod.rs");
        let mut src = String::new();
        for _ in 0..139 {
            src.push_str("// filler\n");
        }
        src.push_str("pub fn short_cite_fn() {}\n");
        std::fs::write(&file, &src).unwrap();
        let fp = file.display().to_string();
        let obj = format!(
            concat!(
                "Read in full:\n- {fp}\n\n",
                "Synthesize into out.md:\n",
                "1. Mechanism comparison (file:line).\n",
                "END OF REPORT"
            ),
            fp = fp
        );
        let bad = concat!(
            "## 1. Mechanism Comparison\n",
            "- `short_cite_fn` (`short_target_mod.rs:20`)\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(&obj, bad);
        assert!(d.iter().any(|x| x.contains("line 20") && x.contains("140")), "{d:?}");
        let ok = concat!(
            "## 1. Mechanism Comparison\n",
            "- `short_cite_fn` (`short_target_mod.rs:140`)\n",
            "END OF REPORT"
        );
        assert!(super::deliverable_contract_defects(&obj, ok).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn must_contain_in_order_parses_sections_and_rejects_prose() {
        let obj = concat!(
            "`mission_05_reliability_defect.md` must contain, in order:\n",
            "1. Root cause (`file:line`).\n",
            "2. Supporting code evidence.\n",
            "3. Trigger conditions & why safeguards fail.\n",
            "4. Reproduction path.\n",
            "End with the exact line: END OF REPORT"
        );
        let three_sec = concat!(
            "### 1. Binary Path\nRoot cause noted in prose.\n",
            "### 2. Execution\nEvidence in prose.\n",
            "### 3. State\nReproduction path skipped.\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(obj, three_sec);
        assert!(d.iter().any(|x| x.contains("4. Reproduction path")), "{d:?}");
        let ok = concat!(
            "1. Root cause\n`a.rs:10`\n",
            "2. Supporting code evidence\n`a.rs:10`\n",
            "3. Trigger conditions\nDetails\n",
            "4. Reproduction path\nSteps\n",
            "END OF REPORT"
        );
        assert!(super::deliverable_contract_defects(obj, ok).is_empty());
    }

    #[test]
    fn allows_citation_inside_multiline_fn_block_only() {
        let tmp = std::env::temp_dir().join("wg_block_span_test.rs");
        let mut lines = vec!["// filler".to_string(); 120];
        lines[10] = "pub fn long_fn() {".to_string();
        lines[60] = "    let x = 1;".to_string();
        lines[80] = "}".to_string();
        lines[105] = "pub fn other_fn() {}".to_string();
        std::fs::write(&tmp, lines.join("\n")).unwrap();
        let tp = tmp.to_string_lossy().to_string();
        let obj = format!(
            concat!(
                "Read in full:\n- {tp}\nWrite report:\n",
                "1. Root (`file:line`).\nEND OF REPORT"
            ),
            tp = tp
        );
        let inside = format!("1. Root\n- `long_fn` at `{tp}:61`\nEND OF REPORT");
        assert!(super::deliverable_contract_defects(&obj, &inside).is_empty());
        let out = format!("1. Root\n- `long_fn` at `{tp}:106`\nEND OF REPORT");
        let d = super::deliverable_contract_defects(&obj, &out);
        assert!(d.iter().any(|x| x.contains("not near line 106")), "{d:?}");
        let _ = std::fs::remove_file(&tmp);
    }
}
