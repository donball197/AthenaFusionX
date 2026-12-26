//! Post-write conformance verification, failure tracking, and pass recording.

use super::*;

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
            let failures =
                self.collect_conformance_failures(session, &objective, mutation_paths).await;
            if !failures.is_empty() {
                return Some(
                    self.record_conformance_failures(session, &failures, latest_evidence).await,
                );
            }
            self.record_conformance_passed(session, mutation_paths, latest_evidence).await;
        }
        None
    }

    async fn collect_conformance_failures(
        &self,
        session: &mut EpistemicSession,
        objective: &str,
        mutation_paths: &[String],
    ) -> Vec<String> {
        let mut failures: Vec<String> = Vec::new();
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
                defects.extend(crate::cortical::python_conformance::python_test_reference_defects(
                    objective, p, &content,
                ));
                if defects.is_empty()
                    && crate::cortical::python_conformance::is_python_test_file(p)
                    && !objective.to_ascii_lowercase().contains("failing test")
                    && !objective.to_ascii_lowercase().contains("xfail")
                {
                    let delegated_res =
                        if crate::cortical::python_conformance::allows_plain_assert_python_script(
                            objective,
                        ) && !content.contains("def test_")
                        {
                            None
                        } else {
                            let use_lf =
                                crate::cortical_loop::strategize::should_use_pytest_last_failed(
                                    &session.local_evidence,
                                );
                            crate::cortical_loop::strategize::run_delegated_python_test_check_with_lf(p, use_lf)
                            .await
                        };
                    match delegated_res {
                        Some(Err(raw)) => defects.push(format!(
                            "pytest check failed: {}",
                            crate::cortical_loop::strategize::condense_pytest_output(&raw, 16000)
                        )),
                        Some(Ok(())) => {
                            session.local_evidence.push_str(&format!("\n[PYTEST_PASSED] {}\n", p))
                        }
                        None => {
                            match crate::cortical_loop::preflight::run_direct_python_test_check(
                                p, &content,
                            )
                            .await
                            {
                                Some(Err(raw)) => defects.push(format!(
                                    "pytest check failed: {}",
                                    crate::cortical_loop::strategize::condense_pytest_output(
                                        &raw, 16000
                                    )
                                )),
                                Some(Ok(())) => session
                                    .local_evidence
                                    .push_str(&format!("\n[PYTHON_TEST_PASSED] {}\n", p)),
                                None => session
                                    .local_evidence
                                    .push_str(&format!("\n[PYTEST_NOT_RUN] {}\n", p)),
                            }
                        }
                    }
                }
                // Opt-in reference-coverage gate (NEXUS_REF_GATE=1). Runs only after
                // pytest is green. Fails open: any gate error/exit!=1 is ignored.
                if defects.is_empty()
                    && std::env::var("NEXUS_REF_GATE").ok().as_deref() == Some("1")
                    && crate::cortical::python_conformance::is_python_test_file(p)
                    && p.contains("test_vision_unit")
                {
                    let script = std::env::var("NEXUS_REF_GATE_SCRIPT")
                        .unwrap_or_else(|_| "check_ref_coverage.py".to_string());
                    if let Ok(out) = tokio::process::Command::new("python3")
                        .arg(&script)
                        .arg("--feedback")
                        .arg(p)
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
                            defects.push(format!(
                                "reference coverage gate failed.{} {}",
                                missing_part, repair
                            ));
                        }
                    }
                }
            } else {
                defects.extend(non_python_deliverable_defects(&content));
            }
            if !defects.is_empty() {
                failures.push(format!("`{}`: {}", p, defects.join("; ")));
            }
        }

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
                failures.push(format!(
                    "`{}`: report verification: {}",
                    p,
                    report_defects.join("; ")
                ));
            }
        }
        failures
    }

    async fn record_conformance_failures(
        &self,
        session: &mut EpistemicSession,
        failures: &[String],
        latest_evidence: &str,
    ) -> CortexState {
        let mut slice_blocks: Vec<String> = Vec::new();
        let mut conf_state_hashes: Vec<(String, String)> = Vec::new();
        let mut conf_state_reasons: Vec<(String, String, String)> = Vec::new();
        let mut any_existing_multiline = false;
        for fail in failures {
            let path_part = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            if path_part.is_empty() || path_part.ends_with(".md") || path_part.ends_with(".txt") {
                continue;
            }
            if let Ok(disk_content) = tokio::fs::read_to_string(path_part).await {
                let h = format!("{:016x}", normalized_code_state_hash(&disk_content));
                let reason = summarize_conf_reason(fail);
                conf_state_hashes.push((path_part.to_string(), h.clone()));
                if !reason.is_empty() {
                    conf_state_reasons.push((path_part.to_string(), h, reason));
                }
                let non_empty = disk_content.lines().filter(|l| !l.trim().is_empty()).count();
                if non_empty >= 10 {
                    any_existing_multiline = true;
                    let base_numbered =
                        extract_numbered_failure_slices(&disk_content, fail, path_part);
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
        let joined_failures = failures.join(" | ");
        let inspect_hint = if joined_failures.contains("pytest check failed:") {
            if joined_failures.matches("NameError: name '").count() >= 2
                || joined_failures.contains("ImportError:")
            {
                " Multiple tests failed due to a missing top-level import (`NameError`/`ImportError`). Fix the TOP-LEVEL import block (lines 1-45) ONCE using `diff_patch` instead of patching individual test functions."
            } else {
                " Fix failing tests directly via `patch_function` (preferred AST surgery) or `diff_patch` using the source already read. Only inspect an UNREAD defining module via `read_file` / `search_code` if pytest failed with ImportError, ModuleNotFoundError, or AttributeError on an unread symbol."
            }
        } else {
            ""
        };
        let repair_guidance = build_write_conformance_repair_guidance(
            failures,
            &joined_failures,
            any_existing_multiline,
        );
        let message = format!(
            "[WRITE_CONFORMANCE_FAILED] The file was written but does not satisfy the mission: {}.{} {}",
            joined_failures, inspect_hint, repair_guidance
        );
        self.log(format!("\x1b[1;31m>> [WRITE CONFORMANCE] {}\x1b[0m", message));
        // Invalidate the specific failed write(s) so completion
        // conditions cannot treat them as satisfied. Unrelated
        // evidence is preserved. The failure marker blocks HALT.
        for fail in failures {
            // failures entries look like `path`: defect details
            let path_part = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            if path_part.is_empty() {
                continue;
            }
            let norm_part = path_part.trim_start_matches("./");
            let mut idempotent_fns: Vec<String> = Vec::new();
            for line in latest_evidence.lines() {
                let t = line.trim();
                if let Some(rest) =
                    t.strip_prefix(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                {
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
            let mut kept = String::new();
            for line in session.local_evidence.lines() {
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
            session.local_evidence = kept;
            if latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            {
                let file_wide_edit = latest_evidence
                    .contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                    || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK);
                let mut patched_fns: Vec<String> = Vec::new();
                if !file_wide_edit {
                    for line in latest_evidence.lines() {
                        if let Some(rest) = line
                            .trim()
                            .strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                        {
                            if let Some((p_part, fn_part)) = rest.trim().rsplit_once(':') {
                                let p_trim = p_part.trim().trim_start_matches("./");
                                let fn_trim =
                                    fn_part.split_whitespace().next().unwrap_or("").trim();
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
                    session.local_evidence.push_str(&format!(
                        "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}` (patched: {}); earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.\n",
                        path_part,
                        patched_fns.join(",")
                    ));
                } else {
                    session.local_evidence.push_str(&format!(
                        "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}`; earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.\n",
                        path_part
                    ));
                }
            }
            for fn_trim in &idempotent_fns {
                session
                    .local_evidence
                    .push_str(&format!("[AST_TARGET_STALLED]:{}:{}\n", path_part, fn_trim));
            }
        }
        if !slice_blocks.is_empty() {
            let mut pruned = String::new();
            let mut in_slice = false;
            for line in session.local_evidence.lines() {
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
            session.local_evidence = pruned;
            for block in &slice_blocks {
                session.local_evidence.push_str(block);
                session.local_evidence.push('\n');
            }
        }
        let made_progress;
        {
            fn failing_sites(s: &str) -> Vec<(String, String, String)> {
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
            fn failed_ids(s: &str) -> Vec<String> {
                s.lines()
                    .filter_map(|l| l.trim_start().strip_prefix("FAILED "))
                    .filter_map(|r| r.split_whitespace().next())
                    .map(|id| id.rsplit("::").next().unwrap_or(id).to_string())
                    .collect()
            }
            let now_failing = failed_ids(&message);
            let now_sites = failing_sites(&message);
            let mut before_failing = session
                .local_evidence
                .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                .map(|i| failed_ids(&session.local_evidence[i..]))
                .unwrap_or_default();
            if before_failing.is_empty() {
                if let Some(pos) =
                    session.local_evidence.rfind(crate::evidence_markers::tag::CONFORMANCE_PROGRESS)
                {
                    let line = session.local_evidence[pos..].lines().next().unwrap_or("");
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
            let before_sites = session
                .local_evidence
                .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                .map(|i| failing_sites(&session.local_evidence[i..]))
                .unwrap_or_default();
            let mut collapsed = String::with_capacity(session.local_evidence.len());
            let mut in_old_block = false;
            let mut in_old_progress = false;
            for line in session.local_evidence.lines() {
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
                                collapsed.push_str(&format!(
                                    " [FULL_COUNTS: {} failed, {} passed]",
                                    f, p
                                ));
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
            session.local_evidence = collapsed;
            made_progress = !before_failing.is_empty()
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
                fn same_non_numeric_pattern(a: &str, b: &str) -> bool {
                    let norm = |s: &str| -> String {
                        let mut out = String::with_capacity(s.len());
                        let mut in_num = false;
                        for ch in s.chars() {
                            if ch.is_ascii_digit()
                                || (in_num && matches!(ch, '.' | 'e' | 'E' | '+' | '-'))
                            {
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
                let mut sites_txt = String::new();
                for (name, loc, err) in &now_sites {
                    let tag = match before_sites.iter().find(|(n, _, _)| n == name) {
                        None => "new failure".to_string(),
                        Some((_, _, _)) if !had_mutation => {
                            "UNCHANGED source (no file edit occurred; do NOT repeat same action)".to_string()
                        }
                        Some((_, _, pe)) if pe == err => {
                            "UNCHANGED since the last run (your last edit did not change this failure)".to_string()
                        }
                        Some((_, _, pe)) if same_non_numeric_pattern(pe, err) => {
                            "SAME assertion pattern (only random/numeric diff changed; inspect helper or detach weights)".to_string()
                        }
                        Some((_, _, pe)) => format!(
                            "assertion CHANGED since the last run (progress); it was: {}",
                            pe
                        ),
                    };
                    sites_txt.push_str(&format!("- {} @ {} :: {} [{}]\n", name, loc, err, tag));
                }
                if made_progress {
                    session.local_evidence.push_str(&format!(
                        "[CONFORMANCE_PROGRESS_STEP] fixed={}; before={}; now={}\n",
                        fixed.len(),
                        before_failing.len(),
                        now_failing.len()
                    ));
                }
                session.local_evidence.push_str(&format!(
                    "[CONFORMANCE_PROGRESS] fixed since: {}; newly broken: {}; failing now: {}. Fix ONLY the failing assertions listed below (the first failing assertion of each test); do not re-edit lines that now pass.\n{}",
                    show(&fixed), show(&broken), show(&now_failing), sites_txt
                ));
            }
        }
        for (hp, hhex) in &conf_state_hashes {
            let tag = format!("[CONF_STATE_HASH:{}:{}]", hp, hhex);
            if !session.local_evidence.contains(&tag) {
                session.local_evidence.push_str(&tag);
                session.local_evidence.push('\n');
            }
        }
        for (hp, hhex, reason) in &conf_state_reasons {
            let tag = format!("[CONF_STATE_REASON:{}:{}:{}]", hp, hhex, reason);
            if !session.local_evidence.contains(&tag) {
                session.local_evidence.push_str(&tag);
                session.local_evidence.push('\n');
            }
        }
        session.local_evidence.push_str(&message);
        session.local_evidence.push('\n');
        // LEARNING LOOP: record genuine non-progress stalls under the real strategy
        if !made_progress {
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
        let ev_lines: Vec<&str> = session.local_evidence.lines().collect();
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

        if stalled_conformance_fails >= 15 || total_conformance_fails >= 40 {
            session.local_evidence.push_str(
                "[WRITE_CONFORMANCE_TERMINAL] Could not produce a conforming file after sustained non-progress attempts. No WRITE_OK or completion claim is authorized.\n",
            );
            return CortexState::Fail { belief: 0.0 };
        }
        CortexState::Strategize
    }

    async fn record_conformance_passed(
        &self,
        session: &mut EpistemicSession,
        mutation_paths: &[String],
        latest_evidence: &str,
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
            let mut cleaned_lines = Vec::new();
            let mut in_slice = false;
            let mut in_conf_reason = false;
            for line in session.local_evidence.lines() {
                let ts = line.trim_start();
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
                if ts.starts_with(crate::evidence_markers::tag::CONF_STATE_REASON_PREFIX) {
                    in_conf_reason = true;
                    continue;
                }
                if in_conf_reason {
                    let is_tag = ts.starts_with('[')
                        && ts.find(']').is_some_and(|i| {
                            i >= 3
                                && ts[1..i].chars().all(|c| {
                                    c.is_ascii_uppercase()
                                        || c.is_ascii_digit()
                                        || matches!(c, '_' | ' ' | '-' | ':')
                                })
                        });
                    if is_tag {
                        in_conf_reason = false;
                    } else {
                        continue;
                    }
                }
                if line.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                    || line.starts_with(crate::evidence_markers::tag::PRIOR_CONFORMANCE_FAILED)
                    || line.starts_with(crate::evidence_markers::tag::CONFORMANCE_PROGRESS)
                    || line.starts_with(crate::evidence_markers::tag::PARSE_FAULT)
                    || line.starts_with(crate::evidence_markers::tag::PRIOR_PARSE_FAULT)
                    || line.starts_with(crate::evidence_markers::tag::PARSE_FAULT_ACTION)
                    || line.starts_with(crate::evidence_markers::tag::PARSE_FAULT_ITEM)
                    || line.starts_with(crate::evidence_markers::tag::PARSE_FAULT_SCHEMA)
                    || line.starts_with(crate::evidence_markers::tag::CONFORMANCE_EDIT_NOTE)
                    || line.starts_with(crate::evidence_markers::tag::CONF_STATE_HASH_PREFIX)
                    || ts.starts_with(crate::evidence_markers::tag::AST_TARGET_STALLED)
                {
                    continue;
                }
                cleaned_lines.push(line);
            }
            session.local_evidence = cleaned_lines.join("\n");
            if !session.local_evidence.is_empty() {
                session.local_evidence.push('\n');
            }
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
