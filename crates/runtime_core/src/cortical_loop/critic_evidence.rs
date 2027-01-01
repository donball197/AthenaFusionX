//! Critic evidence condensation, contract facts, and ledger lookup helpers.

use super::*;

pub(super) fn build_critic_evidence(session: &EpistemicSession, actions: &[AgentAction]) -> String {
    let condensed = condense_critic_evidence(&session.local_evidence);
    let condensed = elide_overwritten_read_drafts(condensed, actions);
    let coverage_evidence = append_coverage_ledger(&condensed, session);
    let facts = collect_path_and_diff_facts(session, actions);
    let supersession = collect_supersession_notes(actions);
    let typed_ledger = format_typed_evidence_ledger(session);

    format!(
        "{}{}{}{}{}{}",
        coverage_evidence, facts, supersession, CRITIC_CITATION_NOTE, typed_ledger, ""
    )
}

const CRITIC_CITATION_NOTE: &str = concat!(
    "\n[CRITIC ACTION IDENTITY] The PROPOSED ACTION is the JSON object below. Judge its `type` field. The `reasoning` field is narrative — it may describe a prior action, a next action, or current rationale; do NOT infer type from reasoning. A `read_file` whose reasoning starts \"Write the report…\" is a read_file, not a write_file.\n",
    "\n[CRITIC CITATION DISCIPLINE] ",
    "Assert line numbers or symbol spans ONLY when those exact numbers ",
    "are visible in one of: (a) a READ_OK / READ_CHUNK_OK body in evidence; ",
    "(b) a SEARCH_CODE_OK / SEARCH_CHECKED_OK match list naming the file and line; ",
    "(c) a [CMD_OK] stdout block from a `grep -n` or `rg -n` command that names the file and line; or (d) a [CMD_ERR] stdout/stderr diagnostic block naming the file, line, column, or error code. ",
    "READ_OK and READ_CHUNK_OK bodies carry a line-range header but do NOT number ",
    "individual body lines, so a `grep -n` block in [CMD_OK] IS the authoritative ",
    "source for source-file line numbers and its output IS valid pairing evidence. ",
    "Do NOT reject a citation whose line/column appears in a [CMD_OK] `grep -n` or [CMD_ERR] diagnostic block; ",
    "that is the only way to obtain a line number from an unnumbered READ_OK body. ",
    "If a span is not visible in any of those sources, say unverified. Do NOT invent lines N-M ",
    "and do NOT hand the strategist a full replacement report filled with ",
    "guessed line ranges. Demand re-derivation from the traced source body.\n",
);

fn elide_overwritten_read_drafts(condensed_evidence: String, actions: &[AgentAction]) -> String {
    let overwrite_targets: Vec<&str> = actions
        .iter()
        .filter_map(|a| match a {
            AgentAction::WriteFile { path, .. } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    if overwrite_targets.is_empty() {
        return condensed_evidence;
    }

    let lines: Vec<&str> = condensed_evidence.lines().collect();
    let mut filtered = Vec::with_capacity(lines.len());
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        if let Some(rest) = line
            .strip_prefix(crate::evidence_markers::tag::READ_OK)
            .and_then(|r| r.strip_prefix(' '))
        {
            let key = rest.trim();
            if overwrite_targets.iter().any(|t| crate::evidence_paths::paths_equivalent(t, key)) {
                let mut j = i + 1;
                while j < lines.len() && !critic_marker_line(lines[j]) {
                    j += 1;
                }
                filtered.push(format!(
                    "[READ_OK] {} (prior on-disk draft elided: proposed write_file replaces this file)",
                    key
                ));
                i = j;
                continue;
            }
        }
        filtered.push(line.to_string());
        i += 1;
    }
    filtered.join("\n")
}

fn append_coverage_ledger(condensed_evidence: &str, session: &EpistemicSession) -> String {
    match session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap()) {
        Some((gap_s, gap_e)) => format!(
            "{}\n\n[COVERAGE LEDGER - AUTHORITATIVE] Deterministic read ledger: unread range {}-{} of {} (coverage {:.1}%). A read_file_chunk starting at line {} is the correct next step and MUST NOT be vetoed as skipping lines.",
            condensed_evidence,
            gap_s,
            gap_e,
            session.coverage.total_lines().unwrap_or(0),
            session.coverage.coverage_pct(),
            gap_s
        ),
        None => match session.coverage.total_lines() {
            Some(total) => format!(
                "[COVERAGE LEDGER - AUTHORITATIVE] 100% of {} lines have been read; no unread range exists. Do NOT veto for unread lines.\n{}\n[COVERAGE LEDGER - AUTHORITATIVE] 100% of {} lines read.",
                total, condensed_evidence, total
            ),
            None => condensed_evidence.to_string(),
        },
    }
}

