//! Pre-boundary write, truncation, conformance, and query guards.

use super::*;

fn collect_python_write_defects_sync(mission: &str, path: &str, content: &str) -> Vec<String> {
    let ms = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
    let mut defects =
        crate::cortical::python_conformance::python_conformance_defects(ms, path, content);
    defects.extend(
        crate::cortical::python_conformance::python_deliverable_stub_defects_for_objective(
            ms, path, content,
        ),
    );
    defects.extend(crate::cortical::python_conformance::python_test_reference_defects(
        ms, path, content,
    ));
    if path.contains("test")
        && !content.contains("def test_")
        && !(crate::cortical::python_conformance::allows_plain_assert_python_script(ms)
            && crate::cortical_loop::preflight::has_direct_python_entrypoint(content))
    {
        defects.push("test file must define at least one `def test_*` function".to_string());
    }
    defects
}

fn prior_write_reject_count(local_evidence: &str, path: &str, include_conformance: bool) -> usize {
    // Strip read-file bodies so literal marker mentions inside read source cannot poison the count.
    let stripped = strip_read_bodies_for_markers(local_evidence);
    let since = stripped
        .rfind(&format!("{} {}", crate::evidence_markers::tag::WRITE_OK, path))
        .or_else(|| stripped.rfind(crate::evidence_markers::tag::WRITE_OK))
        .map(|i| i + 1)
        .unwrap_or(0);
    let trunc = stripped[since..].matches(crate::evidence_markers::tag::WRITE_TRUNCATION).count();
    if !include_conformance {
        return trunc;
    }
    trunc
        + stripped[since..].matches(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).count()
        + stripped[since..].matches(crate::evidence_markers::tag::PRIOR_CONFORMANCE_FAILED).count()
}

fn is_plain_cmd_output_txt(
    session: &EpistemicSession,
    path: &str,
    content: &str,
    semantic: bool,
) -> bool {
    if !path.ends_with(".txt") || semantic || content.trim().is_empty() {
        return false;
    }
    let obj_l = session.contract.objective.to_ascii_lowercase();
    let prose_rep = obj_l.contains("report")
        || obj_l.contains("audit")
        || obj_l.contains("summary")
        || obj_l.contains("findings");
    if prose_rep {
        return false;
    }
    use crate::completion_engine::CompletionCondition as CC;
    let has_cmd = session.contract.conditions.iter().any(|c| {
        matches!(
            c,
            CC::CommandExecutionVerified { .. }
                | CC::MathematicalExecutionVerified { .. }
                | CC::CommandMarkerAcquired
        )
    });
    has_cmd || obj_l.contains("output") || obj_l.contains("stdout")
}

fn missing_python_test_defs(mission: &str, path: &str, content: &str) -> bool {
    if !(path.contains("test") && path.ends_with(".py")) {
        return false;
    }
    let ms_scope = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
    if crate::cortical::python_conformance::allows_plain_assert_python_script(ms_scope) {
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
    }
}

fn is_empty_jsts_stub(path: &str, content: &str) -> bool {
    (path.ends_with(".ts") || path.ends_with(".js"))
        && !(content.contains("function ")
            || content.contains("export ")
            || content.contains("import ")
            || content.contains("const ")
            || content.contains("let ")
            || content.contains("var ")
            || content.contains("class ")
            || content.contains("interface ")
            || content.contains("type ")
            || content.contains("=>")
            || content.contains("return "))
}

impl CorticalLoop {
    fn unwrap_embedded_write_payload(&self, actions: &mut Vec<AgentAction>) {
        if let Some(AgentAction::WriteFile { content, .. }) = actions.first() {
            let trimmed = content.trim();
            if trimmed.starts_with("[{\"type\"") || trimmed.starts_with("{\"type\"") {
                if let Ok(parsed) = crate::json_parser::extract_actions(trimmed) {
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
    }

    fn gate_existing_failing_python_write(
        &self,
        session: &mut EpistemicSession,
        current_belief: f32,
        allow_full_rewrite: bool,
        used_coder_recovery: bool,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        if allow_full_rewrite || used_coder_recovery {
            return None;
        }
        let Some(AgentAction::WriteFile { path, .. }) = actions.first() else {
            return None;
        };
        let cleaned = strip_read_bodies_for_markers(&session.local_evidence);
        let big_existing = path.ends_with(".py")
            && std::fs::read_to_string(path)
                .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                .unwrap_or(false);
        if big_existing && cleaned.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        {
            if cleaned.matches("[WRITE_REJECTED_EXISTING]").count() >= 4 {
                return Some(CortexState::Fail { belief: current_belief });
            }
            session.local_evidence.push_str(&format!(
                "[WRITE_REJECTED_EXISTING] `{}` exists and failed conformance; full rewrites are disabled. Emit `diff_patch` or `replace_lines` for the failing lines only.\n",
                path
            ));
            return Some(CortexState::Strategize);
        }
        None
    }

    async fn repair_defective_python_write(
        &self,
        session: &mut EpistemicSession,
        mission: &str,
        active_strategy: &mut String,
        actions: &mut Vec<AgentAction>,
    ) {
        let Some((cpath, ccontent)) = (match actions.first() {
            Some(AgentAction::WriteFile { path, content, .. }) if path.ends_with(".py") => {
                Some((path.clone(), content.clone()))
            }
            _ => None,
        }) else {
            return;
        };

        let mut defects = collect_python_write_defects_sync(mission, &cpath, &ccontent);
        if py_ast_check(&ccontent).await.is_err() {
            defects.push("content does not parse as Python".to_string());
        }
        if defects.is_empty() {
            return;
        }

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

        let targets: Vec<String> =
            session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
        let open_gap =
            session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap());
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
                let merged = merge_preserving_passing_tests_with_evidence(
                    &cpath,
                    &code,
                    &session.local_evidence,
                );
                if let Some(AgentAction::WriteFile { content, .. }) = actions.first_mut() {
                    *content = merged;
                }
            }
        }
    }

