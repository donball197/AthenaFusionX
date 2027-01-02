//! Raw-completion write sub-loops (`coder_write` and `deliverable_write`)
//! extracted from `cortical_loop/strategize.rs`.

use super::*;

struct CoderPromptCtx<'a> {
    path: &'a str,
    lang_label: &'a str,
    test_quality_rules: &'a str,
    mission_block: &'a str,
    objective: &'a str,
    grounding: &'a str,
    evidence: &'a str,
}

struct CoderValidation {
    defects: Vec<String>,
    ast_ok: bool,
    stub_ok: bool,
    ref_ok: bool,
    rule_ok: bool,
    cascade_bumps: usize,
}

impl CorticalLoop {
    /// Produce a complete Python file via raw completion, validate it, and
    /// retry with the real defect text. Escalates down the heavy model list.
    pub(super) async fn coder_write(
        &self,
        session: &EpistemicSession,
        mission: &str,
        path: &str,
        first_defects: &[String],
    ) -> Option<String> {
        let models = resolve_coder_models();
        if models.is_empty() {
            return None;
        }
        let evidence = build_prioritized_coder_evidence(&session.local_evidence, mission, path);
        let grounding = load_coder_grounding(path);
        let mission_scope = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
        let test_quality_rules = python_test_rules_for_path(path, mission_scope);
        let mission_block = build_coder_mission_block(mission, &session.contract.objective);
        let mut feedback = if first_defects.is_empty() {
            String::new()
        } else {
            format!("The previous attempt had these defects:\n- {}\n", first_defects.join("\n- "))
        };
        let lang_label = coder_language_label(path);
        let prompt_ctx = CoderPromptCtx {
            path,
            lang_label,
            test_quality_rules,
            mission_block: &mission_block,
            objective: &session.contract.objective,
            grounding: &grounding,
            evidence: &evidence,
        };
        let is_py_test = is_python_test_file(path);
        let max_attempts = if is_py_test { 6usize } else { 3usize };
        let mut target_min_tests = extract_min_test_target(first_defects);
        let mut best_py: Option<String> = None;
        let mut best_py_count: usize = 0;
        let mut cascade_idx = 0usize;
        for attempt in 0..max_attempts {
            let slice = &models[cascade_idx.min(models.len() - 1)..];
            let prompt = build_coder_prompt(
                &prompt_ctx,
                best_py.as_deref(),
                best_py_count,
                target_min_tests,
                &feedback,
            );
            let raw = match EpistemicEngine::coder_complete(
                &self.client,
                &self.api_key,
                slice,
                &prompt,
                if best_py.is_some() { 0.25 } else { 0.2 + 0.15 * attempt as f64 },
            )
            .await
            {
                Ok(r) => r,
                Err(e) => {
                    self.log(format!(
                        "\x1b[1;31m>> [CODER FAULT]\x1b[0m attempt {}: {}",
                        attempt + 1,
                        e
                    ));
                    cascade_idx += 1;
                    continue;
                }
            };
            self.log(format!(
                "\x1b[1;36m>> [CODER]\x1b[0m attempt {} returned {} bytes; \
                head: {}",
                attempt + 1,
                raw.len(),
                raw.chars().take(200).collect::<String>().replace('\n', "\\n")
            ));
            if is_non_json_metadata_response(path, &raw) {
                self.log(format!(
                    "\x1b[1;33m>> [CODER]\x1b[0m attempt {} rejected: \
                    received JSON payload instead of {} source.",
                    attempt + 1,
                    lang_label
                ));
                cascade_idx += 1;
                feedback = format!(
                    "Your previous response was JSON data, not {} source. \
                    Output ONLY raw {} source for `{}` starting at \
                    line 1.\n",
                    lang_label, lang_label, path
                );
                continue;
            }
            let code = strip_coder_output_tails(&raw);
            let eval_code = if let Some(ref acc) = best_py {
                merge_python_delta_batch(acc, &code)
            } else {
                code.clone()
            };
            let prev_src = std::fs::read_to_string(path).unwrap_or_default();
            let validation = validate_coder_candidate(
                path,
                lang_label,
                mission_scope,
                &eval_code,
                &prev_src,
                first_defects,
            )
            .await;
            cascade_idx += validation.cascade_bumps;
            if is_py_test
                && validation.ast_ok
                && validation.stub_ok
                && validation.ref_ok
                && validation.rule_ok
            {
                let tc = crate::cortical::python_conformance::cov_count_real_tests(&eval_code);
                if tc > best_py_count {
                    self.log(format!(
                        "\x1b[1;36m>> [CODER BATCH]\x1b[0m accumulated \
                        {} -> {} real tests",
                        best_py_count, tc
                    ));
                    best_py = Some(eval_code.clone());
                    best_py_count = tc;
                } else if best_py.is_some() {
                    cascade_idx += 1;
                }
            }
            if validation.defects.is_empty() {
                return Some(eval_code);
            }
            target_min_tests = target_min_tests.max(extract_min_test_target(&validation.defects));
            self.log(format!(
                "\x1b[1;33m>> [CODER]\x1b[0m attempt {} rejected: {}",
                attempt + 1,
                validation.defects.join("; ")
            ));
            feedback = build_coder_rejection_feedback(
                path,
                &code,
                &validation.defects,
                best_py.is_some(),
                validation.ast_ok,
            );
        }
        None
    }