fn collect_path_and_diff_facts(session: &EpistemicSession, actions: &[AgentAction]) -> String {
    let path_facts: String = actions
        .iter()
        .filter_map(|a| match a {
            AgentAction::ReadFile { _thought_process: None, path, .. }
            | AgentAction::ReadFileChunk { _thought_process: None, path, .. } => Some(format!(
                "\n[FILESYSTEM FACT - AUTHORITATIVE] `{}` {} in the workspace.{}",
                path,
                if std::path::Path::new(path).is_dir() {
                    "EXISTS as a DIRECTORY (read_file on a directory is VALID: it returns a sorted listing of its entries; do NOT veto it for not being a file)"
                } else if std::path::Path::new(path).exists() {
                    "EXISTS"
                } else {
                    "does NOT exist"
                },
                if !has_physical_read_in_own_evidence(&session.local_evidence, path) {
                    " This path has NOT been physically read in this node's evidence yet; do NOT veto under [ANTI-REDUNDANT-READ]."
                } else {
                    ""
                }
            )),
            _ => None,
        })
        .collect();

    let conformance_fact = if super::strategize::unresolved_pytest_conformance_failure(
        &session.local_evidence,
    ) {
        "\n[CONFORMANCE FACT - AUTHORITATIVE] Any prior [WRITE_OK] is INVALIDATED by an unresolved [WRITE_CONFORMANCE_FAILED] (pytest failed). The deliverable is NOT complete. Do NOT claim the mission is accomplished per [WRITE_OK], and do NOT veto diagnostic read_file_chunk/search_code calls needed to locate failing test lines or inspect imported modules under [ANTI-REDUNDANT-READ]."
    } else {
        ""
    };

    let diff_fact: String = actions
        .iter()
        .filter_map(|a| match a {
            AgentAction::WriteFile { path, content, .. }
                if crate::cortical::halt_claims::is_report_artifact(path)
                    && content.to_ascii_lowercase().contains("```diff")
                    && super::write_gate::deliverable_contract_defects(
                        &session.contract.objective,
                        content,
                    )
                    .is_empty() =>
            {
                Some(format!(
                    concat!(
                        "\n[DIFF FORMAT FACT - AUTHORITATIVE] ",
                        "Deterministic write_gate ALREADY parsed ",
                        "the fenced ```diff block in `{}` and ",
                        "verified valid `---`/`+++` headers, `@@` ",
                        "hunk markers, and matching line counts ",
                        "(JSON escapes newlines as `\\n`). Do NOT ",
                        "veto for missing diff headers or `@@` ",
                        "markers.\n"
                    ),
                    path
                ))
            }
            _ => None,
        })
        .collect();

    format!(
        "{}{}{}{}",
        path_facts,
        contract_facts(&session.contract.conditions, &session.local_evidence),
        conformance_fact,
        diff_fact
    )
}

fn collect_supersession_notes(actions: &[AgentAction]) -> String {
    actions
        .iter()
        .filter_map(|a| {
            let (kind, path) = match a {
                AgentAction::WriteFile { path, .. } => ("write_file", path),
                AgentAction::ReplaceLines { path, .. } => ("replace_lines", path),
                AgentAction::PatchFunction { path, .. } => ("patch_function", path),
                AgentAction::DiffPatch { path, .. } => ("diff_patch", path),
                _ => return None,
            };
            let new_note = if std::path::Path::new(path).exists() {
                ""
            } else {
                " This file does NOT exist yet, so no READ_OK or line evidence for it can exist: \
                 never reject it for that. Judge only whether the content matches the objective, \
                 including its required structure."
            };
            Some(format!(
                "\n[CRITIC PROPOSAL AUTHORITY - {}] The proposed {} \
                 REPLACES/UPDATES any previous content of this path visible in \
                 evidence — it is a NEW edit NOT yet applied to disk. Judge the \
                 PROPOSAL CONTENT against SOURCE-CODE evidence (READ_OK, CMD_OK, CMD_ERR, \
                 SEARCH_CODE_OK). Do NOT reject it using prior [HALT_REJECTED], [PRIOR_CONFORMANCE_FAILED], [WRITE_CONFORMANCE_FAILED], [WRITE_TRUNCATION], or [CRITIC_VETO] claims that quoted an older draft.{new_note}\n",
                path, kind
            ))
        })
        .collect()
}

fn format_typed_evidence_ledger(session: &EpistemicSession) -> String {
    if session.typed_evidence.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = session
        .typed_evidence
        .iter()
        .rev()
        .take(12)
        .rev()
        .map(|r| r.render_ledger_line())
        .collect();
    format!("\n[TYPED EVIDENCE LEDGER]\n{}\n", lines.join("\n"))
}

// (Removed local normalize_cmd — see crate::cmd_match::normalize_cmd,
//  which strips directive suffixes like 'and report stdout' so this
//  gate agrees with the strategy-match gate on the same command.)
use crate::cmd_match::normalize_cmd;

