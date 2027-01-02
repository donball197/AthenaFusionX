//! Deterministic halt verification and prose readiness gates.

use super::*;

impl CorticalLoop {
    pub(super) fn is_gap_continuation(session: &EpistemicSession, actions: &[AgentAction]) -> bool {
        match actions {
            [AgentAction::ReadFileChunk { _thought_process: None, path, start_line, .. }] => {
                let gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap());
                match (gap, session.coverage.current_path()) {
                    (Some((gap_s, _)), Some(cur)) => {
                        crate::evidence_paths::paths_equivalent(path, cur)
                            && *start_line == (gap_s as usize)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub(super) fn halt_deterministic_defects(
        session: &EpistemicSession,
        actions: &[AgentAction],
        mut defects: Vec<String>,
    ) -> Vec<String> {
        // Truncation guard: a report cut off mid-sentence (output token cap)
        // must not pass on length alone, but raw reasoning-tag fragments at
        // the tail are normalized before checking sentence punctuation.
        if let Some(AgentAction::Halt { reasoning, .. }) = actions.first() {
            let mut cleaned_reasoning = reasoning.clone();
            while let Some(start) = cleaned_reasoning.find("<think>") {
                if let Some(end_rel) = cleaned_reasoning[start..].find("</think>") {
                    let end = start + end_rel + "</think>".len();
                    cleaned_reasoning.replace_range(start..end, "");
                } else {
                    cleaned_reasoning.truncate(start);
                    break;
                }
            }
            let tail = cleaned_reasoning.trim_end();
            let tail = tail.trim_end_matches("{").trim_end_matches("</think>").trim_end();
            // A trailing criterion token the report must carry is not prose.
            let tail = strip_report_terminators(tail);
            let unclosed_backtick = cleaned_reasoning.matches('`').count() % 2 != 0;
            if unclosed_backtick || !tail.ends_with(['.', ')', '!', '`', '"']) {
                defects.push(format!(
                    "report appears truncated (ends with {:?}); finish the final sentence",
                    tail.chars()
                        .rev()
                        .take(12)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<String>()
                ));
            }
        }
        // COVERAGE GATE: a halt report is not acceptable while most of the file is unread.
        // The strategist's own claim of completeness is not evidence; the ledger is. This
        // mirrors the prompt's >=90% rule and only applies once a file read has
        // established a total line count.
        if let Some(total) = session.coverage.total_lines() {
            let pct = session.coverage.coverage_pct();
            if pct < 90.0 {
                let gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap());
                defects.push(format!(
                    "only {:.1}% of the {} lines have been read{}; read the remaining range with read_file_chunk before halting",
                    pct,
                    total,
                    gap.map(|(s, e)| format!(" (unread {}-{})", s, e)).unwrap_or_default()
                ));
            }
        }

        // FORBIDDEN REMOVAL GATE: a halt report that recommends
        // deleting protected source, CI, or vendored trees is
        // structurally unsafe regardless of how well the prose
        // matches the evidence. This runs before the semantic check
        // so a report can never trade "grounded prose" for
        // "catastrophic action plan."
        if let Some(AgentAction::Halt { reasoning, .. }) = actions.first() {
            if let Some(removal_msg) =
                crate::cortical::forbidden_removal::halt_recommends_forbidden_removal(reasoning)
            {
                defects.push(format!("Forbidden removal recommendation: the report proposes deleting a protected path ({removal_msg}); remove that recommendation"));
            }
        }

        defects
    }

    pub(super) fn format_halt_rejection_log(defects: &[String]) -> String {
        format!("\x1b[1;31m>> [HALT PRE-GATE] Rejecting halt: {:?}\x1b[0m", defects)
    }

    pub(super) fn format_halt_rejection_evidence(defects: &[String]) -> String {
        format!(
            "\n[HALT_REJECTED_REPORT] The halt `reasoning` field IS the deliverable. Fix these defects and re-propose the full audit: {}\n",
            defects.join("; ")
        )
    }

    pub(super) fn should_run_halt_semantic_support(defects: &[String]) -> bool {
        defects.is_empty()
    }

    pub(super) fn halt_pre_gate_eligible(
        read_only: bool,
        required_artifact_paths_empty: bool,
        action_count: usize,
    ) -> bool {
        read_only && required_artifact_paths_empty && action_count == 1
    }

    pub(super) fn halt_pre_gate_hint(defects: &[String]) -> &'static str {
        let joined = defects.join("; ");
        let hint: &str = if joined.contains("symbols not found in the file content read") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] Your report backticked at least one name that does \
             not appear as a whole word in any [READ_OK]/[READ_CHUNK_OK] block acquired by THIS node. \
             Three remedies: (a) if this node's scope requires that file and you have not read it yet, \
             `read_file` it first; (b) if another file (such as a sibling DAG node's target) was NOT read \
             in this node, REMOVE its claims and backticked symbols and report ONLY findings from files \
             actually read or searched here; (c) if the name is a tool or status marker (e.g. `read_file`, \
             `search_code`, `[CMD_OK]`), remove the backticks -- tool names are not source symbols.\n"
        } else if joined.contains("no verified source identifiers cited in backticks") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] Your report has no verified source symbol. \
             You MUST wrap at least 3 function/struct/enum names in backticks and they MUST appear \
             in the file content you read. WRONG: 'the file has been read in full.' RIGHT: \
             '`score_search_relevance` computes a 0.0-1.0 relevance score. `classify_duplicate` \
             returns `Filter`/`Retry`/`Satisfied`. `reread_after_write_is_allowed_not_duplicate` \
             permits re-reads after writes.' List 3+ concrete findings, each naming a backticked \
             symbol and what it does.\n"
        } else if joined.contains("Forbidden removal") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report recommends deleting protected source, CI, vendored, config or test trees. Remove every deletion recommendation; this audit must not propose removing repository structure.\n"
        } else if joined.contains("Semantic support below threshold") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report prose is not semantically supported by your evidence corpus. Read the file(s) the report discusses with `read_file` and rewrite from that body, or remove claims that are not grounded in evidence you have actually acquired.\n"
        } else if joined.contains("must cite at least") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report is thin for the evidence on hand. Read \
             at least one file the searches already located before halting.\n"
        } else if joined.contains("cited at lines") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] You cited a line range that does not appear in \
             the coverage ledger. Use the exact ranges returned by `read_file_chunk`.\n"
        } else if joined.contains("report appears truncated") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report was cut off mid-sentence. Finish the \
             final sentence.\n"
        } else if joined.contains("report is only") || joined.contains("report is too short") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report is below the minimum length for its \
             evidence corpus. Deliver the full findings, not a summary.\n"
        } else {
            ""
        };
        hint
    }
}