    /// Produce a complete Markdown/text deliverable via raw completion (bypassing
    /// JSON tool-argument string escaping) and validate it with the same
    /// contract/truncation gates before accepting it.
    pub(super) async fn deliverable_write(
        &self,
        session: &EpistemicSession,
        path: &str,
        first_defects: &[String],
        draft: &str,
        semantic: bool,
    ) -> Option<String> {
        let models = resolve_deliverable_models();
        if models.is_empty() {
            return None;
        }

        let (latest_rejection, prior_target_bodies, evidence) =
            prepare_deliverable_evidence(&session.local_evidence, path);
        let mut init_defects = first_defects.to_vec();
        if path.ends_with(".md") {
            if let Some(why) = crate::cortical::audit_report_gate::check(draft, &session.local_evidence) {
                if !init_defects.iter().any(|d| d == &why) {
                    init_defects.push(why);
                }
            }
        }
        let mut feedback =
            initial_deliverable_feedback(&init_defects, latest_rejection.as_deref(), draft);
        let init_count = init_defects.len();
        let mut best = (draft.to_string(), init_defects);

        for attempt in 0..4usize {
            let slice = &models[attempt.saturating_sub(1).min(models.len() - 1)..];
            let prompt = build_deliverable_prompt(
                path,
                &session.contract.objective,
                &evidence,
                &feedback,
                attempt > 0,
            );
            let raw = match EpistemicEngine::coder_complete(
                &self.client,
                &self.api_key,
                slice,
                &prompt,
                0.15 + 0.15 * attempt as f64,
            )
            .await
            {
                Ok(r) => r,
                Err(e) => {
                    self.log(format!(
                        "\x1b[1;31m>> [DELIVERABLE FAULT]\x1b[0m attempt {}: {}",
                        attempt + 1,
                        e
                    ));
                    continue;
                }
            };

            let (doc, mut defects) = validate_deliverable_doc(
                &session.contract.objective,
                &raw,
                semantic,
                &prior_target_bodies,
            );
            if path.ends_with(".md") {
                defects.extend(crate::cortical::audit_report_gate::check(
                    &doc,
                    &session.local_evidence,
                ));
            }
            if defects.is_empty() {
                self.log(format!(
                    "\x1b[1;32m>> [DELIVERABLE PATH]\x1b[0m attempt {} synthesized clean deliverable ({} bytes, {} lines).",
                    attempt + 1,
                    doc.len(),
                    doc.lines().count()
                ));
                return Some(doc);
            }
            self.log(format!(
                "\x1b[1;33m>> [DELIVERABLE PATH]\x1b[0m attempt {} rejected: {} (first model {:?}, {} bytes, head: {:?})",
                attempt + 1,
                defects.join("; "),
                slice.first(),
                doc.len(),
                doc.chars().take(120).collect::<String>()
            ));
            let prefer_rich_first = attempt == 0
                && doc.len() > best.0.len().saturating_mul(2)
                && defects.len() <= best.1.len() + 2
                && !defects.iter().any(|d| {
                    d.contains("too short") || d.contains("mid-structure") || d.contains("unclosed")
                });
            if defects.len() < best.1.len()
                || (defects.len() == best.1.len() && doc.len() >= best.0.len())
                || prefer_rich_first
            {
                best = (doc, defects);
            }
            feedback = format!(
                "This draft FAILED validation:\n- {}\nApply EVERY fix above (replace flagged line numbers with the exact `nearest is line ...` numbers and name a real backticked `#[test]` fn or write `source-traced only`). Return the COMPLETE corrected file.\nDRAFT:\n{}\n",
                best.1.join("\n- "),
                best.0
            );
        }
        let best_ok = best.0 != draft
            && !best.0.trim().is_empty()
            && !best.1.iter().any(|d| {
                d.contains("too short")
                    || d.contains("mid-structure")
                    || d.contains("unclosed")
                    || d.contains("duplicates a previously rejected")
            });
        if best_ok && (best.1.len() < init_count || best.0.len() > draft.len().saturating_mul(2)) {
            return Some(best.0);
        }
        None
    }
}

fn resolve_coder_models() -> Vec<String> {
    let mut models = Vec::new();
    if let Ok(cm) = std::env::var("NEXUS_CODER_MODEL") {
        for entry in cm.split(',') {
            let entry = entry.trim().to_string();
            if !entry.is_empty() && !models.contains(&entry) {
                models.push(entry);
            }
        }
    }
    for m in crate::model_config::get_heavy_models() {
        if !models.contains(&m) {
            models.push(m);
        }
    }
    models
}