/// True when a required artifact was written and not read back since that write.
/// Epoch-aware: an older `[READ_OK]` does not count once a later `[WRITE_OK]`
/// replaced the file, so every rewrite gets its own verification read without
/// asking the LLM critic (which vetoed these as anti-redundant reads).
pub(super) fn verification_read_pending(evidence: &str, path: &str) -> bool {
    let mut last_write: Option<usize> = None;
    let mut last_read: Option<usize> = None;
    for (idx, line) in evidence.lines().enumerate() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::WRITE_OK) {
            let p = rest.trim();
            let p =
                p.strip_prefix("Successfully synthesized and wrote report to ").unwrap_or(p).trim();
            if crate::evidence_paths::paths_equivalent(p, path) {
                last_write = Some(idx);
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
            if crate::evidence_paths::paths_equivalent(rest.trim(), path) {
                last_read = Some(idx);
            }
        }
    }
    match (last_write, last_read) {
        (Some(_), None) => true,
        (Some(w), Some(r)) => w > r,
        _ => false,
    }
}

/// True when a non-report file was previously written/patched and a newer
/// write-conformance or verification execution failure appears after that edit.
pub(super) fn post_failure_code_repair_pending(evidence: &str, path: &str) -> bool {
    if crate::cortical::halt_claims::is_report_artifact(path) {
        return false;
    }
    let mentions_path = |line: &str| -> bool {
        line.split(|c: char| c.is_whitespace() || c == ':' || c == '`')
            .any(|tok| !tok.is_empty() && crate::evidence_paths::paths_equivalent(tok, path))
    };

    let mut last_mutation: Option<usize> = None;
    let mut last_conformance_fail: Option<usize> = None;
    let mut last_exec_fail: Option<usize> = None;

    for (idx, line) in evidence.lines().enumerate() {
        let t = line.trim_start();
        let is_mutation = (t.starts_with(crate::evidence_markers::tag::WRITE_OK) && {
            let p = crate::evidence_markers::parse_write_ok_path(t).unwrap_or("");
            crate::evidence_paths::paths_equivalent(p, path)
        }) || (crate::evidence_markers::starts_with_any(
            t,
            &[
                crate::evidence_markers::tag::REPLACE_LINES_OK,
                crate::evidence_markers::tag::DIFF_PATCH_OK,
                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                crate::evidence_markers::tag::ATOMIC_PATCH_OK,
            ],
        ) && mentions_path(t));

        if is_mutation {
            last_mutation = Some(idx);
        } else if t.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            && mentions_path(t)
        {
            last_conformance_fail = Some(idx);
        } else if t.starts_with(crate::evidence_markers::tag::ACTION_FAILED)
            && !t.contains("PATH_NOT_FOUND")
            && !t.contains("No such file")
            && !t.contains("sandbox denied")
        {
            last_exec_fail = Some(idx);
        }
    }

    if let Some(cf) = last_conformance_fail {
        if last_mutation.is_none_or(|m| cf > m) {
            return true;
        }
    }
    match (last_mutation, last_exec_fail) {
        (Some(m), Some(f)) => f > m,
        _ => false,
    }
}

/// Harness marker line: column 0, `[` + UPPERCASE/digit/underscore/space + `]`.
fn critic_marker_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('[') else {
        return false;
    };
    let Some(end) = rest.find(']') else {
        return false;
    };
    let tag = &rest[..end];
    tag.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && tag.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == ' ')
}

