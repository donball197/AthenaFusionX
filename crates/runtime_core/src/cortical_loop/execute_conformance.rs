//! Post-write conformance verification, failure tracking, and pass recording.

use super::*;

struct ConformanceFailureContext {
    slice_blocks: Vec<String>,
    conf_state_hashes: Vec<(String, String)>,
    conf_state_reasons: Vec<(String, String, String)>,
    any_existing_multiline: bool,
    any_patchable_fn: bool,
}

impl CorticalLoop {
    pub(super) async fn post_write_conformance_gate(
        &self,
        session: &mut EpistemicSession,
        mutation_paths: &[String],
        latest_evidence: &str,
    ) -> Option<CortexState> {
        if !session.contract.read_only
            && (latest_evidence.contains(crate::evidence_markers::tag::WRITE_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::WRITE_NOOP)
                || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK))
        {
            let objective = session.contract.objective.clone();
            let (failures, passed_pytests) =
                self.collect_conformance_failures(session, &objective, mutation_paths).await;
            if !failures.is_empty() {
                return Some(
                    self.record_conformance_failures(session, &failures, latest_evidence).await,
                );
            }
            self.record_conformance_passed(
                session,
                mutation_paths,
                latest_evidence,
                &passed_pytests,
            )
            .await;
        }
        None
    }

    async fn collect_conformance_failures(
        &self,
        session: &mut EpistemicSession,
        objective: &str,
        mutation_paths: &[String],
    ) -> (Vec<String>, Vec<(String, String)>) {
        let mut failures: Vec<String> = Vec::new();
        let mut passed_pytests: Vec<(String, String)> = Vec::new();
        collect_literal_content_failures(session, objective, mutation_paths, &mut failures).await;

        for p in mutation_paths.iter().filter(|p| {
            p.ends_with(".py") || p.ends_with(".rs") || p.ends_with(".ts") || p.ends_with(".js")
        }) {
            let content = match tokio::fs::read_to_string(p).await {
                Ok(content) => content,
                Err(err) => {
                    failures.push(format!(
                        "`{}`: unable to read file for conformance verification: {}",
                        p, err
                    ));
                    continue;
                }
            };
            let mut defects: Vec<String> = Vec::new();
            if p.ends_with(".py") {
                defects.extend(python_conformance_defects(objective, p, &content));
                defects.extend(
                    crate::cortical::python_conformance::python_deliverable_stub_defects_for_objective(
                        objective, p, &content,
                    ),
                );
                if let Some(err) = python_syntax_error(p).await {
                    defects.push(format!("syntax error: {}", err));
                }
                if crate::cortical::python_conformance::is_python_test_file(p) {
                    defects.extend(super::strategize::python_test_file_defects(
                        objective, p, &content,
                    ));
                }
                defects.extend(crate::cortical::python_conformance::python_test_reference_defects(
                    objective, p, &content,
                ));
                if defects.is_empty()
                    && crate::cortical::python_conformance::is_python_test_file(p)
                    && !objective.to_ascii_lowercase().contains("failing test")
                    && !objective.to_ascii_lowercase().contains("xfail")
                {
                    run_python_test_checks(
                        session,
                        objective,
                        p,
                        &content,
                        &mut defects,
                        &mut passed_pytests,
                    )
                    .await;
                }
                if defects.is_empty() {
                    run_opt_in_ref_coverage_gate(p, &mut defects).await;
                }
            } else {
                defects.extend(non_python_deliverable_defects(&content));
            }
            if !defects.is_empty() {
                failures.push(format!("`{}`: {}", p, defects.join("; ")));
            }
        }

        collect_report_artifact_failures(session, mutation_paths, &mut failures).await;
        (failures, passed_pytests)
    }

    async fn record_conformance_failures(
        &self,
        session: &mut EpistemicSession,
        failures: &[String],
        latest_evidence: &str,
    ) -> CortexState {
        let ctx = build_conformance_failure_slices(failures).await;
        let message = format_conformance_failure_message(
            failures,
            ctx.any_existing_multiline,
            ctx.any_patchable_fn,
        );
        self.log(format!("\x1b[1;31m>> [WRITE CONFORMANCE] {}\x1b[0m", message));

        // Invalidate the specific failed write(s) so completion
        // conditions cannot treat them as satisfied. Unrelated
        // evidence is preserved. The failure marker blocks HALT.
        for fail in failures {
            let path_part = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            if !path_part.is_empty() {
                invalidate_failed_write_evidence(
                    &mut session.local_evidence,
                    latest_evidence,
                    path_part,
                );
            }
        }
        if !ctx.slice_blocks.is_empty() {
            replace_conformance_file_slices(&mut session.local_evidence, &ctx.slice_blocks);
        }

        let made_progress =
            update_conformance_progress(&mut session.local_evidence, latest_evidence, &message);
        append_conf_state_tags(
            &mut session.local_evidence,
            &ctx.conf_state_hashes,
            &ctx.conf_state_reasons,
            &message,
        );

        // LEARNING LOOP: record genuine non-progress stalls under the real strategy
        if !made_progress {
            self.record_conformance_stall_episode(session, latest_evidence).await;
        }
        if conformance_terminal_exhausted(&session.local_evidence) {
            session.local_evidence.push_str(
                "[WRITE_CONFORMANCE_TERMINAL] Could not produce a conforming file after sustained non-progress attempts. No WRITE_OK or completion claim is authorized.\n",
            );
            return CortexState::Fail { belief: 0.0 };
        }
        CortexState::Strategize
    }

    async fn record_conformance_stall_episode(
        &self,
        session: &EpistemicSession,
        latest_evidence: &str,
    ) {
        let strat_label = if latest_evidence
            .contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || latest_evidence.contains(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
        {
            "patch_function"
        } else if latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK) {
            "diff_patch"
        } else if latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK) {
            "replace_lines"
        } else {
            "write_file"
        };
        let conds: Vec<String> =
            session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
        crate::episodic::record_outcome_with_signature(
            &self.client,
            "http://127.0.0.1:9380/v1/embeddings",
            &session.contract.objective,
            &conds,
            strat_label,
            crate::episodic::EpisodeOutcome::Stalled,
            "cortical_loop",
        )
        .await;
    }

    async fn record_conformance_passed(
        &self,
        session: &mut EpistemicSession,
        mutation_paths: &[String],
        latest_evidence: &str,
        passed_pytests: &[(String, String)],
    ) {
        // All candidate Python paths passed conformance. Remove stale
        // failure records/slices and record a positive [CONFORMANCE_PASSED]
        // marker so downstream halt synthesis and verification see the pass.
        // Reports count only if verified (they carry the terminator).
        let checked = |p: &str| {
            p.ends_with(".py")
                || ((p.ends_with(".md") || p.ends_with(".txt"))
                    && std::fs::read_to_string(p).is_ok_and(|c| c.contains("END OF REPORT")))
        };
        if mutation_paths.iter().any(|p| checked(p)) {
            session.local_evidence = strip_stale_conformance_artifacts(&session.local_evidence);
            credit_delegated_pytest_commands(session, passed_pytests, |msg| self.log(msg));
            let py_paths: Vec<&str> =
                mutation_paths.iter().filter(|p| checked(p)).map(|s| s.as_str()).collect();
            let next_cmd = session.contract.conditions.iter().find_map(|c| match c {
                crate::completion_engine::CompletionCondition::CommandExecutionVerified {
                    command,
                }
                | crate::completion_engine::CompletionCondition::MathematicalExecutionVerified {
                    command,
                } if !crate::cortical::contract_advance::condition_is_met(
                    c,
                    &session.local_evidence,
                ) =>
                {
                    Some(command.clone())
                }
                _ => None,
            });
            let next_instruction = match next_cmd {
                Some(cmd) => format!(
                    "Do NOT re-edit; next execute the required command `{}` before halting.",
                    cmd
                ),
                None => "Do NOT re-edit; emit `halt` reporting completion.".to_string(),
            };
            session.local_evidence.push_str(&format!(
                "[CONFORMANCE_PASSED] No conformance defects (pytest passed only if [PYTEST_PASSED] is listed) for: {}. {}\n",
                py_paths.join(", "),
                next_instruction
            ));
            let conds: Vec<String> =
                session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
            let pass_strat =
                if latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
                    "patch_function"
                } else if latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK) {
                    "diff_patch"
                } else if latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK) {
                    "replace_lines"
                } else {
                    "write_file"
                };
            crate::episodic::record_outcome_with_signature(
                &self.client,
                "http://127.0.0.1:9380/v1/embeddings",
                &session.contract.objective,
                &conds,
                pass_strat,
                crate::episodic::EpisodeOutcome::Completed,
                "cortical_loop",
            )
            .await;
        }
    }
}