fn build_prioritized_coder_evidence(local_evidence: &str, mission: &str, path: &str) -> String {
    // Prioritize physical [READ_OK]/[READ_CHUNK_OK]/[SEARCH_CODE_OK] blocks and the latest
    // [CONFORMANCE_FILE_SLICE] so large earlier turn chatter cannot crowd out newly read files.
    let mut prioritized = String::new();
    let mut in_keep_block = false;
    for line in local_evidence.lines() {
        let ts = line.trim_start();
        if ts.starts_with(crate::evidence_markers::tag::READ_OK)
            || ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            || ts.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
            || ts.starts_with(crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE)
        {
            in_keep_block = true;
        } else if ts.starts_with('[')
            && ts.find(']').is_some_and(|idx| {
                idx >= 3
                    && ts[1..idx].chars().all(|c| {
                        c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | ' ' | '-')
                    })
            })
        {
            in_keep_block =
                ts.starts_with(crate::evidence_markers::tag::END_CONFORMANCE_FILE_SLICE);
        }
        if in_keep_block {
            prioritized.push_str(line);
            prioritized.push('\n');
        }
    }
    let extra_sources = if is_python_test_file(path) {
        collect_inherited_py_sources(local_evidence, mission, path, &prioritized)
    } else {
        String::new()
    };
    if !extra_sources.is_empty() {
        prioritized.push_str(&extra_sources);
    }
    if prioritized.trim().is_empty() {
        local_evidence.chars().take(120_000).collect()
    } else if prioritized.chars().count() <= 130_000 {
        prioritized
    } else {
        let tail_slice: String = prioritized
            .rfind(crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE)
            .map(|pos| prioritized[pos..].chars().take(20_000).collect())
            .unwrap_or_default();
        let head_budget = 130_000usize.saturating_sub(tail_slice.chars().count() + 64);
        let mut head: String = prioritized.chars().take(head_budget).collect();
        if !tail_slice.is_empty() && !head.contains(&tail_slice) {
            head.push_str("\n\n");
            head.push_str(&tail_slice);
        }
        head
    }
}

fn load_coder_grounding(path: &str) -> String {
    // Optional per-project ground truth: nearest `.coder_grounding.md` above the target.
    let mut cur = std::path::absolute(path).ok();
    for _ in 0..5 {
        cur = cur.and_then(|p| p.parent().map(|q| q.to_path_buf()));
        let Some(dir) = cur.clone() else { break };
        if let Ok(t) = std::fs::read_to_string(dir.join(".coder_grounding.md")) {
            return format!(
                "GROUND TRUTH (verified against the code; do not contradict):\n{}\n\n",
                t.trim()
            );
        }
    }
    String::new()
}

fn python_test_rules_for_path(path: &str, mission_scope: &str) -> &'static str {
    // Use the same detector as conformance / write gates so "plain assert"
    // missions never fall through to pytest quality rules.
    let direct_py_run =
        crate::cortical::python_conformance::allows_plain_assert_python_script(mission_scope);
    if is_python_test_file(path) && direct_py_run {
        concat!(
            "PYTHON DIRECT-EXECUTION TEST RULES:\n",
            "- This test file is executed directly with `python3 <file>` (NOT pytest).\n",
            "- Do NOT `import pytest` and do NOT define `def test_*` functions.\n",
            "- Import the module/symbol under test explicitly at the top of the file.\n",
            "- Place only top-level plain `assert` statements (exactly as many as the mission requests).\n",
            "- Do not wrap asserts in functions or classes; `python3 <file>` must run them immediately.\n\n"
        )
    } else if is_python_test_file(path) {
        concat!(
            "PYTHON TEST QUALITY RULES:\n",
            "- Write top-level `def test_*` functions (do NOT wrap tests in `class Test...:` containers) so each test is directly addressable by AST repair.\n",
            "- Write fine-grained single-purpose tests (4-6 separate `def test_*` per component: shape/dtype, math/reference, config/edge cases, `pytest.raises` errors) instead of bundling behaviors.\n",
            "- If the objective asks for independent reference implementations or explicit loops/matmul, define dedicated `def _ref_*` helper functions that compute outputs directly from each module's ACTUAL weights/parameters (never new `torch.randn` weights) and cross-check non-zero seeded inputs (`torch.manual_seed`) via `torch.allclose` in `def test_*` functions.\n",
            "- NEVER rely on `.zero_()` weight tautologies as your only forward-math check for layers/blocks.\n",
            "- Use `with pytest.raises(...):` for error/validation tests rather than `try: ... assert False ... except ...: pass`.\n",
            "- Never replace real model classes under test with ad-hoc `type(...)` / `lambda` mock stubs returning `torch.randn(...)`; instantiate the real classes from the module with small configs.\n",
            "- Audit EVERY exported function and class referenced in any test or `_ref_*` helper against the top-level imports so no test fails with `NameError`.\n",
            "- Match every `_ref_<submodule>` helper's first parameter to the exact leaf submodule class under test (parent container `_ref_*` helpers must pass `block.attention` / `block.mlp` etc. into leaf `_ref_*` helpers, never the parent block itself).\n",
            "- Double-check every import, helper parameter name, tensor dtype (never call `torch.randn_like` on integer tensors), and weight reshape/transpose against the read source (only import symbols verified in the source modules or package exports; NEVER write `from __init__ import *` or `import __init__`).\n",
            "- Assert full shapes with `assert x.shape == (...)` (never only `x.shape[0] ==` or `.ndim`).\n",
            "- Never emit dead shims like `if False else` or `or True`.\n",
            "- Emit each distinct test case ONCE; never repeat or emit multiple renamed waves of tests covering the exact same symbol and assertion.\n\n"
        )
    } else {
        ""
    }
}

fn build_coder_mission_block(mission: &str, objective: &str) -> String {
    let m = mission.trim();
    let o = objective.trim();
    if m.is_empty() || m == o {
        String::new()
    } else {
        format!(
            "MISSION BRIEF (exact user requirements & facts):\n{}\n\n",
            strip_output_format_rules(m).chars().take(12_000).collect::<String>()
        )
    }
}