/// Condense evidence for the LLM critic so it cannot anchor on stale text:
///  * a `[READ_OK] <path>` block is cut to one line when the same path was read
///    again later or written later (the newest read is kept);
///  * every `[CRITIC_VETO]` block except the newest is cut to one line;
///  * every adversarial-rejection `[NODE PHASE]` notice except the newest is cut.
///
/// Evidence the critic needs about other files is untouched.
pub(crate) fn condense_critic_evidence(evidence: &str) -> String {
    struct Span {
        start: usize,
        end: usize,
        key: String,
    }

    let lines: Vec<&str> = evidence.lines().collect();
    let mut reads: Vec<Span> = Vec::new();
    let mut vetoes: Vec<Span> = Vec::new();
    let mut cmd_errs: Vec<Span> = Vec::new();
    let mut cmd_oks: Vec<(usize, String)> = Vec::new();
    let mut notices: Vec<usize> = Vec::new();
    let mut last_write: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        if let Some(mp) = crate::evidence_paths::mutation_marker_path(line) {
            last_write.insert(mp.to_string(), i);
        }
        if let Some(ok_cmd) = crate::evidence_markers::parse_cmd_ok_command(line) {
            cmd_oks.push((i, ok_cmd.to_string()));
        }
        if line
            .strip_prefix(crate::evidence_markers::tag::NODE_PHASE)
            .is_some_and(|r| r.starts_with(" The artifact `"))
            && (line.contains("rejected by the Adversarial Critic")
                || line.contains("not accepted by deterministic completion verification"))
        {
            notices.push(i);
        }
        let is_read = line
            .strip_prefix(crate::evidence_markers::tag::READ_OK)
            .is_some_and(|r| r.starts_with(' '));
        let is_veto = line.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
            || line.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX);
        let cmd_err_cmd = line
            .strip_prefix(crate::evidence_markers::tag::CMD_ERR)
            .and_then(|r| r.trim_start().strip_prefix("Command:"))
            .map(str::trim);
        if is_read || is_veto {
            let mut j = i + 1;
            while j < lines.len() && !critic_marker_line(lines[j]) {
                j += 1;
            }
            let key = line
                .strip_prefix(crate::evidence_markers::tag::READ_OK)
                .unwrap_or(line)
                .trim()
                .to_string();
            let span = Span { start: i, end: j, key };
            if is_read {
                reads.push(span);
            } else {
                vetoes.push(span);
            }
            i = j;
        } else if let Some(err_cmd) = cmd_err_cmd {
            let mut j = i + 1;
            while j < lines.len()
                && (!critic_marker_line(lines[j])
                    || lines[j].starts_with(crate::evidence_markers::tag::ACTION_FAILED))
            {
                j += 1;
            }
            cmd_errs.push(Span { start: i, end: j, key: err_cmd.to_string() });
            i = j;
        } else {
            i += 1;
        }
    }

    let mut elide: std::collections::HashMap<usize, (usize, String)> =
        std::collections::HashMap::new();

    for (idx, span) in reads.iter().enumerate() {
        let re_read = reads[idx + 1..].iter().any(|later| {
            crate::evidence_paths::paths_equivalent(&later.key, &span.key)
                && later.end > later.start + 1
        });
        let rewritten = last_write
            .iter()
            .any(|(k, w)| *w > span.start && crate::evidence_paths::paths_equivalent(k, &span.key));
        if re_read || rewritten {
            elide.insert(
                span.start,
                (
                    span.end,
                    format!(
                        "[READ_OK] {} (older read elided: that file was re-read or rewritten later; judge the newest evidence)",
                        span.key
                    ),
                ),
            );
            if span.end < lines.len()
                && lines[span.end].starts_with(&format!(
                    "{} {} ->",
                    crate::evidence_markers::tag::PROPOSITION,
                    span.key
                ))
            {
                elide.insert(
                    span.end,
                    (span.end + 1, "[PROPOSITION] (older read elided)".to_string()),
                );
            }
        }
    }
    for (idx, span) in vetoes.iter().enumerate() {
        if idx + 1 < vetoes.len() {
            let first: String = lines[span.start].chars().take(160).collect();
            elide.insert(span.start, (span.end, format!("{} ...(older veto elided)", first)));
        }
    }
    for (idx, line_no) in notices.iter().enumerate() {
        if idx + 1 < notices.len() {
            elide.insert(
                *line_no,
                (*line_no + 1, "[NODE PHASE] (older rejection notice elided)".to_string()),
            );
        }
    }
    for span in &cmd_errs {
        let err_norm = normalize_cmd(&span.key);
        let superseded = cmd_oks.iter().any(|(ok_line, ok_cmd)| {
            if *ok_line <= span.start {
                return false;
            }
            let ok_norm = normalize_cmd(ok_cmd);
            ok_norm == err_norm || err_norm.ends_with(&format!("&& {ok_norm}"))
        });
        if superseded {
            elide.insert(
                span.start,
                (
                    span.end,
                    format!(
                        "[CMD_ERR] Command: {} (older failure superseded by later [CMD_OK])",
                        span.key
                    ),
                ),
            );
        }
    }

    let mut out = String::with_capacity(evidence.len());
    let mut k = 0usize;
    while k < lines.len() {
        if let Some((end, stub)) = elide.get(&k) {
            out.push_str(stub);
            out.push('\n');
            k = *end;
        } else {
            out.push_str(lines[k]);
            out.push('\n');
            k += 1;
        }
    }
    out
}

/// True when `action` is exactly the command the contract requires, the
/// requirement is still unmet, and every other (non-belief) condition is already
/// met. Pure over (conditions, evidence, action) so it is unit-testable.
pub(super) fn is_required_verification_command(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
    action: &AgentAction,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;
    let AgentAction::ExecuteCommand { _thought_process: None, command, .. } = action else {
        return false;
    };
    let wanted = normalize_cmd(command);
    let mut command_unmet = false;
    for c in conditions {
        match c {
            CC::CommandExecutionVerified { command: required } => {
                if normalize_cmd(required) != wanted {
                    return false;
                }
                if !crate::cortical::contract_advance::condition_is_met(c, evidence) {
                    command_unmet = true;
                }
            }
            CC::MinBeliefScore(_) => {}
            other => {
                if !crate::cortical::contract_advance::condition_is_met(other, evidence) {
                    return false;
                }
            }
        }
    }
    command_unmet
}