async fn collect_literal_content_failures(
    session: &EpistemicSession,
    objective: &str,
    mutation_paths: &[String],
    failures: &mut Vec<String>,
) {
    let mut literal_paths: Vec<String> =
        session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
    for p in mutation_paths {
        if !literal_paths.contains(p) {
            literal_paths.push(p.clone());
        }
    }
    for p in &literal_paths {
        let Some(want) = crate::literal_content::declared_literal(objective, p) else {
            continue;
        };
        match tokio::fs::read_to_string(p).await {
            Ok(c) if c.trim_end() != want.trim_end() => {
                failures.push(format!("`{p}`: content must be exactly `{want}`"))
            }
            Ok(_) => {}
            // Not written yet: WritePathAcquired already covers it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => failures.push(format!("`{p}`: literal check could not read file: {e}")),
        }
    }
}

async fn run_python_test_checks(
    session: &mut EpistemicSession,
    objective: &str,
    path: &str,
    content: &str,
    defects: &mut Vec<String>,
    passed_pytests: &mut Vec<(String, String)>,
) {
    let delegated_res =
        if crate::cortical::python_conformance::allows_plain_assert_python_script(objective)
            && !content.contains("def test_")
        {
            None
        } else {
            let use_lf = crate::cortical_loop::strategize::should_use_pytest_last_failed(
                &session.local_evidence,
            );
            crate::cortical_loop::strategize::run_delegated_python_test_check_with_lf(path, use_lf)
                .await
        };
    match delegated_res {
        Some(Err(raw)) => defects.push(format!(
            "pytest check failed: {}",
            crate::cortical_loop::strategize::condense_pytest_output(&raw, 16000)
        )),
        Some(Ok(stdout)) => {
            session.local_evidence.push_str(&format!("\n[PYTEST_PASSED] {}\n", path));
            passed_pytests.push((path.to_string(), stdout));
        }
        None => match crate::cortical_loop::preflight::run_direct_python_test_check(path, content)
            .await
        {
            Some(Err(raw)) => defects.push(format!(
                "pytest check failed: {}",
                crate::cortical_loop::strategize::condense_pytest_output(&raw, 16000)
            )),
            Some(Ok(())) => {
                session.local_evidence.push_str(&format!("\n[PYTHON_TEST_PASSED] {}\n", path))
            }
            None => session.local_evidence.push_str(&format!("\n[PYTEST_NOT_RUN] {}\n", path)),
        },
    }
}

