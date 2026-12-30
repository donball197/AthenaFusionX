
use super::*;

// ---- Claim-vs-source conflict checks for report artifacts ----
fn claim_ticked_idents(s: &str) -> Vec<String> {
    s.split('`')
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .filter_map(|(_, p)| {
            let last = p.rsplit("::").next().unwrap_or(p);
            let ok = last.len() >= 4
                && last.contains('_')
                && last.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if ok {
                Some(last.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn claim_extract_tests(evidence: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = evidence.lines().collect();
    let mut tests = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[test]" {
            let mut j = i + 1;
            while j < lines.len() && j < i + 4 {
                if let Some(rest) = lines[j].trim_start().strip_prefix("fn ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let mut body = String::new();
                    let mut k = j;
                    let mut brace_depth: isize = 0;
                    let mut saw_open_brace = false;
                    while k < lines.len() && k < j + 40 && !(k > j && lines[k].trim() == "#[test]")
                    {
                        let t = lines[k].trim_start();
                        if k > j
                            && (t.starts_with(crate::evidence_markers::tag::READ_OK)
                                || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                                || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                                || t.starts_with(crate::evidence_markers::tag::SEARCH_PREFIX)
                                || t.starts_with(crate::evidence_markers::tag::PROPOSITION)
                                || t.starts_with(crate::evidence_markers::tag::HALT_PREFIX)
                                || t.starts_with("FULL FILE CONTENT:")
                                || t.starts_with("ARTIFACT CONTENT ("))
                        {
                            break;
                        }
                        body.push_str(lines[k]);
                        body.push('\n');
                        for ch in lines[k].chars() {
                            if ch == '{' {
                                brace_depth += 1;
                                saw_open_brace = true;
                            } else if ch == '}' {
                                brace_depth -= 1;
                            }
                        }
                        if saw_open_brace && brace_depth <= 0 {
                            break;
                        }
                        k += 1;
                    }
                    if !name.is_empty() {
                        tests.push((name, body));
                    }
                    break;
                }
                j += 1;
            }
        }
        i += 1;
    }
    tests
}

/// Conflicts between a report's claims and the source evidence:
/// (a) root-cause symbol is exercised by an existing test the report never cites;
/// (b) report says a field is never stored/set, but evidence assigns it.
fn has_unnegated_rewrite_kw(line: &str) -> bool {
    const REWRITE_KWS: &[&str] = &[
        "update ",
        "modify ",
        "rewrite ",
        "change ",
        "remove ",
        "delete ",
        "fix `",
        "codifying the defect",
        "flawed",
        "reconcile ",
        "alter ",
        "adapt ",
    ];
    const NEGATIONS: &[&str] = &[
        "do not ",
        "don't ",
        "does not ",
        "doesn't ",
        "should not ",
        "shouldn't ",
        "must not ",
        "mustn't ",
        "will not ",
        "won't ",
        "cannot ",
        "can't ",
        "never ",
        "without ",
        "avoid ",
        "no ",
        "not ",
    ];
    for &kw in REWRITE_KWS {
        let mut from = 0usize;
        while let Some(rel) = line[from..].find(kw) {
            let idx = from + rel;
            let prev_ok = line[..idx]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
            if prev_ok {
                let clause_start = line[..idx]
                    .rfind([';', ',', '.', '—', '\n'])
                    .map_or(0, |p| p + line[p..].chars().next().map_or(1, char::len_utf8));
                let prefix = line[clause_start..idx].trim_start();
                let negated = NEGATIONS.iter().any(|neg| {
                    prefix.ends_with(neg) || (prefix.len() <= 24 && prefix.contains(neg))
                });
                if !negated {
                    return true;
                }
            }
            from = idx + kw.len();
        }
    }
    false
}

fn has_diff_patch_hunk(content: &str) -> bool {
    let mut in_diff = false;
    let mut saw_change = false;
    for raw in content.lines() {
        let t = raw.trim_start();
        if t.starts_with("```") {
            let lang = t.trim_start_matches('`').trim();
            if in_diff {
                if saw_change {
                    return true;
                }
                in_diff = false;
            } else if lang.eq_ignore_ascii_case("diff") {
                in_diff = true;
                saw_change = false;
            }
            continue;
        }
        if in_diff
            && ((t.starts_with('+') && !t.starts_with("+++"))
                || (t.starts_with('-') && !t.starts_with("---")))
        {
            saw_change = true;
        }
    }
    false
}

fn self_contradicts_intended_design(content: &str) -> Option<&'static str> {
    if content.contains("NO_DEFECT") || !has_diff_patch_hunk(content) {
        return None;
    }
    const AFFIRM: &[&str] = &[
        "is the intended design",
        "is intended design",
        "is the intended behavior",
        "works as intended",
        "functioning as intended",
        "not a reliability defect",
        "not a genuine defect",
        "no genuine defect",
    ];
    const NEG: &[&str] = &[
        "not the intended",
        "isn't the intended",
        "not intended",
        "does not work as intended",
        "doesn't work as intended",
        "never intended",
    ];
    const CONCESSIVE: &[&str] = &["while ", "although ", "even though ", "whereas "];
    for raw in content.lines() {
        let low = raw.to_ascii_lowercase();
        for &phrase in AFFIRM {
            let Some(pos) = low.find(phrase) else { continue };
            let pre = &low[..pos];
            if NEG.iter().any(|n| pre.contains(n)) {
                continue;
            }
            let head = pre.trim_start();
            if CONCESSIVE.iter().any(|c| head.starts_with(c)) {
                continue;
            }
            let post = &low[pos + phrase.len()..];
            if post.contains(", but ") || post.contains("however") {
                continue;
            }
            return Some(phrase);
        }
    }
    None
}

fn extract_read_source_norm(evidence: &str) -> String {
    let mut out = Vec::new();
    let mut in_read = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::READ_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_FUNCTION_OK)
        {
            in_read = true;
            continue;
        }
        if t.starts_with('[')
            && t.find(']').is_some_and(|i| {
                i >= 3
                    && t[1..i].chars().all(|c| {
                        c.is_ascii_uppercase()
                            || c.is_ascii_digit()
                            || matches!(c, '_' | ' ' | '-' | ':')
                    })
            })
        {
            in_read = false;
            continue;
        }
        if in_read {
            if t == "FULL FILE CONTENT:"
                || t.starts_with("DIRECTORY LISTING:")
                || t.starts_with("ENTRIES:")
            {
                continue;
            }
            let stripped = t
                .split_once(" | ")
                .filter(|(num, _)| {
                    !num.is_empty() && num.trim().chars().all(|c| c.is_ascii_digit())
                })
                .map(|(_, rest)| rest)
                .unwrap_or(line);
            out.push(stripped);
        }
    }
    out.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Quoted function signatures in `report` that are not substrings of READ_* source.
pub fn quoted_signature_conflicts(report: &str, evidence: &str) -> Vec<String> {
    let norm_read = extract_read_source_norm(evidence);
    if norm_read.is_empty() {
        return Vec::new();
    }
    let rustc_err_split = format!("{} Command: rustc ", crate::evidence_markers::tag::CMD_ERR);
    let norm_err = evidence
        .split(&rustc_err_split)
        .skip(1)
        .filter(|b| !b.lines().next().unwrap_or("").contains(['>', '|', ';', '&']))
        .flat_map(|b| {
            b.lines().take_while(|l| {
                !l.starts_with('[') || l.starts_with(crate::evidence_markers::tag::ACTION_FAILED)
            })
        })
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    const SIG_PREFIXES: &[&str] = &[
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "async fn ",
        "pub async fn ",
        "def ",
        "async def ",
        "function ",
        "export function ",
        "export async function ",
        "func ",
    ];
    let mut out = Vec::new();
    for span in report.split('`').skip(1).step_by(2) {
        let s = span.trim();
        if s.len() > 160 || s.contains("...") || !s.contains('(') || !s.contains(')') {
            continue;
        }
        if !SIG_PREFIXES.iter().any(|p| s.starts_with(p)) {
            continue;
        }
        let header = s.split('{').next().unwrap_or(s).trim();
        let header = if header.starts_with("def ") || header.starts_with("async def ") {
            if let Some(rp) = header.find(')') {
                match header[rp..].find(':') {
                    Some(colon) => header[..=rp + colon].trim(),
                    None => header,
                }
            } else {
                header
            }
        } else {
            header
        };
        let norm_sig = header.split_whitespace().collect::<Vec<_>>().join(" ");
        if norm_sig.len() >= 8 && !norm_read.contains(&norm_sig) && !norm_err.contains(&norm_sig) {
            let msg = format!("quoted signature `{}` does not match any READ_OK source text", s);
            if !out.contains(&msg) {
                out.push(msg);
            }
        }
    }
    out
}

fn extract_defect_claim_section(content: &str) -> String {
    let mut headings: Vec<(usize, String)> = Vec::new();
    let (mut offset, mut in_fence) = (0usize, false);
    for line in content.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            let after_h = t.trim_start_matches('#').trim_start();
            let mut ch = after_h.chars();
            if ch.next().is_some_and(|c| c.is_ascii_digit())
                && (ch.as_str().starts_with('.') || ch.as_str().starts_with(')'))
            {
                headings.push((offset, after_h.to_ascii_lowercase()));
            }
        }
        offset += line.len();
    }
    if let Some((i, (start, _))) = headings.iter().enumerate().find(|(_, (_, h))| {
        h.contains("root cause")
            || h.contains("root-cause")
            || h.contains("defect")
            || h.contains("bug")
    }) {
        let end = headings.get(i + 1).map_or(content.len(), |(e, _)| *e);
        return content[*start..end].to_string();
    }
    let root_end =
        content.find("\n2.").or_else(|| content.find("\n## 2")).or_else(|| content.find("\n2)"));
    root_end.map_or_else(|| content.chars().take(1500).collect(), |e| content[..e].to_string())
}