/// Deterministic contract status handed to the LLM critic as authoritative fact,
/// so it cannot invent a required marker or claim a met condition is missing.
fn contract_facts(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
) -> String {
    let mut met: Vec<String> = Vec::new();
    let mut unmet: Vec<String> = Vec::new();
    for c in conditions {
        if matches!(c, crate::completion_engine::CompletionCondition::MinBeliefScore(_)) {
            continue;
        }
        let label = format!("{:?}", c);
        if crate::cortical::contract_advance::condition_is_met(c, evidence) {
            met.push(label);
        } else {
            unmet.push(label);
        }
    }
    format!(
        "\n[CONTRACT FACT - AUTHORITATIVE] Deterministic contract status. MET: {:?}. UNMET: {:?}. Do not claim a MET condition is missing from the evidence, and do not require a marker that is not listed here (for example ANALYSIS_OK) unless it appears in UNMET.",
        met, unmet
    )
}

/// The pre-recon veto override must fire only when a critique makes BOTH
/// a state claim (the evidence already contains what the write needs) AND
/// a sufficiency claim (no further recon is required). Either alone is
/// insufficient: a critique that prescribes `read_file X before writing Y`
/// is a directive for MORE work, not a false claim that work is done.
///
/// Pre-fix, any mention of `read_file`, `search_code`, `prior evidence`,
/// `before writing`, `information gathering`, or `without prior evidence`
/// was sufficient to fire the override. Every observed firing across two
/// runs was a false positive.
pub(super) fn has_physical_read_in_own_evidence(local_evidence: &str, path: &str) -> bool {
    let stripped = crate::cortical::util::strip_read_bodies_for_markers(local_evidence);
    let own = crate::evidence_markers::own_evidence(&stripped);
    let expected = path.trim();
    own.lines().any(|l| {
        if let Some(rest) = l.trim_start().strip_prefix(crate::evidence_markers::tag::READ_OK) {
            crate::evidence_paths::paths_equivalent(rest.trim(), expected)
        } else if let Some(rest) = l
            .trim_start()
            .strip_prefix(crate::evidence_markers::tag::READ_CHUNK_OK)
            .and_then(|r| r.strip_prefix(" File: "))
        {
            rest.split(" | ")
                .next()
                .map(|p| crate::evidence_paths::paths_equivalent(p, expected))
                .unwrap_or(false)
        } else {
            false
        }
    })
}

pub(super) fn readonly_cat_target(command: &str) -> Option<String> {
    if command.contains('>') || command.contains('|') || command.contains(';') {
        return None;
    }
    let trimmed = command.trim();
    let (prefix_dir, cat_part) = if let Some((left, right)) = trimmed.split_once("&&") {
        let dir = left.trim().strip_prefix("cd ")?.trim().trim_matches(|c| c == '\'' || c == '"');
        (Some(dir), right.trim())
    } else {
        (None, trimmed)
    };
    let rest = cat_part.strip_prefix("cat ")?.trim();
    if rest.is_empty() || rest.contains(char::is_whitespace) || rest.starts_with('-') {
        return None;
    }
    let file = rest.trim_matches(|c| c == '\'' || c == '"');
    Some(match prefix_dir {
        Some(dir) if !file.starts_with('/') => format!("{}/{}", dir.trim_end_matches('/'), file),
        _ => file.to_string(),
    })
}

#[cfg(test)]
mod anti_redundant_read_override_tests {
    use super::{has_physical_read_in_own_evidence, readonly_cat_target};

    #[test]
    fn lineage_read_ok_does_not_count_as_own_physical_read() {
        let ev = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:abc]\n",
            "[READ_OK] glm-5.3-flash-from-scratch/glm53_flash/vision.py\n",
            "[DAG LINEAGE COMPLETE sha256:abc]\n",
            "[ACTION FAILED] OS rejected action: pytest failed\n",
        );
        assert!(!has_physical_read_in_own_evidence(
            ev,
            "glm-5.3-flash-from-scratch/glm53_flash/vision.py"
        ));
        let with_own =
            format!("{}[READ_OK] glm-5.3-flash-from-scratch/glm53_flash/vision.py\n", ev);
        assert!(has_physical_read_in_own_evidence(
            &with_own,
            "glm-5.3-flash-from-scratch/glm53_flash/vision.py"
        ));
    }

    #[test]
    fn extracts_readonly_cat_target_with_cd() {
        assert_eq!(
            readonly_cat_target(
                "cd /root/AthenaFusionX/glm-5.3-flash-from-scratch && cat glm53_flash/vision.py"
            )
            .as_deref(),
            Some("/root/AthenaFusionX/glm-5.3-flash-from-scratch/glm53_flash/vision.py")
        );
        assert!(readonly_cat_target("cat a.py && rm b.py").is_none());
    }
}