async fn run_opt_in_ref_coverage_gate(path: &str, defects: &mut Vec<String>) {
    // Opt-in reference-coverage gate (NEXUS_REF_GATE=1). Runs only after
    // pytest is green. Fails open: any gate error/exit!=1 is ignored.
    if std::env::var("NEXUS_REF_GATE").ok().as_deref() != Some("1")
        || !crate::cortical::python_conformance::is_python_test_file(path)
        || !path.contains("test_vision_unit")
    {
        return;
    }
    let script = std::env::var("NEXUS_REF_GATE_SCRIPT")
        .unwrap_or_else(|_| "check_ref_coverage.py".to_string());
    if let Ok(out) = tokio::process::Command::new("python3")
        .arg(&script)
        .arg("--feedback")
        .arg(path)
        .output()
        .await
    {
        if out.status.code() == Some(1) {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let missing: Vec<&str> = stdout
                .lines()
                .filter_map(|l| l.trim().strip_prefix("MISS "))
                .filter_map(|r| r.split_whitespace().next())
                .collect();
            let repair = stdout
                .lines()
                .find_map(|l| l.trim().strip_prefix("REPAIR:"))
                .unwrap_or("")
                .trim()
                .replace('\n', " ");
            let missing_part = if missing.is_empty() {
                String::new()
            } else {
                format!(" missing hard symbols: {}.", missing.join(", "))
            };
            defects.push(format!("reference coverage gate failed.{} {}", missing_part, repair));
        }
    }
}

async fn collect_report_artifact_failures(
    session: &EpistemicSession,
    mutation_paths: &[String],
    failures: &mut Vec<String>,
) {
    // POST-WRITE REPORT VERIFICATION: run halt_defects on report
    // artifacts (.md files with END OF REPORT or .txt report files)
    // so fabricated citations, unverified absence claims, and thin
    // reports are caught at write time rather than at halt time.
    for p in mutation_paths.iter().filter(|p| p.ends_with(".md") || p.ends_with(".txt")) {
        let content = match tokio::fs::read_to_string(p).await {
            Ok(content) => content,
            Err(err) => {
                failures.push(format!(
                    "`{}`: unable to read text artifact for verification: {}",
                    p, err
                ));
                continue;
            }
        };

        // Only artifacts carrying the required report terminator
        // enter report verification. Do not infer report identity
        // from the mission objective.
        if !content.contains("END OF REPORT") {
            continue;
        }

        let report_defects = crate::cortical::halt_claims::halt_defects_for_objective(
            &content,
            &session.local_evidence,
            &session.contract.objective,
        );
        if !report_defects.is_empty() {
            failures.push(format!("`{}`: report verification: {}", p, report_defects.join("; ")));
        }
    }
}

async fn build_conformance_failure_slices(failures: &[String]) -> ConformanceFailureContext {
    let mut slice_blocks: Vec<String> = Vec::new();
    let mut conf_state_hashes: Vec<(String, String)> = Vec::new();
    let mut conf_state_reasons: Vec<(String, String, String)> = Vec::new();
    let mut any_existing_multiline = false;
    let mut any_patchable_fn = false;
    for fail in failures {
        let path_part = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
        if path_part.is_empty() || path_part.ends_with(".md") || path_part.ends_with(".txt") {
            continue;
        }
        if let Ok(disk_content) = tokio::fs::read_to_string(path_part).await {
            if disk_content.lines().any(|l| {
                let t = l.trim_start();
                t.starts_with("def ") || t.starts_with("async def ")
            }) {
                any_patchable_fn = true;
            }
            let h = format!("{:016x}", normalized_code_state_hash(&disk_content));
            let reason = summarize_conf_reason(fail);
            conf_state_hashes.push((path_part.to_string(), h.clone()));
            if !reason.is_empty() {
                conf_state_reasons.push((path_part.to_string(), h, reason));
            }
            let non_empty = disk_content.lines().filter(|l| !l.trim().is_empty()).count();
            if non_empty >= 10 {
                any_existing_multiline = true;
                let base_numbered = extract_numbered_failure_slices(&disk_content, fail, path_part);
                let enriched = enrich_conformance_slice_with_context(
                    &disk_content,
                    fail,
                    path_part,
                    &base_numbered,
                );
                if !enriched.is_empty() {
                    slice_blocks.push(format!(
                        "[CONFORMANCE_FILE_SLICE] {}\n{}\n[END_CONFORMANCE_FILE_SLICE]",
                        path_part, enriched
                    ));
                }
            }
        }
    }
    ConformanceFailureContext {
        slice_blocks,
        conf_state_hashes,
        conf_state_reasons,
        any_existing_multiline,
        any_patchable_fn,
    }
}