fn coder_language_label(path: &str) -> &'static str {
    #[cfg(feature = "ast-mutation")]
    {
        use nexus_ast_tool::polyglot::SupportedLanguage as SL;
        match SL::from_path(std::path::Path::new(path)) {
            Some(SL::Rust) => "Rust",
            Some(SL::TypeScript) => "TypeScript",
            Some(SL::JavaScript) => "JavaScript",
            Some(SL::Go) => "Go",
            Some(SL::PHP) => "PHP",
            Some(SL::Zig) => "Zig",
            Some(SL::C) => "C",
            Some(SL::Cpp) => "C++",
            _ => "Python",
        }
    }
    #[cfg(not(feature = "ast-mutation"))]
    {
        match std::path::Path::new(path).extension().and_then(|e| e.to_str()) {
            Some("rs") => "Rust",
            Some("ts" | "tsx") => "TypeScript",
            Some("js" | "jsx" | "mjs") => "JavaScript",
            Some("go") => "Go",
            Some("php") => "PHP",
            Some("zig") => "Zig",
            Some("c") => "C",
            Some("cc" | "cpp" | "cxx" | "hpp") => "C++",
            _ => "Python",
        }
    }
}

fn build_coder_prompt(
    ctx: &CoderPromptCtx<'_>,
    best_py: Option<&str>,
    best_py_count: usize,
    target_min_tests: usize,
    feedback: &str,
) -> String {
    if let Some(acc) = best_py {
        let (imps, helpers, tnames) = extract_py_preamble_and_names(acc);
        let needed = target_min_tests.saturating_sub(best_py_count).clamp(8, 25);
        let bullet_names = if tnames.trim().is_empty() {
            "(none)".to_string()
        } else {
            format!("- {}", tnames.split(", ").collect::<Vec<_>>().join("\n- "))
        };
        format!(
            "DELTA APPEND MODE for `{path}` ({cnt} valid tests \
            already saved).\n\
            OUTPUT RULES: output ONLY raw new {lang} source lines \
            (any newly needed imports followed by {lo}-{hi} NEW \
            non-overlapping top-level `def test_*` and needed `_ref_*` \
            functions). Do NOT repeat existing imports, helpers, or \
            tests. NEVER emit renamed duplicates (`_math`, \
            `_reference_match`, `_no_bos`, `_validation`, `_errors`, \
            `_fixed`, `_check`, `_logic`, `_extended`, `_v2`) of \
            any test in EXISTING TEST NAMES; focus strictly on \
            uncovered methods, dtypes, gradients, and error branches. \
            No prose, no markdown fences.\n\n\
            EXISTING IMPORTS:\n{imps}\n\n\
            EXISTING HELPERS:\n{helpers}\n\n\
            EXISTING TEST NAMES ({cnt} - do NOT repeat or rename):\n\
            {tnames}\n\n{rules}{mission}OBJECTIVE:\n{obj}\n\n\
            {grounding}{feedback}\nEVIDENCE:\n{evidence}\n",
            path = ctx.path,
            cnt = best_py_count,
            lo = needed,
            hi = needed + 5,
            lang = ctx.lang_label,
            imps = imps,
            helpers = helpers,
            tnames = bullet_names,
            rules = ctx.test_quality_rules,
            mission = ctx.mission_block,
            obj = ctx.objective,
            grounding = ctx.grounding,
            feedback = feedback,
            evidence = ctx.evidence,
        )
    } else {
        format!(
            "Write the complete contents of `{path}`.\n\
            OUTPUT RULES: output ONLY raw {lang_label} source, \
            starting with the first line of the file. No prose, \
            no markdown fences, no XML tags, no explanation.\n\n\
            {test_quality_rules}{mission_block}OBJECTIVE:\n{obj}\
            \n\n{grounding}{feedback}\nEVIDENCE (source files \
            already read):\n{evidence}\n",
            path = ctx.path,
            lang_label = ctx.lang_label,
            test_quality_rules = ctx.test_quality_rules,
            mission_block = ctx.mission_block,
            obj = ctx.objective,
            feedback = feedback,
            grounding = ctx.grounding,
            evidence = ctx.evidence,
        )
    }
}

fn is_non_json_metadata_response(path: &str, raw: &str) -> bool {
    if path.ends_with(".json") {
        return false;
    }
    let t = raw.trim();
    let jb =
        t.strip_prefix("```json").and_then(|s| s.strip_suffix("```")).map(str::trim).unwrap_or(t);
    serde_json::from_str::<serde_json::Value>(jb)
        .ok()
        .is_some_and(|v| v.is_object() || v.is_array())
}

/// Return the `content` parameter of a text-form tool call, else the input.
fn unwrap_tool_call(raw: &str) -> &str {
    let t = raw.trim_start();
    if !(t.starts_with("<function=") || t.starts_with("<tool_call>")) {
        return raw;
    }
    let Some((_, body)) = t.split_once("<parameter=content>") else {
        return raw;
    };
    let body = body.strip_prefix('\n').unwrap_or(body);
    body.rfind("</parameter>").map_or(body, |end| &body[..end])
}