#[cfg(test)]
mod contract_fact_tests {
    use super::{contract_facts, is_required_verification_command};
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition as CC;

    const CMD: &str = "python3 -c \"import math_ops; print(math_ops.divide(10, 0))\"";
    const PATCHED: &str =
        "[PATCH_FUNCTION_OK] math_ops.py:divide\nUpdated function 'divide' in math_ops.py\n";

    fn run(c: &str) -> AgentAction {
        serde_json::from_value(serde_json::json!({"type": "execute_command", "command": c}))
            .expect("execute_command JSON must deserialize as AgentAction")
    }

    fn compound() -> Vec<CC> {
        vec![CC::PatchMarkerAcquired, CC::CommandExecutionVerified { command: CMD.to_string() }]
    }

    #[test]
    fn required_command_is_bypassed_only_after_the_patch_landed() {
        assert!(!is_required_verification_command(&compound(), "", &run(CMD)));
        assert!(is_required_verification_command(&compound(), PATCHED, &run(CMD)));
    }

    #[test]
    fn whitespace_differences_do_not_matter() {
        let spaced = "python3  -c \"import math_ops; print(math_ops.divide(10, 0))\"";
        assert!(is_required_verification_command(&compound(), PATCHED, &run(spaced)));
    }

    #[test]
    fn a_different_command_is_never_bypassed() {
        assert!(!is_required_verification_command(&compound(), PATCHED, &run("rm -rf /tmp/x")));
    }

    #[test]
    fn command_only_contract_bypasses_its_exact_command() {
        let conds = vec![CC::CommandExecutionVerified { command: CMD.to_string() }];
        assert!(is_required_verification_command(&conds, "", &run(CMD)));
    }

    #[test]
    fn non_command_actions_are_never_bypassed() {
        let read: AgentAction =
            serde_json::from_value(serde_json::json!({"type": "read_file", "path": "math_ops.py"}))
                .expect("read_file JSON must deserialize as AgentAction");
        assert!(!is_required_verification_command(&compound(), PATCHED, &read));
    }

    #[test]
    fn contract_facts_list_met_and_unmet_and_skip_the_belief_threshold() {
        let conds = vec![CC::PatchMarkerAcquired, CC::MinBeliefScore(0.65)];
        let out = contract_facts(&conds, PATCHED);
        assert!(out.contains("MET: [\"PatchMarkerAcquired\"]"), "{out}");
        assert!(out.contains("UNMET: []"), "{out}");
        assert!(!out.contains("MinBeliefScore"), "{out}");
    }
}

#[cfg(test)]
mod critic_normalize_tests {
    use super::is_required_verification_command;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition as CC;

    #[test]
    fn normalize_strips_report_suffix_like_cmd_match() {
        assert_eq!(
            super::normalize_cmd("find X | wc -l and report stdout."),
            crate::cmd_match::normalize_cmd("find X | wc -l"),
        );
    }

    #[test]
    fn suffixed_contract_command_bypasses_critic_for_bare_action() {
        // Regression for the class of failure where the contract carries
        // "and report stdout." (from directive phrasing) but the action's
        // command is bare. The bypass must fire so the critic is skipped
        // and the contract-required command runs.
        let conditions = vec![CC::CommandExecutionVerified {
            command: "find X | wc -l and report stdout.".to_string(),
        }];
        let evidence = "";
        let action = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "find X | wc -l".to_string(),
            reasoning: "test".to_string(),
            confidence: 1.0,
        };
        assert!(
            is_required_verification_command(&conditions, evidence, &action),
            "critic bypass must accept the bare command when the contract \
             carries a directive suffix"
        );
    }
}

pub(crate) fn is_write_phase_citation_lookup(
    session: &EpistemicSession,
    actions: &[AgentAction],
) -> bool {
    if session.contract.required_artifact_paths.is_empty() || actions.len() != 1 {
        return false;
    }
    let cleaned = super::strategize::strip_read_bodies_for_markers(&session.local_evidence);
    let since = cleaned.rfind(crate::evidence_markers::tag::WRITE_OK).unwrap_or(0);
    let tail = &cleaned[since..];
    let has_fb = tail.contains(crate::evidence_markers::tag::WRITE_TRUNCATION)
        || tail.contains(crate::evidence_markers::tag::CRITIC_VETO);
    has_fb
        && match &actions[0] {
            AgentAction::ReadFileChunk { _thought_process: None, path, start_line, .. } => {
                std::path::Path::new(path).exists()
                    && !session.local_evidence.contains(&format!(
                        "{} File: {} | Lines {}-",
                        crate::evidence_markers::tag::READ_CHUNK_OK,
                        path,
                        start_line
                    ))
            }
            AgentAction::ReadFunction { _thought_process: None, path, .. }
            | AgentAction::SearchCode { _thought_process: None, path, .. } => {
                std::path::Path::new(path).exists()
            }
            AgentAction::ExecuteCommand { _thought_process: None, command, .. } => {
                let cmd = command.trim();
                let lc = cmd.to_ascii_lowercase();
                crate::cortical::read_only_gate::is_read_only_safe_command(cmd)
                    && (lc.contains("grep ")
                        || lc.starts_with("rg ")
                        || lc.contains(" rg ")
                        || lc.starts_with("nl ")
                        || lc.starts_with("sed -n"))
                    && !session.local_evidence.contains(&format!(
                        "{} Command: {}",
                        crate::evidence_markers::tag::CMD_OK,
                        cmd
                    ))
            }
            _ => false,
        }
}

