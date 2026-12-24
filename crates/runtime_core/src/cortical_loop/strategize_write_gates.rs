//! Pre-boundary write, truncation, conformance, and query guards.

use super::*;

impl CorticalLoop {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn enforce_write_gates(
        &self,
        session: &mut EpistemicSession,
        mission: &str,
        h_content: &str,
        raw_proposal: &str,
        active_strategy: &mut String,
        current_belief: f32,
        allow_full_rewrite: bool,
        used_coder_recovery: bool,
        actions: &mut Vec<AgentAction>,
    ) -> Option<CortexState> {
        // CODER PATH: recover embedded surgical/inspect JSON accidentally placed in write_file.content,
        // and when a .py write is genuinely defective, preserve any existing passing code on disk.
        if let Some(AgentAction::WriteFile { content, .. }) = actions.first() {
            let trimmed = content.trim();
            if trimmed.starts_with("[{\"type\"") || trimmed.starts_with("{\"type\"") {
                let unwrapped = crate::json_parser::extract_actions(trimmed).ok();
                if let Some(parsed) = unwrapped {
                    if !parsed.is_empty()
                        && parsed.iter().all(|a| !matches!(a, AgentAction::WriteFile { .. }))
                    {
                        self.log(format!(
                            "\x1b[1;33m>> [CODER PATH]\x1b[0m Unwrapped {} embedded surgical/inspect action(s) from write_file payload.",
                            parsed.len()
                        ));
                        *actions = parsed;
                    }
                }
            }
        }
        if !allow_full_rewrite && !used_coder_recovery {
            if let Some(AgentAction::WriteFile { path, .. }) = actions.first() {
                let cleaned = strip_read_bodies_for_markers(&session.local_evidence);
                let big_existing = path.ends_with(".py")
                    && std::fs::read_to_string(path)
                        .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                        .unwrap_or(false);
                if big_existing && cleaned.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
                    if cleaned.matches("[WRITE_REJECTED_EXISTING]").count() >= 4 {
                        return Some(CortexState::Fail { belief: current_belief });
                    }
                    session.local_evidence.push_str(&format!(
                        "[WRITE_REJECTED_EXISTING] `{}` exists and failed conformance; full rewrites are disabled. Emit `diff_patch` or `replace_lines` for the failing lines only.\n",
                        path
                    ));
                    return Some(CortexState::Strategize);
                }
            }
        }
        let coder_target: Option<(String, String)> = match actions.first() {
            Some(AgentAction::WriteFile { path, content, .. }) if path.ends_with(".py") => {
                Some((path.clone(), content.clone()))
            }
            _ => None,
        };
        if let Some((cpath, ccontent)) = coder_target {
            let ms = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
            let mut defects = crate::cortical::python_conformance::python_conformance_defects(
                ms, &cpath, &ccontent,
            );
            defects.extend(
                crate::cortical::python_conformance::python_deliverable_stub_defects_for_objective(
                    ms, &cpath, &ccontent,
                ),
            );
            defects.extend(crate::cortical::python_conformance::python_test_reference_defects(
                ms, &cpath, &ccontent,
            ));
            if cpath.contains("test")
                && !ccontent.contains("def test_")
                && !(crate::cortical::python_conformance::allows_plain_assert_python_script(ms)
                    && crate::cortical_loop::preflight::has_direct_python_entrypoint(&ccontent))
            {
                defects
                    .push("test file must define at least one `def test_*` function".to_string());
            }
            if py_ast_check(&ccontent).await.is_err() {
                defects.push("content does not parse as Python".to_string());
            }
            if !defects.is_empty() {
                let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
                if std::path::Path::new(&cpath).is_file()
                    && cleaned_ev.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                {
                    let failure: String = cleaned_ev
                        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        .map(|i| cleaned_ev[i..].chars().take(16_000).collect())
                        .unwrap_or_default();
                    let current: String = std::fs::read_to_string(&cpath)
                        .map(|c| c.chars().take(40_000).collect())
                        .unwrap_or_default();
                    if !current.trim().is_empty() {
                        defects = vec![format!(
                            "Fix ONLY the failing parts below and keep all passing tests/helpers intact.\nLatest conformance failure:\n{}\nCURRENT FILE (keep what passes, fix what fails):\n{}",
                            failure, current
                        )];
                    }
                }
                let targets: Vec<String> = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .map(|a| a.path.clone())
                    .collect();
                let open_gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap());
                if let Some((unread, next_read, gap_opt)) = unread_source_ref_for_write(
                    session.contract.read_only,
                    &session.contract.objective,
                    &targets,
                    &session.local_evidence,
                    session.coverage.current_path(),
                    open_gap,
                    &cpath,
                ) {
                    self.log(format!(
                        "\x1b[1;35m>> [PRE-CODER READ GATE]\x1b[0m                         Skipping [CODER PATH] on `{}`; reading `{}` first.",
                        cpath, unread
                    ));
                    *active_strategy = next_read;
                    let act = if let Some((gs, ge)) = gap_opt {
                        AgentAction::ReadFileChunk {
                            path: unread,
                            start_line: gs as usize,
                            max_lines: ((ge - gs + 1) as usize).max(1),
                            _thought_process: None,
                            reasoning: "Close coverage gap before codegen.".to_string(),
                        }
                    } else {
                        AgentAction::ReadFile {
                            path: unread,
                            _thought_process: None,
                            reasoning: "Read referenced source before codegen.".to_string(),
                        }
                    };
                    *actions = vec![act];
                } else {
                    let sum: String = defects.join("; ").chars().take(240).collect();
                    self.log(format!(
                        "\x1b[1;35m>> [CODER PATH]\x1b[0m `{}` defective                         ({}); regenerating via raw completion.",
                        cpath, sum
                    ));
                    if let Some(code) = self.coder_write(session, mission, &cpath, &defects).await {
                        let merged = merge_preserving_passing_tests(&cpath, &code);
                        if let Some(AgentAction::WriteFile { content, .. }) = actions.first_mut() {
                            *content = merged;
                        }
                    }
                }
            }
        }

        // TRUNCATION GATE: a report/audit deliverable (.md/.txt) that is
        // tiny or ends inside an unclosed ``` code fence was almost
        // certainly cut off by the model's output-token limit. Without
        // this gate the truncated stub gets `[WRITE_OK]`, the auto-verify
        // read blesses it, and `[CORTEX TERMINAL]` fires on a deliverable
        // that is ~15% complete (observed: phase1_audit.md ending with
        // `return format!(` on the first mission after the preflight fix).
        //
        // Reject up to twice, then allow through with a warning so a
        // genuinely output-limited model can still terminate.
        if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first_mut() {
            let deliverable = path.ends_with(".md") || path.ends_with(".txt");
            let allowed_deliverable = is_allowed_deliverable_target(session, path);
            if deliverable && allowed_deliverable {
                let norm_content =
                    crate::cortical_loop::write_gate::normalize_diff_hunk_headers(content.as_str());
                *content = norm_content;
                let mut contract_defects =
                    deliverable_contract_defects(&session.contract.objective, content);
                let semantic = crate::completion_engine::requires_semantic_verification(
                    &session.contract.objective,
                ) || !deliverable_contract_defects(&session.contract.objective, "")
                    .is_empty();
                let (mut unclosed_fence, mut truncated_ending, mut tiny) =
                    deliverable_truncation_flags(content, semantic);
                let obj_l = session.contract.objective.to_ascii_lowercase();
                let prose_rep = obj_l.contains("report")
                    || obj_l.contains("audit")
                    || obj_l.contains("summary")
                    || obj_l.contains("findings");
                use crate::completion_engine::CompletionCondition as CC;
                let has_cmd = session.contract.conditions.iter().any(|c| {
                    matches!(
                        c,
                        CC::CommandExecutionVerified { .. }
                            | CC::MathematicalExecutionVerified { .. }
                            | CC::CommandMarkerAcquired
                    )
                });
                if path.ends_with(".txt")
                    && !semantic
                    && !prose_rep
                    && !content.trim().is_empty()
                    && (has_cmd || obj_l.contains("output") || obj_l.contains("stdout"))
                {
                    tiny = false;
                }
                let mut incomplete = unclosed_fence || truncated_ending;
                let mut missing_contract = !contract_defects.is_empty();

                // Strip read-file bodies so the gate's own source text
                // (which contains the literal "[WRITE_TRUNCATION]" marker)
                // cannot poison the counter when strategize.rs itself was
                // read this session.
                let stripped = strip_read_bodies_for_markers(&session.local_evidence);
                let since = stripped
                    .rfind(&format!("[WRITE_OK] {}", path))
                    .or_else(|| stripped.rfind(crate::evidence_markers::tag::WRITE_OK))
                    .map(|i| i + 1)
                    .unwrap_or(0);
                let prior = stripped[since..].matches("[WRITE_TRUNCATION]").count();

                let collapsed_single_line =
                    contract_defects.iter().any(|d| d.contains("collapsed onto"));
                if should_synthesize_fallback(
                    incomplete,
                    tiny,
                    missing_contract,
                    prior,
                    collapsed_single_line,
                ) {
                    let mut initial_reasons: Vec<String> = Vec::new();
                    if unclosed_fence {
                        initial_reasons.push("ends inside an unclosed ``` code fence".to_string());
                    }
                    if truncated_ending {
                        initial_reasons.push("ends mid-structure".to_string());
                    }
                    if tiny {
                        initial_reasons.push("too short to be a complete report".to_string());
                    }
                    initial_reasons.extend(contract_defects.clone());
                    let summary: String = initial_reasons.join("; ").chars().take(240).collect();
                    let path_owned = path.clone();
                    let draft_owned = content.clone();
                    self.log(format!(
                        "\x1b[1;35m>> [DELIVERABLE PATH]\x1b[0m `{}` defective ({}); synthesizing via raw completion.",
                        path_owned, summary
                    ));
                    if let Some(doc) = self
                        .deliverable_write(
                            session,
                            &path_owned,
                            &initial_reasons,
                            &draft_owned,
                            semantic,
                        )
                        .await
                    {
                        if let Some(AgentAction::WriteFile { content: dst, .. }) =
                            actions.first_mut()
                        {
                            *dst = doc;
                            contract_defects =
                                deliverable_contract_defects(&session.contract.objective, dst);
                            let flags = deliverable_truncation_flags(dst, semantic);
                            unclosed_fence = flags.0;
                            truncated_ending = flags.1;
                            tiny = flags.2;
                            incomplete = unclosed_fence || truncated_ending;
                            missing_contract = !contract_defects.is_empty();
                        }
                    }
                }

                let max_rejects = if incomplete || tiny { 3 } else { 5 };
                if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() {
                    if (incomplete || tiny || missing_contract) && prior < max_rejects {
                        let mut reasons: Vec<String> = Vec::new();
                        if unclosed_fence {
                            reasons.push("ends inside an unclosed ``` code fence".to_string());
                        }
                        if truncated_ending {
                            reasons.push(
                            "ends mid-structure (dangling word/punctuation or unbalanced backticks)"
                                .to_string(),
                        );
                        }
                        if tiny {
                            reasons.push("too short to be a complete report".to_string());
                        }
                        reasons.extend(contract_defects.clone());
                        let reason = format!(" ({})", reasons.join("; "));
                        let size_hint = crate::cortical_loop::write_gate::build_size_hint(content);
                        let obs = crate::cortical_loop::write_gate::build_rejection_observation(
                            path, content, &reason, &size_hint,
                        );
                        self.log(format!(
                        "\x1b[1;31m>> [WRITE_TRUNCATION]\x1b[0m Rejecting incomplete deliverable `{}` ({} bytes, unclosed_fence={}, truncated_ending={}, missing_contract={}, prior_rejects={})",
                        path, content.len(), unclosed_fence, truncated_ending, missing_contract, prior
                    ));
                        session.local_evidence.push_str(&obs);
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.05);
                        }
                        return Some(CortexState::Strategize);
                    } else if incomplete || tiny || missing_contract {
                        session.local_evidence.push_str(&format!(
                        "\n[WRITE_TRUNCATION_TERMINAL] Refused incomplete deliverable '{}' after {} rejections. No WRITE_OK or completion claim is authorized.\n",
                        path, prior
                    ));
                        return Some(CortexState::Fail { belief: current_belief });
                    }
                }
            } else if path.ends_with(".py")
                || path.ends_with(".rs")
                || path.ends_with(".ts")
                || path.ends_with(".js")
                || path.ends_with(".sh")
            {
                let trimmed = content.trim();
                let line_count = content.lines().count();
                let import_only_stub = (line_count <= 2 && trimmed.len() < 160)
                    && (trimmed.starts_with("from __future__")
                        || trimmed.starts_with("import ")
                        || trimmed.starts_with("from "));
                let has_py_structure = trimmed.contains("def ")
                    || trimmed.contains("class ")
                    || trimmed.contains("import ")
                    || trimmed.contains("from ");
                let ms_scope = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
                let direct_py_run =
                    crate::cortical::python_conformance::allows_plain_assert_python_script(
                        ms_scope,
                    );
                let is_py_test = path.contains("test") && path.ends_with(".py");
                let missing_test_defs = if !is_py_test {
                    false
                } else if direct_py_run {
                    let has_top_assert = content.lines().any(|l| l.starts_with("assert "));
                    let invokes_tests = content.contains("__main__")
                        || content.lines().any(|l| {
                            !l.starts_with(' ')
                                && !l.starts_with('\t')
                                && l.trim_start().starts_with("test_")
                                && l.contains('(')
                        });
                    !has_top_assert && !(content.contains("def test_") && invokes_tests)
                } else {
                    !content.contains("def test_")
                };
                let prose_not_code =
                    path.ends_with(".py") && !has_py_structure && trimmed.len() > 30;
                let py_defects = if path.ends_with(".py") {
                    let ms = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
                    let mut d = crate::cortical::python_conformance::python_conformance_defects(
                        ms, path, content,
                    );
                    d.extend(
                        crate::cortical::python_conformance::python_deliverable_stub_defects_for_objective(
                            ms, path, content,
                        ),
                    );
                    d
                } else {
                    Vec::new()
                };
                if import_only_stub || !py_defects.is_empty() || prose_not_code || missing_test_defs
                {
                    let stripped = strip_read_bodies_for_markers(&session.local_evidence);
                    let since = stripped
                        .rfind(&format!("[WRITE_OK] {}", path))
                        .or_else(|| stripped.rfind(crate::evidence_markers::tag::WRITE_OK))
                        .map(|i| i + 1)
                        .unwrap_or(0);
                    let prior = stripped[since..].matches("[WRITE_TRUNCATION]").count()
                        + stripped[since..].matches(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).count()
                        + stripped[since..].matches("[PRIOR_CONFORMANCE_FAILED]").count();
                    if prior < 2 {
                        let mut reasons: Vec<String> = Vec::new();
                        if import_only_stub {
                            reasons.push(format!(
                                "looks like an incomplete import stub ({} bytes, {} line(s))",
                                trimmed.len(),
                                line_count
                            ));
                        }
                        if prose_not_code {
                            reasons.push(
                                  "content is not valid Python code (no def/class/import found) -- emit ACTUAL SOURCE CODE, not a prose description of code".to_string(),
                              );
                        }
                        if missing_test_defs {
                            reasons.push(
                                "test file must define at least one `def test_*` function"
                                    .to_string(),
                            );
                        }
                        reasons.extend(py_defects.clone());
                        let obs = format!(
                            "[WRITE_TRUNCATION] write_file `{}` rejected: {}.\n\
                             Emit the COMPLETE runnable file in ONE write_file call with real \\n newlines. Never emit a one-line import stub or placeholder.\n",
                            path,
                            reasons.join("; ")
                        );
                        self.log(format!(
                            "\x1b[1;31m>> [WRITE_TRUNCATION]\x1b[0m Rejecting incomplete code write `{}` ({} bytes, lines={}, py_defects={}, prior_rejects={})",
                            path, trimmed.len(), line_count, py_defects.len(), prior
                        ));
                        session.local_evidence.push_str(&obs);
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.05);
                        }
                        return Some(CortexState::Strategize);
                    } else {
                        // HARD REJECT + CODER ESCALATION: after 2 prior
                        // rejections, the content is persistently broken
                        // (prose, stub, or defective). Never let it fall
                        // through to a raw write. Record the failure and
                        // escalate to the coder path on the next turn.
                        let mut reasons: Vec<String> = Vec::new();
                        if import_only_stub {
                            reasons.push(format!(
                                "import stub ({} bytes, {} lines)",
                                trimmed.len(),
                                line_count
                            ));
                        }
                        if prose_not_code {
                            reasons.push("content is prose, not source code".to_string());
                        }
                        if missing_test_defs {
                            reasons.push("zero `def test_*` functions".to_string());
                        }
                        reasons.extend(py_defects.clone());
                        self.log(format!(
                            "\x1b[1;31m>> [WRITE_REJECTED_TERMINAL]\x1b[0m Code write `{}` rejected after {} prior attempts: {}. Escalating to coder.",
                            path, prior, reasons.join("; ")
                        ));
                        session.local_evidence.push_str(&format!(
                            "\n[WRITE_REJECTED_TERMINAL] write_file `{}` rejected after {} attempts: {}. \
                             The `content` field must be the actual file source code (valid Python/RS/TS starting with imports or definitions), \
                             NOT a prose description of what you plan to write. \
                             If you cannot emit valid code, respond with {{\"type\":\"coder_write\",\"path\":\"{}\"}} to hand off to the code generator.\n",
                            path, prior, reasons.join("; "), path
                        ));
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.10);
                        }
                        return Some(CortexState::Strategize);
                    }
                }
            }
        }

        if let Some(AgentAction::SearchCode { path, query, .. }) = actions
            .iter()
            .find(|a| matches!(a, AgentAction::SearchCode { query, .. } if query.trim().is_empty()))
        {
            let example_hint = if let Some(rest) = active_strategy.strip_prefix("search_code:") {
                if let Some((exp_p, exp_q)) = rest.split_once(':') {
                    format!(
                        " For strategy `{}`, emit {{\"type\":\"search_code\",\"path\":\"{}\",\"query\":\"{}\",\"reasoning\":\"...\"}}.",
                        active_strategy,
                        exp_p.trim(),
                        exp_q.trim()
                    )
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let msg = format!(
                "[PARSE_FAULT] `search_code` rejected: `query` must be non-empty (got path=`{}` query=`{}`). Put the directory/file scope in `path` and the search term in `query`.{}\n",
                path, query, example_hint
            );
            self.log(format!("\x1b[1;31m>> [SEARCH SCHEMA FAULT]\x1b[0m {}", msg.trim()));
            let snippet: String = raw_proposal.chars().take(500).collect();
            let repeats = session.local_evidence.matches(snippet.as_str()).count();
            if repeats >= 2 {
                return Some(CortexState::Fail { belief: current_belief });
            }
            session.local_evidence.push_str(&msg);
            if let Some(h_id) = session.best_hypothesis_id {
                Self::decay_hypothesis_belief(session, h_id, 0.02);
            }
            return Some(CortexState::Strategize);
        }

        // HARD CORTEX BOUNDARY:
        // The first executable action must operationalize the strategy
        // selected by the Cortex. The Strategist is not allowed to silently
        // replace the selected strategy with an independently chosen action.
        //
        // EXPLICIT SEARCHMEMORY CONTRACT:
        // When the original directive explicitly names SearchMemory and
        // contains a semantic target introduced by "recall prior memory
        // specifically about", that target is user-authoritative. The
        // Strategist may choose the native action and provide reasoning,
        // but it must not compress the requested semantic query into a
        // generic substitute such as "host metrics".
        if h_content.starts_with("search_memory:") {
            if let Some(authoritative_query) =
                crate::cortical::util::extract_explicit_search_memory_query(mission)
            {
                if let Some(AgentAction::SearchMemory { _thought_process: None, query, .. }) =
                    actions.first_mut()
                {
                    if query.trim() != authoritative_query {
                        self.log(format!(
                            "[CORTEX] Preserving authoritative SearchMemory query: {}",
                            authoritative_query
                        ));
                        *query = authoritative_query;
                    }
                }
            }
        }

        // Contract-first recon: the forced target is authoritative. Do not let the
        // strategist substitute another path/query.
        if let Some((fpath, fquery)) =
            crate::action_gate::forced_search_from_evidence(&session.local_evidence)
        {
            let ftarget = format!("{}:{}", fpath, fquery);
            if !crate::evidence_markers::search_checked_satisfied(&session.local_evidence, &ftarget)
            {
                if let Some(AgentAction::SearchCode { path, query, .. }) = actions.first_mut() {
                    if path.trim() != fpath || !query.trim().eq_ignore_ascii_case(&fquery) {
                        self.log(format!(
                            "[CORTEX] Rewriting search_code to forced target {}",
                            ftarget
                        ));
                        *path = fpath;
                        *query = fquery;
                    }
                }
            }
        }

        None
    }
}