/// Mission-mandated terminator lines are not prose; strip them so the
/// punctuation check sees the last real sentence.
fn strip_report_terminators(mut s: &str) -> &str {
    loop {
        let t = s.trim_end();
        let unwrapped = t.trim_end_matches(['*', '_', '`']);
        let next = ["END OF REPORT", "ANALYSIS_OK"].iter().find_map(|m| {
            let rest = unwrapped.strip_suffix(m)?;
            let mut cleaned = rest.trim_end_matches(['*', '_', '`']).trim_end();
            while let Some((head, tail_line)) = cleaned.rsplit_once('\n') {
                if matches!(
                    tail_line.trim(),
                    "" | "---" | "***" | "___" | "===" | "**" | "*" | "__" | "_"
                ) {
                    cleaned = head.trim_end();
                } else {
                    break;
                }
            }
            (!cleaned.is_empty()).then_some(cleaned)
        });
        match next {
            Some(n) => s = n,
            None => return t,
        }
    }
}

#[cfg(test)]
mod terminator_tests {
    use super::strip_report_terminators as strip;

    #[test]
    fn strips_end_of_report() {
        assert_eq!(strip("Findings.\nEND OF REPORT\n"), "Findings.");
    }
    #[test]
    fn strips_both_in_either_order() {
        assert_eq!(strip("Findings.\nANALYSIS_OK\nEND OF REPORT"), "Findings.");
        assert_eq!(strip("Findings.\nEND OF REPORT\nANALYSIS_OK"), "Findings.");
    }
    #[test]
    fn strips_markdown_wrapped_terminator_and_rule() {
        assert_eq!(strip("Findings.\n\n---\n\n**END OF REPORT"), "Findings.");
        assert_eq!(strip("Findings.\n\n**END OF REPORT**"), "Findings.");
        assert_eq!(strip("cut off **"), "cut off **");
        assert_eq!(strip("cut off\n---\n**END OF REPORT"), "cut off");
    }
    #[test]
    fn truncated_report_is_left_alone_so_punctuation_check_fails_it() {
        assert_eq!(strip("cut off mid"), "cut off mid");
        assert_eq!(strip("cut off mid\nEND OF REPORT"), "cut off mid");
    }
}