#[cfg(test)]
mod citation_lookup_bypass_tests {
    use super::is_write_phase_citation_lookup;
    use crate::agent_protocol::AgentAction;
    use crate::cognition::epistemic_session::EpistemicSession;

    #[test]
    fn bypasses_fresh_lookup_and_blocks_dups_or_writes() {
        let tmp = std::env::temp_dir().join(format!("af_crit_lk_{}.rs", std::process::id()));
        let _ = std::fs::write(&tmp, "fn ok() {}\n");
        let p = tmp.to_string_lossy().to_string();
        let mut s = EpistemicSession::new("Read src/lib.rs and write audit.md");
        let mk_chunk = || AgentAction::ReadFileChunk {
            _thought_process: None,
            path: p.clone(),
            start_line: 1,
            max_lines: 20,
            reasoning: "check".into(),
        };
        let mk_grep = || AgentAction::ExecuteCommand {
            _thought_process: None,
            command: format!("grep -n ok {}", p),
            reasoning: "line".into(),
            confidence: 0.9,
        };
        let search = AgentAction::SearchCode {
            _thought_process: None,
            path: p.clone(),
            query: "ok".into(),
            reasoning: "find".into(),
        };
        let bad = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "cat << 'EOF' > audit.md".into(),
            reasoning: "bad".into(),
            confidence: 0.9,
        };
        let write = AgentAction::WriteFile {
            _thought_process: None,
            path: "audit.md".into(),
            content: "x".into(),
            reasoning: "w".into(),
            confidence: 0.9,
        };
        assert!(!is_write_phase_citation_lookup(&s, &[mk_grep()]));
        s.local_evidence.push_str("\n[CRITIC_VETO] fix lines\n");
        assert!(is_write_phase_citation_lookup(&s, &[mk_chunk()]));
        assert!(is_write_phase_citation_lookup(&s, &[search]));
        assert!(is_write_phase_citation_lookup(&s, &[mk_grep()]));
        assert!(!is_write_phase_citation_lookup(&s, &[bad]));
        assert!(!is_write_phase_citation_lookup(&s, &[write]));
        assert!(!is_write_phase_citation_lookup(&s, &[mk_chunk(), mk_grep()]));
        s.local_evidence.push_str(&format!("\n[READ_CHUNK_OK] File: {} | Lines 1-20\n", p));
        assert!(!is_write_phase_citation_lookup(&s, &[mk_chunk()]));
        s.local_evidence.push_str(&format!("\n[CMD_OK] Command: grep -n ok {}\n", p));
        assert!(!is_write_phase_citation_lookup(&s, &[mk_grep()]));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn requires_artifact_and_resets_after_clean_write() {
        let tmp = std::env::temp_dir().join(format!("af_crit_rst_{}.rs", std::process::id()));
        let _ = std::fs::write(&tmp, "fn ok() {}\n");
        let p = tmp.to_string_lossy().to_string();
        let mk_grep = || AgentAction::ExecuteCommand {
            _thought_process: None,
            command: format!("grep -n ok {}", p),
            reasoning: "line".into(),
            confidence: 0.9,
        };
        let mut ro = EpistemicSession::new("Read-only audit of src/lib.rs");
        ro.local_evidence.push_str("\n[WRITE_TRUNCATION] bad\n");
        assert!(!is_write_phase_citation_lookup(&ro, &[mk_grep()]));
        let mut s = EpistemicSession::new("Read src/lib.rs and write audit.md");
        s.local_evidence.push_str("\n[WRITE_TRUNCATION] bad\n");
        assert!(is_write_phase_citation_lookup(&s, &[mk_grep()]));
        s.local_evidence.push_str("\n[WRITE_OK] audit.md\n");
        assert!(!is_write_phase_citation_lookup(&s, &[mk_grep()]));
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod critic_condense_tests {
    use super::{condense_critic_evidence, verification_read_pending};

    #[test]
    fn stub_header_does_not_elide_raw_read_body() {
        let ev = "[READ_OK] r.md\nFULL FILE CONTENT:\nbody line\n[READ_OK] r.md\n[PROPOSITION] r.md -> Defined symbols: File read (1 lines)\n";
        let out = condense_critic_evidence(ev);
        assert!(out.contains("body line"), "{out}");
    }

    #[test]
    fn verification_read_is_pending_after_each_rewrite() {
        let p = "r.md";
        assert!(!verification_read_pending("", p));
        assert!(verification_read_pending("[WRITE_OK] r.md\n", p));
        assert!(!verification_read_pending("[WRITE_OK] r.md\n[READ_OK] r.md\n", p));
        // The last-run bug: rewrite after a read-back must need a new read.
        assert!(verification_read_pending("[WRITE_OK] r.md\n[READ_OK] r.md\n[WRITE_OK] r.md\n", p));
        assert!(!verification_read_pending("[READ_OK] r.md\n", p));
    }

    #[test]
    fn newest_read_of_a_path_survives_and_older_is_elided() {
        let ev = "[READ_OK] a.md\nFULL FILE CONTENT:\nold body\n[PROPOSITION] a.md -> File read (36 lines)\n[CMD_OK] Command: ls\n[READ_OK] a.md\nFULL FILE CONTENT:\nnew body\n";
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("old body"), "{out}");
        assert!(!out.contains("36 lines"), "{out}");
        assert!(out.contains("new body"), "{out}");
        assert!(out.contains("[CMD_OK] Command: ls"), "{out}");
    }

    #[test]
    fn read_before_a_later_write_is_elided() {
        let ev = "[READ_OK] a.md\nFULL FILE CONTENT:\nstale draft\n[WRITE_OK] a.md\n";
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("stale draft"), "{out}");
        assert!(out.contains("[WRITE_OK] a.md"), "{out}");
    }