fn format_conformance_failure_message(
    failures: &[String],
    any_existing_multiline: bool,
    any_patchable_fn: bool,
) -> String {
    let joined_failures = failures.join(" | ");
    let inspect_hint = if joined_failures.contains("pytest check failed:") {
        if joined_failures.matches("NameError: name '").count() >= 2
            || joined_failures.contains("ImportError:")
        {
            " Multiple tests failed due to a missing top-level import (`NameError`/`ImportError`). Fix the TOP-LEVEL import block (lines 1-45) ONCE using `diff_patch` instead of patching individual test functions."
        } else if any_patchable_fn {
            " Fix failing tests directly via `patch_function` (preferred AST surgery) or `diff_patch` using the source already read. Only inspect an UNREAD defining module via `read_file` / `search_code` if pytest failed with ImportError, ModuleNotFoundError, or AttributeError on an unread symbol."
        } else {
            " Fix failing top-level checks directly via `diff_patch`, `replace_lines`, or `write_file` (do NOT use `patch_function` — this script has no `def` functions). Only inspect an UNREAD defining module via `read_file` / `search_code` if pytest failed with ImportError, ModuleNotFoundError, or AttributeError on an unread symbol."
        }
    } else if joined_failures.contains("imported project symbol(s) never exercised") {
        " Unused or aliased project symbol(s) remain in the top-level imports. Fix the TOP-LEVEL import block (lines 1-45) via `diff_patch` to remove redundant/unused imports (do NOT keep re-patching passing test functions)."
    } else {
        ""
    };
    let repair_guidance =
        build_write_conformance_repair_guidance(failures, &joined_failures, any_existing_multiline);
    format!(
        "[WRITE_CONFORMANCE_FAILED] The file was written but does not satisfy the mission: {}.{} {}",
        joined_failures, inspect_hint, repair_guidance
    )
}

fn invalidate_failed_write_evidence(
    local_evidence: &mut String,
    latest_evidence: &str,
    path_part: &str,
) {
    let norm_part = path_part.trim_start_matches("./");
    let idempotent_fns = collect_idempotent_patch_fns(latest_evidence, path_part, norm_part);

    let mut kept = String::new();
    for line in local_evidence.lines() {
        let matches_path =
            line.contains(path_part) || (!norm_part.is_empty() && line.contains(norm_part));
        let drop = ((line.contains(crate::evidence_markers::tag::WRITE_OK)
            || line.contains(crate::evidence_markers::tag::WRITE_NOOP)
            || line.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || line.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || line.contains(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
            || line.contains(crate::evidence_markers::tag::REPLACE_LINES_OK))
            && matches_path)
            || line.trim() == format!("[WRITE_ACCEPTED] {}", path_part);
        if !drop {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    *local_evidence = kept;

    append_conformance_edit_note(local_evidence, latest_evidence, path_part, norm_part);
    for fn_trim in &idempotent_fns {
        local_evidence.push_str(&format!("[AST_TARGET_STALLED]:{}:{}\n", path_part, fn_trim));
    }
}

fn collect_idempotent_patch_fns(
    latest_evidence: &str,
    path_part: &str,
    norm_part: &str,
) -> Vec<String> {
    let mut idempotent_fns: Vec<String> = Vec::new();
    for line in latest_evidence.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK) {
            if let Some((p_part, fn_part)) = rest.trim().rsplit_once(':') {
                let p_trim = p_part.trim().trim_start_matches("./");
                let fn_trim = fn_part.trim();
                if (p_trim == norm_part || p_part.trim() == path_part)
                    && !fn_trim.is_empty()
                    && !latest_evidence.contains(&format!(
                        "[PATCH_FUNCTION_OK] {}:{}",
                        p_part.trim(),
                        fn_trim
                    ))
                    && !idempotent_fns.iter().any(|x| x == fn_trim)
                {
                    idempotent_fns.push(fn_trim.to_string());
                }
            }
        }
    }
    idempotent_fns
}

fn append_conformance_edit_note(
    local_evidence: &mut String,
    latest_evidence: &str,
    path_part: &str,
    norm_part: &str,
) {
    if !(latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
        || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
        || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK))
    {
        return;
    }
    let file_wide_edit = latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
        || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK);
    let mut patched_fns: Vec<String> = Vec::new();
    if !file_wide_edit {
        for line in latest_evidence.lines() {
            if let Some(rest) =
                line.trim().strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            {
                if let Some((p_part, fn_part)) = rest.trim().rsplit_once(':') {
                    let p_trim = p_part.trim().trim_start_matches("./");
                    let fn_trim = fn_part.split_whitespace().next().unwrap_or("").trim();
                    if (p_trim == norm_part || p_part.trim() == path_part)
                        && !fn_trim.is_empty()
                        && !patched_fns.iter().any(|x| x == fn_trim)
                    {
                        patched_fns.push(fn_trim.to_string());
                    }
                }
            }
        }
    }
    if !file_wide_edit && !patched_fns.is_empty() {
        local_evidence.push_str(&format!(
            "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}` (patched: {}); earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.\n",
            path_part,
            patched_fns.join(",")
        ));
    } else {
        local_evidence.push_str(&format!(
            "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}`; earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.\n",
            path_part
        ));
    }
}