pub fn write_report_claim_conflicts(path: &str, content: &str, evidence: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if !is_report_artifact(path) {
        return out;
    }
    out.extend(quoted_signature_conflicts(content, evidence));
    out.extend(pass_count_conflicts(content, evidence));

    // (a) test contradiction: scope to explicit defect/root-cause section when present.
    let root: String = extract_defect_claim_section(content);
    let tests = claim_extract_tests(evidence);

    // (c) Reject claims that classify an explicitly unit-tested invariant as a defect
    //     by proposing to update/modify/rewrite/remove that passing test (unless NO_DEFECT).
    let lower = content.to_ascii_lowercase();
    if !content.contains("NO_DEFECT") {
        let mut touched_tests: Vec<&str> = Vec::new();
        for (name, _) in &tests {
            if !content.contains(name.as_str()) {
                continue;
            }
            let nl = name.to_ascii_lowercase();
            let mut search_from = 0usize;
            while let Some(rel) = lower[search_from..].find(&nl) {
                let idx = search_from + rel;
                let line_start = lower[..idx].rfind('\n').map_or(0, |p| p + 1);
                let line_end = lower[idx..].find('\n').map_or(lower.len(), |p| idx + p);
                let line = &lower[line_start..line_end];
                let rewrites_test = has_unnegated_rewrite_kw(line);
                if rewrites_test && !touched_tests.contains(&name.as_str()) {
                    touched_tests.push(name.as_str());
                    break;
                }
                search_from = idx + nl.len();
            }
        }
        for name in touched_tests {
            let msg = format!(
                "report proposes altering/invalidating existing passing test `{}` as a defect instead of respecting tested invariants",
                name
            );
            if !out.contains(&msg) {
                out.push(msg);
            }
        }
    }

    let defect_idents =
        if root.contains("NO_DEFECT") { Vec::new() } else { claim_ticked_idents(&root) };
    for ident in defect_idents {
        let call = format!("{}(", ident);
        let hits: Vec<_> = tests
            .iter()
            .filter(|(name, body)| name.contains(&ident) || body.contains(&call))
            .collect();
        if hits.iter().any(|(name, _)| content.contains(name.as_str())) {
            continue;
        }
        if let Some((name, _)) = hits.first() {
            let msg = format!(
                "root-cause symbol `{}` is exercised by existing test `{}` which the report does not cite",
                ident, name
            );
            if !out.contains(&msg) {
                out.push(msg);
            }
        }
    }

    // (b) never-stored claims vs assignments in source
    const PHRASES: [&str; 14] = [
        "never stored",
        "not stored",
        "never stores",
        "does not store",
        "doesn't store",
        "fails to store",
        "never persisted",
        "not persisted",
        "never captured",
        "fails to capture",
        "never propagated",
        "not propagated",
        "never set",
        "never updated",
    ];
    for line in content.lines() {
        let low = line.to_lowercase();
        if !PHRASES.iter().any(|p| low.contains(p)) {
            continue;
        }
        for ident in claim_ticked_idents(line) {
            let needle = format!(".{} = ", ident);
            if let Some(src) =
                evidence.lines().find(|l| l.contains(&needle) && l.trim_end().ends_with(';'))
            {
                let snippet: String = src.trim().chars().take(100).collect();
                let msg = format!(
                    "report claims `{}` is never stored/set, but source assigns it: `{}`",
                    ident, snippet
                );
                if !out.contains(&msg) {
                    out.push(msg);
                }
            }
        }
    }
    if let Some(phrase) = self_contradicts_intended_design(content) {
        let msg = format!(
            "report proposes a diff patch while also concluding existing behavior `{}` (contradictory defect claim; either report NO_DEFECT or report a genuine defect)",
            phrase
        );
        if !out.contains(&msg) {
            out.push(msg);
        }
    }
    out.truncate(3);
    out
}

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