    #[test]
    fn only_the_newest_veto_keeps_its_body() {
        let ev = "[CRITIC_VETO] first veto\nold detail\n[CMD_OK] Command: ls\n[CRITIC_VETO] second veto\nnew detail\n";
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("old detail"), "{out}");
        assert!(out.contains("older veto elided"), "{out}");
        assert!(out.contains("new detail"), "{out}");
    }

    #[test]
    fn other_paths_and_lowercase_brackets_are_untouched() {
        let ev = "[READ_OK] a.md\nbody a\n[READ_OK] b.md\n[workspace]\nmembers = []\n";
        let out = condense_critic_evidence(ev);
        assert!(out.contains("body a"), "{out}");
        assert!(out.contains("[workspace]"), "{out}");
        assert!(out.contains("members = []"), "{out}");
    }

    #[test]
    fn post_failure_repair_pending_tracks_test_and_conformance_failures() {
        let ev_after_pytest_fail = "[WRITE_OK] glm/tests/test_vision_unit.py\n[ACTION FAILED] OS rejected action: Command failed with status: exit status: 1\n[READ_OK] glm/tests/test_vision_unit.py\n";
        assert!(super::post_failure_code_repair_pending(
            ev_after_pytest_fail,
            "glm/tests/test_vision_unit.py"
        ));
        assert!(!super::post_failure_code_repair_pending(
            ev_after_pytest_fail,
            "analysis_report.txt"
        ));

        let ev_after_replace = format!(
            "{}[REPLACE_LINES_OK] Replaced lines 1-10 in glm/tests/test_vision_unit.py\n",
            ev_after_pytest_fail
        );
        assert!(!super::post_failure_code_repair_pending(
            &ev_after_replace,
            "glm/tests/test_vision_unit.py"
        ));

        let ev_conf = "[WRITE_OK] glm/tests/test_vision_unit.py\n[WRITE_CONFORMANCE_FAILED] The file `glm/tests/test_vision_unit.py`: syntax error\n";
        assert!(super::post_failure_code_repair_pending(ev_conf, "glm/tests/test_vision_unit.py"));
    }

    #[test]
    fn stale_cmd_err_is_elided_after_later_matching_cmd_ok() {
        let ev = concat!(
            "[CMD_ERR] Command: cd /repo && python3 test_slugify.py
",
            "Status: exit status: 1
",
            "[ACTION FAILED] Command execution completed with status: exit status: 1
",
            "STDERR:
ModuleNotFoundError: No module named 'tmp'
",
            "[WRITE_OK] test_slugify.py
",
            "[CMD_OK] Command: python3 test_slugify.py
",
            "Status: exit status: 0
",
            "STDOUT:
All 4 assertions passed.
",
        );
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("ModuleNotFoundError"), "{out}");
        assert!(out.contains("older failure superseded by later [CMD_OK]"), "{out}");
        assert!(out.contains("All 4 assertions passed."), "{out}");
    }
}