fn replace_conformance_file_slices(local_evidence: &mut String, slice_blocks: &[String]) {
    let mut pruned = String::new();
    let mut in_slice = false;
    for line in local_evidence.lines() {
        if line
            .strip_prefix(crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE)
            .is_some_and(|r| r.starts_with(' '))
        {
            in_slice = true;
            continue;
        }
        if in_slice {
            if line.trim() == "[END_CONFORMANCE_FILE_SLICE]" {
                in_slice = false;
            }
            continue;
        }
        pruned.push_str(line);
        pruned.push('\n');
    }
    *local_evidence = pruned;
    for block in slice_blocks {
        local_evidence.push_str(block);
        local_evidence.push('\n');
    }
}

fn update_conformance_progress(
    local_evidence: &mut String,
    latest_evidence: &str,
    message: &str,
) -> bool {
    let now_failing = parse_failed_ids(message);
    let now_sites = parse_failing_sites(message);
    let before_failing = extract_prior_failing_ids(local_evidence);
    let before_sites = local_evidence
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .map(|i| parse_failing_sites(&local_evidence[i..]))
        .unwrap_or_default();

    *local_evidence = collapse_prior_conformance_blocks(local_evidence);

    let made_progress = !before_failing.is_empty()
        && (now_failing.len() < before_failing.len()
            || before_failing.iter().any(|b| !now_failing.contains(b)));
    if !before_failing.is_empty() {
        let fixed: Vec<String> =
            before_failing.iter().filter(|b| !now_failing.contains(b)).cloned().collect();
        let broken: Vec<String> =
            now_failing.iter().filter(|n| !before_failing.contains(n)).cloned().collect();
        let show = |v: &Vec<String>| {
            if v.is_empty() {
                "none".to_string()
            } else {
                v.join(", ")
            }
        };
        let had_mutation = latest_evidence.contains(crate::evidence_markers::tag::WRITE_OK)
            || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK);
        let sites_txt = format_progress_sites_note(&now_sites, &before_sites, had_mutation);
        if made_progress {
            local_evidence.push_str(&format!(
                "[CONFORMANCE_PROGRESS_STEP] fixed={}; before={}; now={}\n",
                fixed.len(),
                before_failing.len(),
                now_failing.len()
            ));
        }
        local_evidence.push_str(&format!(
            "[CONFORMANCE_PROGRESS] fixed since: {}; newly broken: {}; failing now: {}. Fix ONLY the failing assertions listed below (the first failing assertion of each test); do not re-edit lines that now pass.\n{}",
            show(&fixed),
            show(&broken),
            show(&now_failing),
            sites_txt
        ));
    }
    made_progress
}

fn parse_failing_sites(s: &str) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut cur: Option<(String, String, String)> = None;
    for line in s.lines() {
        let t = line.trim();
        if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
            if let Some(c) = cur.take() {
                out.push(c);
            }
            let name = t.trim_matches('_').trim().to_string();
            cur = Some((name, String::new(), String::new()));
            continue;
        }
        if t.starts_with("===") {
            if let Some(c) = cur.take() {
                out.push(c);
            }
            continue;
        }
        if let Some(c) = cur.as_mut() {
            if c.1.is_empty() && t.contains(".py:") && t.contains(": in ") {
                c.1 = t.split(": in ").next().unwrap_or("").to_string();
            } else if c.2.is_empty() && line.starts_with("E ") {
                c.2 = line[1..].trim().chars().take(110).collect();
            }
        }
    }
    if let Some(c) = cur.take() {
        out.push(c);
    }
    out
}

fn parse_failed_ids(s: &str) -> Vec<String> {
    s.lines()
        .filter_map(|l| l.trim_start().strip_prefix("FAILED "))
        .filter_map(|r| r.split_whitespace().next())
        .map(|id| id.rsplit("::").next().unwrap_or(id).to_string())
        .collect()
}