/// True when the output is a script that writes the file, not the file body.
fn is_self_write_wrapper(path: &str, content: &str) -> bool {
    content.lines().any(|line| {
        line.trim_start()
            .strip_prefix("write_file(")
            .is_some_and(|rest| {
                rest.trim_start()
                    .trim_start_matches(['"', '\'', '`'])
                    .starts_with(path)
            })
    })
}

fn strip_coder_output_tails(raw: &str) -> String {
    let stripped = strip_code_fences(unwrap_tool_call(raw));
    let mut ls: Vec<&str> = stripped.lines().collect();
    // Drop a first line that is only a file path.
    if ls.first().is_some_and(|l| {
        let t = l.trim().trim_matches('`');
        !t.contains(' ')
            && t.contains('/')
            && !t.starts_with(['#', '/', '"', '\''])
            && crate::evidence_markers::looks_like_workspace_path(t)
    }) {
        ls.remove(0);
    }
    while let Some(last) = ls.last().copied() {
        let c =
            last.trim().trim_matches(|ch: char| matches!(ch, '\u{2060}' | '\u{FEFF}' | '\u{200B}'));
        if c.is_empty()
            || c == "[EOF]"
            || c.eq_ignore_ascii_case("eof")
            || c == "<|eof|>"
            || c == "<|endoftext|>"
        {
            ls.pop();
        } else {
            break;
        }
    }
    let mut s = ls.join("\n");
    s.push('\n');
    s
}

async fn validate_coder_candidate(
    path: &str,
    lang_label: &str,
    mission_scope: &str,
    eval_code: &str,
    prev_src: &str,
    first_defects: &[String],
) -> CoderValidation {
    let mut defects = Vec::new();
    let mut ast_ok = true;
    if is_self_write_wrapper(path, eval_code) {
        defects.push(format!(
            "output is a script that calls write_file; output only the contents of `{path}`"
        ));
    }
    let mut stub_ok = true;
    let mut ref_ok = true;
    let mut cascade_bumps = 0usize;

    let first_non_empty = eval_code.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let norm_path = path.trim().trim_start_matches("./");
    let file_name_only =
        std::path::Path::new(norm_path).file_name().and_then(|n| n.to_str()).unwrap_or(norm_path);
    let first_norm = first_non_empty.trim_start_matches("./");
    let looks_like_bare_path_header = !first_norm.contains(' ')
        && first_norm.contains('/')
        && crate::evidence_markers::looks_like_workspace_path(first_norm);
    if first_norm == norm_path || first_non_empty == file_name_only || looks_like_bare_path_header {
        ast_ok = false;
        cascade_bumps += 1;
        defects.push(format!(
            "first line echoes file path `{}` instead of {} source code",
            first_non_empty, lang_label
        ));
    }
    if matches!(
        std::path::Path::new(path).extension().and_then(|e| e.to_str()),
        Some("ts" | "tsx" | "js" | "jsx" | "mjs")
    ) && !has_js_ts_construct(eval_code)
    {
        ast_ok = false;
        cascade_bumps += 1;
        defects.push(format!(
            "{} file has no declarations, exports, imports, or function definitions",
            lang_label
        ));
    }
    if path.ends_with(".py") {
        defects.extend(crate::cortical::python_conformance::python_conformance_defects(
            mission_scope,
            path,
            eval_code,
        ));
        let sd = crate::cortical::python_conformance::python_deliverable_stub_defects_for_objective(
            mission_scope,
            path,
            eval_code,
        );
        stub_ok = sd.is_empty();
        defects.extend(sd);
        let rd = crate::cortical::python_conformance::python_test_reference_defects(
            mission_scope,
            path,
            eval_code,
        );
        ref_ok = rd.is_empty();
        defects.extend(rd);
        defects.extend(python_test_file_defects(mission_scope, path, eval_code));
        if let Err(e) = py_ast_check(eval_code).await {
            ast_ok = false;
            defects.push(format!("ast.parse failed: {}", e));
            cascade_bumps += 1;
        }
    }
    #[cfg(feature = "ast-mutation")]
    let rule_defects = nexus_ast_tool::polyglot::validate_code_write(
        std::path::Path::new(path),
        prev_src,
        eval_code,
    );
    #[cfg(not(feature = "ast-mutation"))]
    let rule_defects: Vec<String> = {
        let _ = (prev_src, eval_code);
        Vec::new()
    };
    let rule_ok = rule_defects.is_empty();
    if rule_defects.iter().any(|d| d.contains("syntax")) {
        ast_ok = false;
        cascade_bumps += 1;
    }
    defects.extend(rule_defects);
    if ast_ok && path.ends_with(".rs") {
        if let Some(err) = crate::cortical::compile_gate::rust_parse_error(eval_code) {
            ast_ok = false;
            cascade_bumps += 1;
            defects.push(format!("rustfmt parse failed: {}", err));
        }
    }
    if first_defects.iter().any(|d| d.contains("CURRENT FILE")) {
        if let Ok(existing) = std::fs::read_to_string(path) {
            if existing.trim() == eval_code.trim() {
                defects.push(
                    "output is byte-identical to failing file on \
                    disk; you MUST fix the failing code"
                        .to_string(),
                );
            }
        }
    }

    CoderValidation { defects, ast_ok, stub_ok, ref_ok, rule_ok, cascade_bumps }
}