    async fn gate_deliverable_truncation(
        &self,
        session: &mut EpistemicSession,
        current_belief: f32,
        actions: &mut [AgentAction],
    ) -> Option<CortexState> {
        let Some(AgentAction::WriteFile { path, content, .. }) = actions.first_mut() else {
            return None;
        };
        let deliverable = path.ends_with(".md") || path.ends_with(".txt");
        if !(deliverable && is_allowed_deliverable_target(session, path)) {
            return None;
        }
        *content = crate::cortical_loop::write_gate::normalize_diff_hunk_headers(content.as_str());
        let mut contract_defects =
            deliverable_contract_defects(&session.contract.objective, content);
        let semantic =
            crate::completion_engine::requires_semantic_verification(&session.contract.objective)
                || !deliverable_contract_defects(&session.contract.objective, "").is_empty();
        let (mut unclosed_fence, mut truncated_ending, mut tiny) =
            deliverable_truncation_flags(content, semantic);
        if is_plain_cmd_output_txt(session, path, content, semantic) {
            tiny = false;
        }
        let mut incomplete = unclosed_fence || truncated_ending;
        let mut missing_contract = !contract_defects.is_empty();
        let prior = prior_write_reject_count(&session.local_evidence, path, false);
        let collapsed_single_line = contract_defects.iter().any(|d| d.contains("collapsed onto"));

        let citation_stall = missing_contract
            && prior >= 1
            && contract_defects
                .iter()
                .any(|d| d.starts_with("citation ") || d.contains("`file:line`"));
        if should_synthesize_fallback(
            incomplete,
            tiny,
            missing_contract,
            prior,
            collapsed_single_line,
        ) || citation_stall
        {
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
                .deliverable_write(session, &path_owned, &initial_reasons, &draft_owned, semantic)
                .await
            {
                if let Some(AgentAction::WriteFile { content: dst, .. }) = actions.first_mut() {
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

        let max_rejects = if incomplete || tiny { 3 } else { 8 };
        let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() else {
            return None;
        };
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
            reasons.extend(contract_defects);
            let reason = format!(" ({})", reasons.join("; "));
            let size_hint = if incomplete || tiny {
                crate::cortical_loop::write_gate::build_size_hint(content)
            } else {
                String::new()
            };
            let obs = crate::cortical_loop::write_gate::build_rejection_observation(
                path, content, &reason, &size_hint,
            );
            let tag = if incomplete || tiny { "WRITE_TRUNCATION" } else { "WRITE_CONTRACT" };
            let kind = if incomplete || tiny { "incomplete deliverable" } else { "deliverable" };
            self.log(format!(
                "\x1b[1;31m>> [{}]\x1b[0m Rejecting {} `{}` ({} bytes, unclosed_fence={}, truncated_ending={}, missing_contract={}, prior_rejects={}{})",
                tag, kind, path, content.len(), unclosed_fence, truncated_ending, missing_contract, prior, reason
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
        None
    }

    fn gate_code_write_stub_or_defects(
        &self,
        session: &mut EpistemicSession,
        mission: &str,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() else {
            return None;
        };
        if !(path.ends_with(".py")
            || path.ends_with(".rs")
            || path.ends_with(".ts")
            || path.ends_with(".js")
            || path.ends_with(".sh"))
        {
            return None;
        }
        let deliverable = path.ends_with(".md") || path.ends_with(".txt");
        if deliverable && is_allowed_deliverable_target(session, path) {
            return None;
        }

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
        let missing_test_defs = missing_python_test_defs(mission, path, content);
        let prose_not_code = path.ends_with(".py") && !has_py_structure && trimmed.len() > 30;
        let first_non_empty = content.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let norm_path = path.trim().trim_start_matches("./");
        let path_echo_header = first_non_empty.trim_start_matches("./") == norm_path;
        let empty_jsts_stub = is_empty_jsts_stub(path, content);
        let py_defects = if path.ends_with(".py") {
            let ms = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
            let mut d =
                crate::cortical::python_conformance::python_conformance_defects(ms, path, content);
            d.extend(
                crate::cortical::python_conformance::python_deliverable_stub_defects_for_objective(
                    ms, path, content,
                ),
            );
            d
        } else {
            Vec::new()
        };

        if !(import_only_stub
            || !py_defects.is_empty()
            || prose_not_code
            || path_echo_header
            || empty_jsts_stub
            || missing_test_defs)
        {
            return None;
        }

        let prior = prior_write_reject_count(&session.local_evidence, path, true);
        if prior < 2 {
            let mut reasons: Vec<String> = Vec::new();
            if path_echo_header {
                reasons.push(format!(
                    "first line echoes file path `{}` instead of source code",
                    first_non_empty
                ));
            }
            if empty_jsts_stub {
                reasons.push(
                    "JS/TS file has no declarations, exports, imports, or functions".to_string(),
                );
            }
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
                reasons
                    .push("test file must define at least one `def test_*` function".to_string());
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
        }

        let mut reasons: Vec<String> = Vec::new();
        if path_echo_header {
            reasons.push("first line echoes file path".to_string());
        }
        if empty_jsts_stub {
            reasons.push("empty JS/TS stub with no declarations".to_string());
        }
        if import_only_stub {
            reasons.push(format!("import stub ({} bytes, {} lines)", trimmed.len(), line_count));
        }
        if prose_not_code {
            reasons.push("content is prose, not source code".to_string());
        }
        if missing_test_defs {
            reasons.push("zero `def test_*` functions".to_string());
        }
        reasons.extend(py_defects);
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
        Some(CortexState::Strategize)
    }

    fn gate_empty_search_query(
        &self,
        session: &mut EpistemicSession,
        raw_proposal: &str,
        active_strategy: &str,
        current_belief: f32,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        let Some(AgentAction::SearchCode { path, query, .. }) = actions.iter().find(
            |a| matches!(a, AgentAction::SearchCode { query, .. } if query.trim().is_empty()),
        ) else {
            return None;
        };
        let example_hint = active_strategy
            .strip_prefix("search_code:")
            .and_then(|rest| rest.split_once(':'))
            .map(|(exp_p, exp_q)| {
                format!(
                    " For strategy `{}`, emit {{\"type\":\"search_code\",\"path\":\"{}\",\"query\":\"{}\",\"reasoning\":\"...\"}}.",
                    active_strategy,
                    exp_p.trim(),
                    exp_q.trim()
                )
            })
            .unwrap_or_default();
        let msg = format!(
            "[PARSE_FAULT] `search_code` rejected: `query` must be non-empty (got path=`{}` query=`{}`). Put the directory/file scope in `path` and the search term in `query`.{}\n",
            path, query, example_hint
        );
        self.log(format!("\x1b[1;31m>> [SEARCH SCHEMA FAULT]\x1b[0m {}", msg.trim()));
        let snippet: String = raw_proposal.chars().take(500).collect();
        if session.local_evidence.matches(snippet.as_str()).count() >= 2 {
            return Some(CortexState::Fail { belief: current_belief });
        }
        session.local_evidence.push_str(&msg);
        if let Some(h_id) = session.best_hypothesis_id {
            Self::decay_hypothesis_belief(session, h_id, 0.02);
        }
        Some(CortexState::Strategize)
    }

    fn enforce_search_and_memory_targets(
        &self,
        session: &EpistemicSession,
        mission: &str,
        h_content: &str,
        actions: &mut [AgentAction],
    ) {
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
    }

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
        self.unwrap_embedded_write_payload(actions);
        if let Some(state) = self.gate_existing_failing_python_write(
            session,
            current_belief,
            allow_full_rewrite,
            used_coder_recovery,
            actions,
        ) {
            return Some(state);
        }
        self.repair_defective_python_write(session, mission, active_strategy, actions).await;
        if let Some(state) =
            self.gate_deliverable_truncation(session, current_belief, actions).await
        {
            return Some(state);
        }
        if let Some(state) = self.gate_code_write_stub_or_defects(session, mission, actions) {
            return Some(state);
        }
        if let Some(state) = self.gate_empty_search_query(
            session,
            raw_proposal,
            active_strategy,
            current_belief,
            actions,
        ) {
            return Some(state);
        }
        self.enforce_search_and_memory_targets(session, mission, h_content, actions);
        None
    }
}