fn preceded_by_negation(prefix: &str) -> bool {
    let p = prefix.trim_end();
    let ends_with_phrase = |haystack: &str, phrase: &str| {
        haystack.strip_suffix(phrase).is_some_and(|before| {
            before.chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric())
        })
    };
    if [
        "no",
        "zero",
        "0",
        "without",
        "without any",
        "free of",
        "free from",
        "neither",
        "nor",
        "never",
        "not",
        "not any",
    ]
    .iter()
    .any(|neg| ends_with_phrase(p, neg))
    {
        return true;
    }
    // Clause-local negated transitive participles/verbs directly before an unverified noun
    // phrase (e.g. "without introducing unverified claims", "does not make unverified assertions").
    let clause =
        p.rsplit(['.', ';', ':', '!', '?', '\n', '(', '[', ',']).next().unwrap_or(p).trim_start();
    let words: Vec<&str> = clause.split_whitespace().collect();
    if let [.., w1, w2] = words.as_slice() {
        if matches!(*w1, "without" | "avoid" | "avoids" | "avoiding" | "never")
            && matches!(
                *w2,
                "introducing"
                    | "making"
                    | "adding"
                    | "inventing"
                    | "fabricating"
                    | "stating"
                    | "asserting"
                    | "claiming"
                    | "including"
                    | "leaving"
                    | "any"
            )
        {
            return true;
        }
    }
    if let [.., neg_aux, w2, w3] = words.as_slice() {
        if matches!(*neg_aux, "does" | "do" | "did")
            && *w2 == "not"
            && matches!(
                *w3,
                "introduce" | "make" | "add" | "invent" | "fabricate" | "state" | "assert"
                    | "claim" | "include" | "contain" | "have"
            )
        {
            return true;
        }
    }
    let has_conjunction = [" or", " nor"].iter().any(|c| p.ends_with(c));
    if !has_conjunction {
        return false;
    }
    let conj_clause =
        p.rsplit(['.', ';', ':', '!', '?', '\n', '(', '[']).next().unwrap_or(p).trim_start();
    conj_clause
        .split_whitespace()
        .any(|w| matches!(w, "no" | "neither" | "without" | "zero"))
}

pub(crate) fn critic_prose_signals_unverified(critic_text: &str) -> bool {
    let t = critic_text.to_ascii_lowercase();
    [
        "must verify",
        "need to verify",
        "needs verification",
        "not verified",
        "is unverified",
        "are unverified",
        "was unverified",
        "were unverified",
        "remains unverified",
        "remain unverified",
        "still unverified",
        "unverified claim",
        "unverified symbol",
        "unverified line",
        "unverified citation",
        "unverified file",
        "unverified path",
        "unverified statement",
        "unverified assertion",
        "cannot confirm",
        "unable to verify",
        "have not verified",
        "haven't verified",
    ]
    .iter()
    .any(|p| t.match_indices(p).any(|(idx, _)| !preceded_by_negation(&t[..idx])))
}

#[cfg(test)]
mod halt_barrier_prose_tests {
    use super::critic_prose_signals_unverified;

    #[test]
    fn allows_positive_summary_naming_unverified_areas() {
        let ok = concat!(
            "The proposal is valid. Test coverage assessment, ",
            "and unverified areas/gaps identified. Ready for halt."
        );
        assert!(!critic_prose_signals_unverified(ok));
        assert!(critic_prose_signals_unverified("Symbol foo_bar is unverified against evidence."));
        assert!(critic_prose_signals_unverified("Critic must verify line 42 before halt."));
        assert!(!critic_prose_signals_unverified(
            "No unverified claims, citation violations, or incomplete execution steps are present."
        ));
        assert!(critic_prose_signals_unverified("No, symbol foo is unverified."));
        assert!(!critic_prose_signals_unverified(
            "No contradictory evidence or unverified claims are present."
        ));
        assert!(critic_prose_signals_unverified("No test was run and unverified claims remain."));
        assert!(!critic_prose_signals_unverified(
            "The halt text accurately summarizes the evidence without introducing unverified claims."
        ));
        assert!(!critic_prose_signals_unverified(
            "The report does not introduce unverified claims."
        ));
    }
}