fn extract_prior_failing_ids(local_evidence: &str) -> Vec<String> {
    let mut before_failing = local_evidence
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .map(|i| parse_failed_ids(&local_evidence[i..]))
        .unwrap_or_default();
    if before_failing.is_empty() {
        if let Some(pos) = local_evidence.rfind(crate::evidence_markers::tag::CONFORMANCE_PROGRESS)
        {
            let line = local_evidence[pos..].lines().next().unwrap_or("");
            if let Some(rest) = line.split("failing now:").nth(1) {
                let part = rest.split(';').next().unwrap_or("").trim();
                if !part.is_empty() && part != "none" {
                    before_failing = part
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
        }
    }
    before_failing
}

fn collapse_prior_conformance_blocks(local_evidence: &str) -> String {
    let mut collapsed = String::with_capacity(local_evidence.len());
    let mut in_old_block = false;
    let mut in_old_progress = false;
    for line in local_evidence.lines() {
        if line.starts_with(crate::evidence_markers::tag::CONFORMANCE_PROGRESS) {
            in_old_progress = true;
            continue;
        }
        if in_old_progress {
            if line.starts_with("- ") {
                continue;
            }
            in_old_progress = false;
        }
        if line.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
            in_old_block = true;
            let summary: String = line
                .strip_prefix(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                .unwrap_or(line)
                .chars()
                .take(200)
                .collect();
            collapsed.push_str("[PRIOR_CONFORMANCE_FAILED]");
            collapsed.push_str(&summary);
            if !summary.contains(" passed") {
                if let Some((f, p)) =
                    crate::cortical_loop::strategize::latest_pytest_pass_fail(line)
                {
                    if p >= 10 && p > f {
                        collapsed.push_str(&format!(" [FULL_COUNTS: {} failed, {} passed]", f, p));
                    }
                }
            }
            collapsed.push('\n');
            continue;
        }
        if line.starts_with(crate::evidence_markers::tag::CONFORMANCE_PROGRESS) {
            continue;
        }
        if line.starts_with(crate::evidence_markers::tag::PARSE_FAULT) {
            in_old_block = true;
            let hash_tag = line
                .find(crate::evidence_markers::tag::PARSE_FAULT_HASH_PREFIX)
                .and_then(|i| line[i..].find(']').map(|j| &line[i..i + j + 1]))
                .unwrap_or("[PARSE_FAULT_HASH:none]");
            collapsed.push_str(&format!("[PRIOR_PARSE_FAULT] {}\n", hash_tag));
            continue;
        }
        if line.starts_with(crate::evidence_markers::tag::PARSE_FAULT_ACTION)
            || line.starts_with(crate::evidence_markers::tag::PARSE_FAULT_ITEM)
            || line.starts_with(crate::evidence_markers::tag::PARSE_FAULT_SCHEMA)
        {
            in_old_block = false;
            continue;
        }
        if in_old_block {
            if line.starts_with('[') {
                in_old_block = false;
            } else {
                continue;
            }
        }
        collapsed.push_str(line);
        collapsed.push('\n');
    }
    collapsed
}

fn same_non_numeric_pattern(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        let mut in_num = false;
        for ch in s.chars() {
            if ch.is_ascii_digit() || (in_num && matches!(ch, '.' | 'e' | 'E' | '+' | '-')) {
                if !in_num {
                    out.push('#');
                    in_num = true;
                }
            } else {
                in_num = false;
                out.push(ch);
            }
        }
        out
    };
    norm(a) == norm(b)
}

fn format_progress_sites_note(
    now_sites: &[(String, String, String)],
    before_sites: &[(String, String, String)],
    had_mutation: bool,
) -> String {
    let mut sites_txt = String::new();
    for (name, loc, err) in now_sites {
        let tag = match before_sites.iter().find(|(n, _, _)| n == name) {
            None => "new failure".to_string(),
            Some((_, _, _)) if !had_mutation => {
                "UNCHANGED source (no file edit occurred; do NOT repeat same action)".to_string()
            }
            Some((_, _, pe)) if pe == err => {
                "UNCHANGED since the last run (your last edit did not change this failure)"
                    .to_string()
            }
            Some((_, _, pe)) if same_non_numeric_pattern(pe, err) => {
                "SAME assertion pattern (only random/numeric diff changed; inspect helper or detach weights)"
                    .to_string()
            }
            Some((_, _, pe)) => {
                format!("assertion CHANGED since the last run (progress); it was: {}", pe)
            }
        };
        sites_txt.push_str(&format!("- {} @ {} :: {} [{}]\n", name, loc, err, tag));
    }
    sites_txt
}

fn append_conf_state_tags(
    local_evidence: &mut String,
    hashes: &[(String, String)],
    reasons: &[(String, String, String)],
    message: &str,
) {
    for (hp, hhex) in hashes {
        let tag = format!("[CONF_STATE_HASH:{}:{}]", hp, hhex);
        if !local_evidence.contains(&tag) {
            local_evidence.push_str(&tag);
            local_evidence.push('\n');
        }
    }
    for (hp, hhex, reason) in reasons {
        let tag = format!("[CONF_STATE_REASON:{}:{}:{}]", hp, hhex, reason);
        if !local_evidence.contains(&tag) {
            local_evidence.push_str(&tag);
            local_evidence.push('\n');
        }
    }
    local_evidence.push_str(message);
    local_evidence.push('\n');
}

fn conformance_terminal_exhausted(local_evidence: &str) -> bool {
    let ev_lines: Vec<&str> = local_evidence.lines().collect();
    let last_progress_idx = ev_lines
        .iter()
        .rposition(|l| {
            let t = l.trim_start();
            t.starts_with(crate::evidence_markers::tag::CONFORMANCE_PROGRESS_STEP)
                || t.starts_with(crate::evidence_markers::tag::CODER_RECOVERY)
                || t.starts_with(crate::evidence_markers::tag::CONFORMANCE_PASSED)
        })
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let is_fail_line = |l: &&str| {
        l.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            || l.starts_with(crate::evidence_markers::tag::PRIOR_CONFORMANCE_FAILED)
    };
    let stalled_conformance_fails =
        ev_lines[last_progress_idx..].iter().filter(|l| is_fail_line(l)).count();
    let total_conformance_fails = ev_lines.iter().filter(|l| is_fail_line(l)).count();

    stalled_conformance_fails >= 15 || total_conformance_fails >= 40
}

fn strip_stale_conformance_artifacts(local_evidence: &str) -> String {
    let kept: Vec<crate::evidence_ledger::EvidenceRecord> =
        crate::evidence_ledger::parse_records(local_evidence)
            .into_iter()
            .filter(|rec| !rec.is_stale_conformance_artifact())
            .collect();
    crate::evidence_ledger::render_records(&kept)
}

#[cfg(test)]
mod stale_strip_tests {
    use super::strip_stale_conformance_artifacts;

    #[test]
    fn removes_failure_body_and_keeps_later_evidence() {
        let ev = "[WRITE_OK] a.py\n\
                  [WRITE_CONFORMANCE_FAILED] pytest check failed: Traceback\n  \
                  File \"t.py\", line 13\nAssertionError. Fix it.\n\
                  [READ_OK] a.py\nFULL FILE CONTENT:\nx = 1\n";
        let out = strip_stale_conformance_artifacts(ev);
        assert!(!out.contains("AssertionError"), "{out}");
        assert!(!out.contains("line 13"), "{out}");
        assert!(out.contains("[WRITE_OK] a.py"), "{out}");
        assert!(out.contains("x = 1"), "{out}");
    }

    #[test]
    fn removes_conformance_slice_conf_state_and_parse_faults() {
        let ev = concat!(
            "[WRITE_OK] a.py\n",
            "[CONF_STATE_HASH:1234]\n",
            "[CONF_STATE_REASON:stale]\n",
            "reason detail\n",
            "[CONFORMANCE_FILE_SLICE] a.py\n",
            "[INNER_TAG] slice content\n",
            "[END_CONFORMANCE_FILE_SLICE]\n",
            "[PARSE_FAULT] bad\n",
            "[AST_TARGET_STALLED] stalled\n",
            "[READ_OK] a.py\n",
        );
        let out = strip_stale_conformance_artifacts(ev);
        assert_eq!(out, "[WRITE_OK] a.py\n[READ_OK] a.py\n");
    }
}

fn credit_delegated_pytest_commands(
    session: &mut EpistemicSession,
    passed_pytests: &[(String, String)],
    mut log_fn: impl FnMut(String),
) {
    use crate::completion_engine::CompletionCondition as CC;
    if passed_pytests.is_empty() {
        return;
    }
    let matching_cmds: Vec<(String, String, String)> = session
        .contract
        .conditions
        .iter()
        .filter_map(|cond| {
            let CC::CommandExecutionVerified { command } = cond else {
                return None;
            };
            if crate::cortical::contract_advance::condition_is_met(cond, &session.local_evidence) {
                return None;
            }
            passed_pytests
                .iter()
                .find(|(py_path, _)| delegated_pytest_satisfies_command(py_path, command))
                .map(|(py_path, stdout)| (command.clone(), py_path.clone(), stdout.clone()))
        })
        .collect();
    for (command, py_path, pytest_out) in matching_cmds {
        let cmd_trim = command.trim();
        let cmd_display = crate::evidence_markers::defang_markers(cmd_trim);
        let hash_line = crate::cmd_match::cmd_hash_marker(
            crate::cmd_match::strip_workspace_cd_prefix(cmd_trim),
        );
        let mut block = format!(
            "\n{} Command: {}\nStatus: exit status: 0\n{}\n",
            crate::evidence_markers::tag::CMD_OK,
            cmd_display,
            hash_line
        );
        let condensed = crate::cortical_loop::strategize::condense_pytest_output(&pytest_out, 4000);
        if !condensed.trim().is_empty() {
            block.push_str("STDOUT:\n");
            block.push_str(&crate::evidence_markers::defang_markers(condensed.trim()));
            block.push('\n');
        }
        session.local_evidence.push_str(&block);
        log_fn(format!(
            "\x1b[1;36m>> [CONFORMANCE PYTEST SATISFIED]\x1b[0m Credited clean `{}` conformance run for `{}`.",
            py_path, cmd_trim
        ));
    }
}

fn is_safe_pytest_flag(flag: &str) -> bool {
    matches!(
        flag,
        "-q" | "--quiet"
            | "-v"
            | "--verbose"
            | "-vv"
            | "-vvv"
            | "-s"
            | "-ra"
            | "-rf"
            | "-rx"
            | "-rp"
            | "-rP"
            | "-rA"
            | "--no-header"
            | "--no-summary"
    ) || flag.starts_with("--tb=")
        || flag.starts_with("--capture=")
        || flag.starts_with("--color=")
        || flag.starts_with("--durations=")
}

fn is_safe_pytest_flag_with_arg(flag: &str) -> bool {
    matches!(flag, "--tb" | "--capture" | "--color" | "-W")
}

fn is_benign_venv_activate(seg: &str) -> bool {
    let mut parts = seg.split_whitespace();
    let Some(cmd) = parts.next() else {
        return false;
    };
    let Some(arg) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || !matches!(cmd, "source" | ".") {
        return false;
    }
    let clean = arg.trim_matches(|c| c == '"' || c == '\'');
    clean.ends_with("/bin/activate") && !clean.contains('$') && !clean.contains('`')
}

fn delegated_pytest_satisfies_command(py_path: &str, command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.contains("$(")
        || trimmed.contains('`')
        || trimmed.contains('\n')
        || trimmed.contains('|')
        || trimmed.contains('>')
        || trimmed.contains('<')
        || trimmed.contains("||")
    {
        return false;
    }
    let raw_segs: Vec<&str> = trimmed
        .split("&&")
        .flat_map(|s| s.split(';'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if raw_segs.is_empty() {
        return false;
    }
    let mut cur_dir: Option<std::path::PathBuf> = None;
    for seg in &raw_segs[..raw_segs.len() - 1] {
        if let Some(rest) = seg.strip_prefix("cd ") {
            let dir = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if dir.is_empty() || dir.contains('$') || dir.contains('`') {
                return false;
            }
            let p = std::path::Path::new(dir);
            cur_dir = Some(if p.is_absolute() {
                p.to_path_buf()
            } else {
                match cur_dir {
                    Some(base) => base.join(p),
                    None => p.to_path_buf(),
                }
            });
        } else if is_benign_venv_activate(seg) {
            continue;
        } else if let Some(rest) = seg.strip_prefix("export ") {
            let rest = rest.trim();
            if !rest.contains('=') || rest.contains(' ') {
                return false;
            }
        } else {
            return false;
        }
    }
    let last_seg = raw_segs[raw_segs.len() - 1];
    let mut toks: Vec<&str> = last_seg
        .split_whitespace()
        .map(|t| t.trim_matches(|c| c == '"' || c == '\''))
        .filter(|t| !t.is_empty())
        .collect();
    while let Some(first) = toks.first().copied() {
        if let Some((k, _)) = first.split_once('=') {
            if !k.is_empty()
                && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                toks.remove(0);
                continue;
            }
        }
        break;
    }
    if matches!(toks.first().copied(), Some("uv" | "poetry"))
        && toks.get(1).copied() == Some("run")
    {
        toks.drain(..2);
    }
    let Some(head) = toks.first().copied() else {
        return false;
    };
    let head_name = std::path::Path::new(head)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let rest_args: &[&str] = if matches!(head_name, "pytest" | "py.test") {
        &toks[1..]
    } else if head_name.starts_with("python")
        && toks.get(1).copied() == Some("-m")
        && toks.get(2).copied() == Some("pytest")
    {
        &toks[3..]
    } else {
        return false;
    };

    let mut targets: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < rest_args.len() {
        let arg = rest_args[i];
        if is_safe_pytest_flag(arg) {
            i += 1;
        } else if is_safe_pytest_flag_with_arg(arg) {
            if i + 1 >= rest_args.len() {
                return false;
            }
            i += 2;
        } else if arg.starts_with('-') {
            return false;
        } else {
            targets.push(arg);
            i += 1;
        }
    }
    if targets.len() != 1 {
        return false;
    }
    let target = targets[0];
    let resolved = if std::path::Path::new(target).is_absolute() {
        target.to_string()
    } else if let Some(dir) = &cur_dir {
        dir.join(target).to_string_lossy().into_owned()
    } else {
        target.to_string()
    };
    crate::cortical::contract_advance::same_workspace_path(&resolved, py_path)
        || crate::evidence_paths::paths_equivalent(&resolved, py_path)
}

#[cfg(test)]
mod delegated_pytest_match_tests {
    use super::delegated_pytest_satisfies_command;

    #[test]
    fn matches_single_file_pytest_with_cd_venv_and_verbosity() {
        assert!(delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && source .venv/bin/activate && python -m pytest tests/test_alpha.py -v",
        ));
        assert!(delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && .venv/bin/pytest tests/test_alpha.py -q",
        ));
        assert!(delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && uv run pytest tests/test_alpha.py --tb=short",
        ));
        assert!(delegated_pytest_satisfies_command(
            "tests/test_foo.py",
            "pytest tests/test_foo.py --tb=short -q",
        ));
    }

    #[test]
    fn rejects_filtered_directory_chained_or_mismatched_commands() {
        assert!(!delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && python -m pytest tests/test_alpha.py -k foo",
        ));
        assert!(!delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && python -m pytest tests/",
        ));
        assert!(!delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && python -m pytest tests/test_alpha.py && echo done",
        ));
        assert!(!delegated_pytest_satisfies_command(
            "subpkg/tests/test_alpha.py",
            "cd subpkg && python -m pytest tests/test_beta.py -q",
        ));
    }
}