fn has_js_ts_construct(eval_code: &str) -> bool {
    eval_code.contains("function ")
        || eval_code.contains("export ")
        || eval_code.contains("import ")
        || eval_code.contains("const ")
        || eval_code.contains("let ")
        || eval_code.contains("var ")
        || eval_code.contains("class ")
        || eval_code.contains("interface ")
        || eval_code.contains("type ")
        || eval_code.contains("=>")
        || eval_code.contains("return ")
}

pub(in crate::cortical_loop) fn python_test_file_defects(mission_scope: &str, path: &str, eval_code: &str) -> Vec<String> {
    if !path.contains("test") {
        return Vec::new();
    }
    let mut defects = Vec::new();
    let obj_l = mission_scope.to_ascii_lowercase();
    let direct_py_run =
        crate::cortical::python_conformance::allows_plain_assert_python_script(mission_scope);
    if !direct_py_run && !eval_code.contains("def test_") {
        defects.push("test file must define at least one `def test_*` fn".to_string());
    } else if direct_py_run {
        let has_pytest_import = eval_code.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("import pytest") || t.starts_with("from pytest")
        });
        if has_pytest_import {
            defects.push(
                "plain-assert / direct `python3` test script must not import pytest; use top-level `assert` only"
                    .to_string(),
            );
        }
        let has_top_assert = eval_code.lines().any(|l| l.trim_start().starts_with("assert "));
        let has_test_def = eval_code.contains("def test_");
        // When the mission asks for plain asserts, prefer top-level asserts and
        // reject pytest-style suites that never run under `python3`.
        if !has_top_assert {
            if has_test_def {
                defects.push(
                    "plain-assert mission: do not use `def test_*`; place top-level `assert` statements so `python3` executes them"
                        .to_string(),
                );
            } else {
                defects.push(
                    "direct `python3` test script must execute assertions (use top-level `assert` statements)"
                        .to_string(),
                );
            }
        }
    }
    let has_import = eval_code.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("import ") || t.starts_with("from ")
    });
    let cites_other_py = obj_l.split_whitespace().any(|w| {
        let clean = w
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '/' && c != '_');
        clean.ends_with(".py") && !path.ends_with(clean)
    });
    if cites_other_py && !has_import {
        defects.push(
            "test file has no `import` or `from ... import ...` statement for the module under test"
                .to_string(),
        );
    }
    defects
}

fn build_coder_rejection_feedback(
    path: &str,
    code: &str,
    defects: &[String],
    has_best_py: bool,
    ast_ok: bool,
) -> String {
    let draft_ctx = if has_best_py {
        String::new()
    } else if ast_ok && (code.contains("def test_") || !path.ends_with(".py")) {
        format!(
            "Keep the valid tests in this draft and fix ONLY the \
            defects above:\n{}\n",
            code.chars().take(24_000).collect::<String>()
        )
    } else {
        format!("First 200 chars of it were:\n{}\n", code.chars().take(200).collect::<String>())
    };
    format!("Your previous output FAILED validation:\n- {}\n{}", defects.join("\n- "), draft_ctx)
}

fn build_deliverable_prompt(
    path: &str,
    objective: &str,
    evidence: &str,
    feedback: &str,
    is_retry: bool,
) -> String {
    let rules = "OUTPUT RULES:
         - Output ONLY the file body itself starting with the first heading/line.
         - Use REAL multi-line newlines (NEVER collapse onto one line and NEVER emit `#n`).
         - Include EVERY required section heading in exact order and the exact terminator requested in OBJECTIVE.
         - For `file:line` citations, strip `L` and write `path/file.ext:<number>` from the `L<number>:` line in EVIDENCE.
         - Distinguish verified STRENGTHS (existing safeguards and passing `#[test]` invariants) from verified DEFECTS. Never reclassify an intentional, unit-tested invariant (or propose rewriting a passing test) as a defect.
         - If OBJECTIVE asks to find a defect/bug/flaw: report the strongest genuinely verified defect with exact `file:line`, trigger path, and minimal diff. If every evaluated candidate is mitigated and no genuine defect exists in the inspected code, report `NO_DEFECT` with exact `file:line` and passing `#[test]` proof ruling out each candidate, plus verified strengths/observations.
         - Cite ONLY facts, numbers, paths, and outputs physically present in EVIDENCE.";
    if is_retry || !feedback.trim().is_empty() {
        format!(
            "Write the COMPLETE contents of `{path}` in clean multi-line Markdown/plain text.
             {rules}

OBJECTIVE:
{objective}

EVIDENCE:
{evidence}

{feedback}
"
        )
    } else {
        format!(
            "Write the COMPLETE contents of `{path}` in clean multi-line Markdown/plain text.
             {rules}

OBJECTIVE:
{objective}

EVIDENCE:
{evidence}
"
        )
    }
}

fn resolve_deliverable_models() -> Vec<String> {
    let mut models = crate::model_config::get_heavy_models();
    for env_key in ["NEXUS_HEAVY_CASCADE", "NEXUS_PLANNER_CASCADE", "NEXUS_PLANNER_MODEL"] {
        if let Ok(val) = std::env::var(env_key) {
            for entry in val.split(',').map(str::trim).filter(|e| !e.is_empty()) {
                if !models.iter().any(|m| m == entry) {
                    models.push(entry.to_string());
                }
            }
        }
    }
    models
}