fn passed_counts(text: &str) -> Vec<u64> {
    let lower = text.to_ascii_lowercase();
    let raw: Vec<&str> = lower.split_whitespace().collect();
    let w: Vec<&str> =
        raw.iter().map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric())).collect();
    let mut out = Vec::new();
    for i in 1..w.len() {
        if w[i] == "passed" || w[i] == "passing" {
            let j = if i >= 2 && matches!(w[i - 1], "test" | "tests") { i - 2 } else { i - 1 };
            if !raw[j..i].iter().any(|t| t.ends_with([',', ';', ':', '.'])) {
                out.extend(w[j].parse::<u64>().ok());
            }
        }
        if i >= 2 && w[i - 2] == "pass" && w[i - 1] == "count" {
            out.extend(w[i].parse::<u64>().ok());
        }
    }
    out
}

/// Pass counts claimed in `report` that no command output in `evidence` shows.
pub fn pass_count_conflicts(report: &str, evidence: &str) -> Vec<String> {
    let mut real = Vec::new();
    let mut real_tests: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut in_cmd = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if t.starts_with('[') && !t.starts_with(crate::evidence_markers::tag::CMD_HASH) {
            in_cmd = t.starts_with(crate::evidence_markers::tag::CMD_OK)
                || t.starts_with(crate::evidence_markers::tag::CMD_FAILED)
                || t.starts_with(crate::evidence_markers::tag::CMD_ERR);
        }
        if in_cmd
            && t.starts_with("test ")
            && (t.ends_with(" ... ok") || t.ends_with(" ... FAILED") || t.ends_with(" ... ignored"))
        {
            if let Some(name) = t.strip_prefix("test ").and_then(|r| r.split_whitespace().next()) {
                real_tests.insert(name.to_string());
            }
        }
        if in_cmd && (t.starts_with("test result:") || t.contains(" passed in ")) {
            real.extend(passed_counts(line));
        }
    }
    if real.is_empty() {
        if !evidence.contains(crate::evidence_markers::tag::CMD_PREFIX) {
            return Vec::new();
        }
        return passed_counts(report)
            .into_iter()
            .map(|n| format!("claimed {n} passed, but no command output shows a test run"))
            .collect();
    }
    let sum: u64 = real.iter().sum();
    let mut conflicts: Vec<String> = passed_counts(report)
        .into_iter()
        .filter(|n| *n != sum && !real.contains(n))
        .map(|n| format!("claimed {n} passed, command output shows {real:?}"))
        .collect();
    if !real_tests.is_empty() {
        let words: Vec<&str> = report.split_whitespace().collect();
        for w in words.windows(4) {
            if w[0].trim_matches(['"', '\'', '`']) == "test"
                && w[2] == "..."
                && (w[3].starts_with("ok") || w[3].starts_with("FAILED"))
                && !real_tests.contains(w[1])
            {
                conflicts.push(format!(
                    "claimed test `{}` did not appear in command output ({real_tests:?})",
                    w[1]
                ));
            }
        }
    }
    conflicts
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