fn prepare_deliverable_evidence(
    local_evidence: &str,
    path: &str,
) -> (Option<String>, Vec<String>, String) {
    let stripped_m = strip_read_bodies_for_markers(local_evidence);
    let last_write = stripped_m
        .rfind(&format!("{} {path}", crate::evidence_markers::tag::WRITE_OK))
        .unwrap_or(0);
    let after_write = &stripped_m[last_write..];
    let rej_pos = [
        after_write.rfind(crate::evidence_markers::tag::HALT_REJECTED),
        after_write.rfind(crate::evidence_markers::tag::HALT_REJECTED_SUMMARY_MISMATCH),
        after_write.rfind(crate::evidence_markers::tag::CRITIC_VETO),
    ]
    .into_iter()
    .flatten()
    .max();
    let latest_rejection = rej_pos.map(|i| after_write[i..].chars().take(1800).collect::<String>());
    let mut prior_target_bodies: Vec<String> = Vec::new();
    let ev_for_synth = if latest_rejection.is_some() {
        let hdr = format!("{} {path}", crate::evidence_markers::tag::READ_OK);
        let mut out = String::with_capacity(local_evidence.len());
        let mut rest = local_evidence;
        while let Some(pos) = rest.find(&hdr) {
            out.push_str(&rest[..pos]);
            let after_hdr = &rest[pos..];
            let body_start = after_hdr.find('\n').map(|i| i + 1).unwrap_or(after_hdr.len());
            let tail = &after_hdr[body_start..];
            let mut end = tail.len();
            let mut off = 0usize;
            for line in tail.split_inclusive('\n') {
                let t = line.trim_start();
                let b = crate::evidence_markers::starts_with_any(
                    t,
                    &[
                        crate::evidence_markers::tag::READ_OK,
                        crate::evidence_markers::tag::READ_CHUNK_OK,
                        crate::evidence_markers::tag::WRITE_OK,
                        crate::evidence_markers::tag::WRITE_ACCEPTED,
                        crate::evidence_markers::tag::WRITE_TRUNCATION,
                        crate::evidence_markers::tag::HALT,
                        crate::evidence_markers::tag::HALT_REJECTED_PREFIX,
                        crate::evidence_markers::tag::CRITIC_VETO,
                        crate::evidence_markers::tag::PROPOSITION,
                    ],
                );
                if b {
                    end = off;
                    break;
                }
                off += line.len();
            }
            let raw_b =
                tail[..end].strip_prefix("FULL FILE CONTENT:\n").unwrap_or(&tail[..end]).trim();
            let norm_b = raw_b.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
            if !norm_b.is_empty() {
                prior_target_bodies.push(norm_b);
            }
            let adv = end.max(1).min(tail.len());
            rest = &tail[adv..];
        }
        out.push_str(rest);
        out
    } else {
        local_evidence.to_string()
    };
    let evidence = format_deliverable_evidence(&ev_for_synth, 950_000);
    (latest_rejection, prior_target_bodies, evidence)
}

fn initial_deliverable_feedback(
    first_defects: &[String],
    latest_rejection: Option<&str>,
    draft: &str,
) -> String {
    let mut feedback = if first_defects.is_empty() {
        String::new()
    } else {
        format!("The previous JSON attempt was rejected for:\n- {}\n", first_defects.join("\n- "))
    };

    if let Some(rej) = latest_rejection {
        feedback.push_str(&format!(
            "\nLATEST REJECTION (do NOT repeat the rejected draft; fix the substance, \
             or report NO_DEFECT with full per-candidate proof):\n{rej}\n"
        ));
    }
    if !draft.trim().is_empty() {
        let d: String = draft.chars().take(12_000).collect();
        feedback.push_str(&format!(
            "\nSTRATEGIST DRAFT (context only; keep its defect ONLY if the latest \
             rejection above does not disprove it, otherwise choose a different, \
             source-proven defect):\n{d}\n"
        ));
    }
    feedback
}

fn validate_deliverable_doc(
    objective: &str,
    raw: &str,
    semantic: bool,
    prior_target_bodies: &[String],
) -> (String, Vec<String>) {
    let doc = crate::cortical_loop::write_gate::normalize_diff_hunk_headers(
        &strip_outer_markdown_fence(raw),
    );
    let mut defects = deliverable_contract_defects(objective, &doc);
    let (fence, ending, tiny) = deliverable_truncation_flags(&doc, semantic);
    if fence {
        defects.push("ends inside an unclosed ``` code fence".to_string());
    }
    if ending {
        defects.push("ends mid-structure".to_string());
    }
    if tiny {
        defects.push("too short to be a complete deliverable".to_string());
    }
    let norm_doc = doc.trim().lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    if prior_target_bodies.iter().any(|b| b == &norm_doc) {
        defects.push(
            "output duplicates a previously rejected draft; choose a materially \
             different defect or report NO_DEFECT"
                .to_string(),
        );
    }
    (doc, defects)
}

fn collect_inherited_py_sources(
    local_evidence: &str,
    mission: &str,
    target_path: &str,
    existing_evidence: &str,
) -> String {
    let mut candidates: Vec<String> = Vec::new();
    let mut push_candidate = |raw: &str| {
        let clean = raw.trim().trim_matches(|c: char| {
            !c.is_ascii_alphanumeric() && !matches!(c, '.' | '/' | '_' | '-')
        });
        if clean.ends_with(".py")
            && clean != target_path
            && !target_path.ends_with(clean)
            && !candidates.iter().any(|c| c == clean)
        {
            candidates.push(clean.to_string());
        }
    };

    let stripped = strip_read_bodies_for_markers(local_evidence);
    for line in stripped.lines() {
        let t = line.trim_start();
        for prefix in [
            crate::evidence_markers::tag::WRITE_OK,
            "[WRITE_ACCEPTED]",
            crate::evidence_markers::tag::DIFF_PATCH_OK,
            crate::evidence_markers::tag::PATCH_FUNCTION_OK,
            crate::evidence_markers::tag::REPLACE_LINES_OK,
        ] {
            if let Some(rest) = t.strip_prefix(prefix) {
                push_candidate(rest);
            }
        }
    }
    for tok in mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission).split_whitespace() {
        push_candidate(tok);
    }

    let mut out = String::new();
    let mut total = 0usize;
    for cand in candidates.into_iter().take(4) {
        if existing_evidence.contains(&format!("[READ_OK] {cand}"))
            || existing_evidence.contains(&format!("[READ_CHUNK_OK] {cand}"))
        {
            continue;
        }
        if !std::path::Path::new(&cand).is_file() {
            continue;
        }
        if let Ok(src) = std::fs::read_to_string(&cand) {
            let chunk: String = src.chars().take(16_000).collect();
            if total + chunk.len() > 32_000 {
                break;
            }
            total += chunk.len();
            out.push_str(&format!("\n[WORKSPACE_SOURCE] {cand}\n{chunk}\n"));
        }
    }
    out
}

#[cfg(test)]
mod codegen_inherited_source_tests {
    use super::collect_inherited_py_sources;

    #[test]
    fn collects_inherited_write_ok_python_source() {
        let dir = std::env::temp_dir().join("nexus_codegen_src_test");
        let _ = std::fs::create_dir_all(&dir);
        let impl_p = dir.join("slugify_sample.py");
        let test_p = dir.join("test_slugify_sample.py");
        std::fs::write(&impl_p, "def slugify(s: str) -> str:\n    return s.lower()\n").unwrap();
        let ev = format!("[WRITE_OK] {}\n", impl_p.display());
        let out = collect_inherited_py_sources(&ev, "Create tests", &test_p.to_string_lossy(), "");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.contains("[WORKSPACE_SOURCE]"));
        assert!(out.contains("def slugify(s: str) -> str:"));
    }
}

#[cfg(test)]
mod echoed_path_tests {
    use super::strip_coder_output_tails;

    #[test]
    fn strips_path_header_but_keeps_shebang() {
        assert_eq!(strip_coder_output_tails("tmp/a/t.py\nimport sys\n"), "import sys\n");
        assert_eq!(strip_coder_output_tails("#!/bin/sh\nls\n"), "#!/bin/sh\nls\n");
    }
}

#[cfg(test)]
mod tool_wrapper_tests {
    use super::strip_coder_output_tails;

    #[test]
    fn unwraps_text_form_write_file() {
        let raw = "<function=write_file>\n<parameter=path>\nt/a.py\n</parameter>\n<parameter=content>\nimport os\n</parameter>\n</function>";
        assert_eq!(strip_coder_output_tails(raw), "import os\n");
    }

    #[test]
    fn leaves_source_that_mentions_the_tag() {
        let raw = "x = \"<function=write_file>\"\n";
        assert_eq!(strip_coder_output_tails(raw), raw);
    }
}

#[cfg(test)]
mod deliverable_prompt_tests {
    use super::build_deliverable_prompt;

    #[test]
    fn retry_places_feedback_and_draft_after_evidence() {
        let p = build_deliverable_prompt("out.md", "OBJ", "EV_BODY", "FIX_LINE_329", true);
        let ev_pos = p.find("EV_BODY").unwrap();
        let fb_pos = p.find("FIX_LINE_329").unwrap();
        assert!(fb_pos > ev_pos, "retry feedback must appear after evidence");
    }

    #[test]
    fn water_fill_allocates_slack_and_keeps_tail() {
        let small = "[READ_OK] a.rs\nFULL FILE CONTENT:\nfn small() {}\n";
        let mid: String = (1..=400).map(|i| format!("let v_{i} = {i};\n")).collect();
        let big = format!("[READ_OK] b.rs\nFULL FILE CONTENT:\n{mid}fn tail_fn_marker() {{}}\n");
        let raw = format!("{small}{big}");
        let out = super::super::preflight::format_deliverable_evidence(&raw, 4_500);
        assert!(out.contains("fn small()"), "small block preserved");
        assert!(out.contains("fn tail_fn_marker()"), "tail of capped block preserved");
    }
}

#[cfg(test)]
mod self_write_wrapper_tests {
    use super::is_self_write_wrapper;

    #[test]
    fn rejects_self_write_script() {
        let p = "tmp/stress/a1/add.ts";
        let bad = "import { write_file } from \"a1\";\n\nwrite_file(\"tmp/stress/a1/add.ts\", \"x\");";
        assert!(is_self_write_wrapper(p, bad));
        assert!(!is_self_write_wrapper(p, "export function add() {}\n"));
    }
}
