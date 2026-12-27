use super::helpers::{
    external_lint_with_diag, extract_query_var, format_with_indentation, poc_strict_mode,
    resolve_anchor,
};
use super::AuditState;
use anyhow::Result;
use nexus_ast_tool::polyglot::{PolyglotScanner, SecurityFinding, SecurityRule};
use nexus_ast_tool::sandbox::{patch_static_issues, verify_poc_against_patch, HealSandbox};
use nexus_ast_tool::sarif::AuditFindingRecord;
use std::fs;

struct GateOutcome {
    ts_ok: bool,
    lint: Option<bool>,
    syntax_ok: bool,
    semantic_ok: bool,
    semantic_error: String,
    ast_ok: bool,
    static_ok: bool,
    static_error: String,
}

enum PocOutcome {
    Halted,
    Proceed(Option<bool>),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn auto_heal_finding(
    finding: &SecurityFinding,
    classification: &str,
    reason: &str,
    llm_severity: &str,
    lang_str: &str,
    rules: &[SecurityRule],
    poc_verify: bool,
    heal_sandbox: &Option<HealSandbox>,
    state: &mut AuditState,
) -> Result<()> {
    println!("        [🛠️ Auto-Heal] Generating secure anchor-based patch...");
    let edit_path = match &heal_sandbox {
        Some(sb) => sb.sandbox_path(&finding.path)?,
        None => finding.path.clone(),
    };

    let file_source = match fs::read_to_string(&edit_path) {
        Ok(src) => src,
        Err(e) => {
            println!("        [❌ Patch Error] Fail-closed read failure: {}", e);
            state.failed_fix_count += 1;
            return Ok(());
        }
    };

    let lines: Vec<&str> = file_source.lines().collect();
    let Some((live_sink_start, live_sink_end)) = resolve_anchor(&file_source, &finding) else {
        println!("        [ℹ️ Already Resolved] Sink lines no longer present. Marked clean.");
        state.already_resolved_count += 1;
        return Ok(());
    };

    let is_secondary_fetch = finding.sink_text.contains("$result = mysqli_query")
        || finding.sink_text.contains("$result=mysqli_query");
    let has_prior_prepare = lines[..live_sink_start]
        .iter()
        .any(|l| l.contains("$stmt = $con->prepare") || l.contains("$stmt=$con->prepare"));
    let (cleaned_patch, effective_start, effective_end) = if is_secondary_fetch && has_prior_prepare
    {
        println!(
            "        [⚡ Deterministic Splice] Connecting secondary fetch to active prepared statement."
        );
        ("$result = $stmt->get_result();".to_string(), live_sink_start, live_sink_end)
    } else {
        match generate_retry_patch(
            finding,
            &file_source,
            &lines,
            live_sink_start,
            live_sink_end,
            live_sink_start + 1,
            lang_str,
            rules,
        ) {
            Ok(v) => v,
            Err((tag, msg)) => {
                println!("        [❌ {}] {}", tag, msg);
                state.failed_fix_count += 1;
                return Ok(());
            }
        }
    };

    if let Some(rejection_msg) =
        validate_heal_patch(finding, &lines, effective_start, effective_end, &cleaned_patch)
    {
        println!("        [❌ Patch Rejected] {}", rejection_msg);
        state.failed_fix_count += 1;
        return Ok(());
    }

    let (new_source, patch_text) =
        build_patched_source(&file_source, &lines, effective_start, effective_end, &cleaned_patch);
    let gate = run_verification_gates(
        finding,
        &file_source,
        &new_source,
        &cleaned_patch,
        &patch_text,
        effective_start,
        lang_str,
        rules,
    );

    if gate.syntax_ok && gate.semantic_ok && gate.ast_ok && gate.static_ok {
        if let PocOutcome::Proceed(poc_result) = verify_heal_poc(
            finding,
            classification,
            reason,
            llm_severity,
            &lines,
            effective_start,
            effective_end,
            &cleaned_patch,
            poc_verify,
            state,
        ) {
            commit_accepted_heal_patch(
                finding,
                classification,
                reason,
                llm_severity,
                lang_str,
                heal_sandbox,
                &edit_path,
                &new_source,
                &cleaned_patch,
                gate.lint,
                poc_result,
                state,
            );
        }
        return Ok(());
    }

    record_rejected_heal_patch(
        finding,
        classification,
        reason,
        llm_severity,
        lang_str,
        &cleaned_patch,
        &gate,
        state,
    );
    Ok(())
}

fn validate_heal_patch(
    finding: &SecurityFinding,
    lines: &[&str],
    effective_start: usize,
    effective_end: usize,
    cleaned_patch: &str,
) -> Option<&'static str> {
    let has_exec_line = cleaned_patch.lines().any(|l| {
        let t = l.trim();
        !t.is_empty()
            && !t.starts_with("//")
            && !t.starts_with('#')
            && !t.starts_with("/*")
            && !t.starts_with('*')
            && !t.starts_with("*/")
    });
    if cleaned_patch.trim().is_empty() || !has_exec_line {
        return Some("Empty or comment-only replacement.");
    }
    if cleaned_patch.contains("\"payload\"") {
        return Some("Unwrapped JSON payload marker detected.");
    }
    let orig_slice = lines[effective_start..=effective_end].join("\n");
    if cleaned_patch.trim_start().starts_with('.') && !orig_slice.trim_start().starts_with('.') {
        return Some("Patch starts with '.' and dropped the receiver/query call.");
    }
    if finding.pattern_name == "SQL_INJECTION"
        && matches!(
            finding.language,
            nexus_ast_tool::polyglot::SupportedLanguage::JavaScript
                | nexus_ast_tool::polyglot::SupportedLanguage::TypeScript
        )
        && (orig_slice.contains(".query(") || orig_slice.contains(".execute("))
        && !cleaned_patch.contains(".query(")
        && !cleaned_patch.contains(".execute(")
    {
        return Some("Patch dropped the database .query()/.execute() call.");
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn verify_heal_poc(
    finding: &SecurityFinding,
    classification: &str,
    reason: &str,
    llm_severity: &str,
    lines: &[&str],
    effective_start: usize,
    effective_end: usize,
    cleaned_patch: &str,
    poc_verify: bool,
    state: &mut AuditState,
) -> PocOutcome {
    let poc_result = if poc_verify {
        let outcome = verify_poc_against_patch(
            &finding,
            &lines[effective_start.saturating_sub(5)
                ..=(effective_end + 5).min(lines.len().saturating_sub(1))]
                .join("\n"),
            cleaned_patch,
        );
        println!("        [🧪 PoC Gate] {}", outcome.detail);
        match (outcome.executed, outcome.exploited_before, outcome.blocked_after) {
            (true, Some(true), Some(true)) => Some(true),
            (true, Some(true), Some(false)) => Some(false),
            _ => None,
        }
    } else {
        None
    };

    if poc_strict_mode() && poc_verify && poc_result.is_none() {
        state.unconfirmed_count += 1;
        println!("        [⚠️ Patch Unconfirmed] PoC did not demonstrate exploit-then-block. Nothing was written.");
        state.audit_records.push(AuditFindingRecord {
            finding: finding.clone(),
            triage_state: classification.to_string(),
            triage_reason: Some(reason.to_string()),
            model_severity: Some(llm_severity.to_string()),
            remediation_status: "UNCONFIRMED".to_string(),
            remediation_detail: Some(cleaned_patch.to_string()),
            poc_verified: None,
        });
        return PocOutcome::Halted;
    }

    if poc_strict_mode() && poc_result == Some(false) {
        state.failed_fix_count += 1;
        println!("        [❌ Patch Rejected] PoC verification failed.");
        state.audit_records.push(AuditFindingRecord {
            finding: finding.clone(),
            triage_state: classification.to_string(),
            triage_reason: Some(reason.to_string()),
            model_severity: Some(llm_severity.to_string()),
            remediation_status: "REJECTED".to_string(),
            remediation_detail: Some("PoC verification failed".to_string()),
            poc_verified: poc_result,
        });
        return PocOutcome::Halted;
    }

    PocOutcome::Proceed(poc_result)
}

#[allow(clippy::too_many_arguments)]
fn commit_accepted_heal_patch(
    finding: &SecurityFinding,
    classification: &str,
    reason: &str,
    llm_severity: &str,
    lang_str: &str,
    heal_sandbox: &Option<HealSandbox>,
    edit_path: &std::path::Path,
    new_source: &str,
    cleaned_patch: &str,
    lint: Option<bool>,
    poc_result: Option<bool>,
    state: &mut AuditState,
) {
    if let Err(e) = fs::write(edit_path, new_source) {
        println!("        [❌ Patch Error] I/O write error: {}", e);
        state.failed_fix_count += 1;
        return;
    }
    if !state.written_files.iter().any(|p| p.as_path() == edit_path) {
        state.written_files.push(edit_path.to_path_buf());
    }
    if heal_sandbox.is_some() && !state.sandbox_modified_files.contains(&finding.path) {
        state.sandbox_modified_files.push(finding.path.clone());
    }
    state.fixed_count += 1;
    println!(
        "        [✅ Patch Accepted] Syntax OK, semantic checks passed, \
        AST rescan confirms sink eliminated. Runtime behavior NOT verified \
        (runtime unverified)."
    );
    let md_heading = if poc_result == Some(true) {
        "### Recommended Patch (Auto-Healed, PoC-Verified)\n"
    } else if lint == Some(true) {
        concat!("### Recommended Patch (Auto-Healed, Lint+AST Verified; ", "Runtime Unverified)\n")
    } else {
        concat!(
            "### Recommended Patch (Auto-Healed, AST+Semantic Verified; ",
            "Runtime Unverified)\n"
        )
    };
    state.report_md.push_str(md_heading);
    state.report_md.push_str(&format!(
        "```{}\n{}\n```\n\n---\n\n",
        lang_str.to_lowercase(),
        cleaned_patch
    ));
    state.audit_records.push(AuditFindingRecord {
        finding: finding.clone(),
        triage_state: classification.to_string(),
        triage_reason: Some(reason.to_string()),
        model_severity: Some(llm_severity.to_string()),
        remediation_status: "FIXED".to_string(),
        remediation_detail: Some(cleaned_patch.to_string()),
        poc_verified: poc_result,
    });
}

#[allow(clippy::too_many_arguments)]
fn record_rejected_heal_patch(
    finding: &SecurityFinding,
    classification: &str,
    reason: &str,
    llm_severity: &str,
    lang_str: &str,
    cleaned_patch: &str,
    gate: &GateOutcome,
    state: &mut AuditState,
) {
    let reject_reason = if !gate.ts_ok {
        "tree-sitter syntax gate failed"
    } else if gate.lint == Some(false) {
        "external linter rejected the patch"
    } else if !gate.semantic_ok {
        &gate.semantic_error
    } else if !gate.static_ok {
        &gate.static_error
    } else {
        "AST rescan still detects the sink"
    };

    state.failed_fix_count += 1;
    println!("        [❌ Patch Rejected] {}. Nothing was written.", reject_reason);
    state.report_md.push_str(&format!(
        "### Recommended Patch (REJECTED: {} - never written)\n```{}\n{}\n```\n\n---\n\n",
        reject_reason,
        lang_str.to_lowercase(),
        cleaned_patch
    ));
    state.audit_records.push(AuditFindingRecord {
        finding: finding.clone(),
        triage_state: classification.to_string(),
        triage_reason: Some(reason.to_string()),
        model_severity: Some(llm_severity.to_string()),
        remediation_status: "REJECTED".to_string(),
        remediation_detail: Some(reject_reason.to_string()),
        poc_verified: None,
    });
}

fn narrow_js_chain_end(
    finding: &SecurityFinding,
    lines: &[&str],
    eff_start: usize,
    mut eff_end: usize,
) -> usize {
    // narrow_js_chain_end
    if matches!(
        finding.language,
        nexus_ast_tool::polyglot::SupportedLanguage::JavaScript
            | nexus_ast_tool::polyglot::SupportedLanguage::TypeScript
    ) && eff_end > eff_start
    {
        let sl = lines[eff_start..=eff_end].join("\n");
        let q = sl.find(".query(").or_else(|| sl.find(".execute("));
        let th = sl.find(".then(").or_else(|| sl.find(".catch("));
        if let (Some(qp), Some(tp)) = (q, th) {
            if qp < tp {
                let b = sl.as_bytes();
                let mut j = sl[qp..].find('(').unwrap() + qp + 1;
                let mut d = 1i32;
                let (mut sq, mut dq, mut tq) = (false, false, false);
                let mut es = false;
                let mut close_pos = None;
                while j < b.len() {
                    let c = b[j];
                    if es {
                        es = false;
                    } else if c == b'\\' && (sq || dq || tq) {
                        es = true;
                    } else if sq {
                        if c == b'\'' {
                            sq = false;
                        }
                    } else if dq {
                        if c == b'"' {
                            dq = false;
                        }
                    } else if tq {
                        if c == b'`' {
                            tq = false;
                        }
                    } else if c == b'/' && b.get(j + 1) == Some(&b'/') {
                        while j < b.len() && b[j] != b'\n' {
                            j += 1;
                        }
                        continue;
                    } else if c == b'\'' {
                        sq = true;
                    } else if c == b'"' {
                        dq = true;
                    } else if c == b'`' {
                        tq = true;
                    } else if c == b'(' {
                        d += 1;
                    } else if c == b')' {
                        d -= 1;
                        if d == 0 {
                            close_pos = Some(j);
                            break;
                        }
                    }
                    j += 1;
                }
                if let Some(cp) = close_pos {
                    let ln = sl[..cp].matches('\n').count();
                    let tl = sl[cp + 1..].split('\n').next().unwrap_or("");
                    let nc = tl.split("//").next().unwrap_or(tl).trim();
                    if nc.is_empty() && eff_start + ln < eff_end {
                        let nx = lines[eff_start + ln + 1].trim_start();
                        if nx.starts_with(".then(") || nx.starts_with(".catch(") {
                            eff_end = eff_start + ln;
                        }
                    }
                }
            }
        }
    }
    eff_end
}

fn compute_effective_span(
    finding: &SecurityFinding,
    file_source: &str,
    lines: &[&str],
    live_sink_start: usize,
    live_sink_end: usize,
    live_sink_line: usize,
) -> (usize, usize) {
    let mut eff_start = live_sink_start;
    let mut eff_end = live_sink_end;

    let taint = extract_query_var(&finding.sink_text).and_then(|var_name| {
        nexus_ast_tool::polyglot::find_concat_assignment(
            &file_source,
            &finding.language.tree_sitter_language(),
            &var_name,
            live_sink_line,
        )
        .map(|(c_start, c_end, _)| (var_name, c_start, c_end))
    });

    if let Some((ref var_name, c_start, _c_end)) = taint {
        println!(
            "        [🔗 Multi-Site Taint] {} built near line {}. Splicing locally to line {}.",
            var_name, c_start, live_sink_line
        );
        eff_start = c_start.saturating_sub(1);
        eff_end = live_sink_end.min(lines.len().saturating_sub(1));
    }

    if taint.is_none() {
        if let Some((stmt_start, stmt_end)) = finding.language.enclosing_statement_lines(
            &finding.path,
            &file_source,
            eff_start + 1,
            eff_end + 1,
        ) {
            eff_start = stmt_start.saturating_sub(1);
            eff_end = stmt_end.saturating_sub(1).min(lines.len().saturating_sub(1));
        }
    }

    eff_end = narrow_js_chain_end(finding, lines, eff_start, eff_end);
    // Expand 2-line builder + sink spans for Rust/Go/Zig
    if finding.pattern_name == "RUST_SQL_INJECTION" {
        let head_line = lines[eff_start].trim();
        let cur_block = lines[eff_start..=eff_end].join("\n");
        if head_line.starts_with("let ") && cur_block.contains("format!") {
            let after_let = head_line.trim_start_matches("let ").trim_start_matches("mut ").trim();
            let var_name = after_let
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            if !var_name.is_empty()
                && eff_end + 1 < lines.len()
                && lines[eff_end + 1].contains(var_name)
            {
                if let Some((_, next_end)) = finding.language.enclosing_statement_lines(
                    &finding.path,
                    &file_source,
                    eff_end + 2,
                    eff_end + 2,
                ) {
                    eff_end = next_end.saturating_sub(1).min(lines.len().saturating_sub(1));
                } else {
                    eff_end = (eff_end + 1).min(lines.len().saturating_sub(1));
                }
            }
        }
    } else if matches!(finding.pattern_name.as_str(), "GO_SQL_INJECTION" | "GO_COMMAND_INJECTION")
        && eff_start > 0
    {
        let prev = lines[eff_start - 1].trim();
        if prev.contains("fmt.Sprintf(") {
            if let Some(lhs) = prev.split(":=").next().or_else(|| prev.split('=').next()) {
                let var_name = lhs.trim();
                if !var_name.is_empty()
                    && var_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && lines[eff_start..=eff_end].join("\n").contains(var_name)
                {
                    eff_start -= 1;
                }
            }
        }
    } else if finding.pattern_name == "ZIG_COMMAND_INJECTION" && eff_start > 0 {
        let prev = lines[eff_start - 1].trim();
        if (prev.starts_with("const ") || prev.starts_with("var ")) && prev.contains('=') {
            let decl = prev.trim_start_matches("const ").trim_start_matches("var ").trim();
            let var_name =
                decl.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
            if !var_name.is_empty() && lines[eff_start..=eff_end].join("\n").contains(var_name) {
                eff_start -= 1;
            }
        }
    }
    (eff_start, eff_end)
}

#[allow(clippy::too_many_arguments)]
fn check_candidate_issues(
    cand: &str,
    cs: &str,
    eff_start: usize,
    _eff_end: usize,
    effective_snippet: &str,
    file_source: &str,
    finding: &SecurityFinding,
    lang_str: &str,
    rules: &[SecurityRule],
) -> Vec<String> {
    let mut issues = patch_static_issues(&file_source, &cs);
    // Auto-inject missing Python imports
    if finding.pattern_name.contains("PYTHON")
        && issues.iter().any(|i| i.contains("pyflakes: undefined name"))
    {
        let mut imports_to_add: Vec<&str> = Vec::new();
        for iss in &issues {
            if let Some(rest) = iss.strip_prefix("pyflakes: undefined name '") {
                if let Some(name) = rest.split('\'').next() {
                    match name {
                        "ast" => imports_to_add.push("import ast"),
                        "json" => imports_to_add.push("import json"),
                        "escape" => imports_to_add.push("from markupsafe import escape"),
                        "html" => imports_to_add.push("import html"),
                        "shlex" => imports_to_add.push("import shlex"),
                        _ => {}
                    }
                }
            }
        }
        if !imports_to_add.is_empty() {
            let imp = imports_to_add.join("\n");
            issues.retain(|i| !i.starts_with("pyflakes:"));
            issues.push(format!("auto_import: {}", imp.replace('\n', "; ")));
        }
    }
    if let Err(sem_err) = PolyglotScanner::verify_semantic_integrity(
        &finding.pattern_name,
        finding.language,
        &file_source,
        &cand,
    ) {
        issues.push(sem_err);
    }
    if cand.trim_start().starts_with('.') && !effective_snippet.trim_start().starts_with('.') {
        issues.push("patch starts with '.' and dropped the receiver/query call - keep the full call expression".to_string());
    }
    if finding.pattern_name == "SQL_INJECTION"
        && matches!(
            finding.language,
            nexus_ast_tool::polyglot::SupportedLanguage::JavaScript
                | nexus_ast_tool::polyglot::SupportedLanguage::TypeScript
        )
        && (effective_snippet.contains(".query(") || effective_snippet.contains(".execute("))
        && !cand.contains(".query(")
        && !cand.contains(".execute(")
    {
        issues.push(
            "patch dropped the database .query()/.execute() call instead of parameterizing it"
                .to_string(),
        );
    }
    if matches!(
        finding.language,
        nexus_ast_tool::polyglot::SupportedLanguage::JavaScript
            | nexus_ast_tool::polyglot::SupportedLanguage::TypeScript
    ) {
        if effective_snippet.contains(".then(") && !cand.contains(".then(") {
            issues.push(
                "patch dropped chained .then(...) handler; preserve the full chain".to_string(),
            );
        }
        if effective_snippet.contains(".catch(") && !cand.contains(".catch(") {
            issues.push(
                "patch dropped chained .catch(...) handler; preserve the full chain".to_string(),
            );
        }
    }
    let has_code_line = cand.lines().any(|l| {
        let t = l.trim();
        !t.is_empty()
            && !t.starts_with("//")
            && !t.starts_with('#')
            && !t.starts_with("/*")
            && !t.starts_with('*')
            && !t.starts_with("*/")
    });
    if !has_code_line {
        issues.push("patch contains only comments and no executable code".to_string());
    }
    // Go SQLi: fmt.Sprintf must be removed for parameterized fix
    if finding.pattern_name == "GO_SQL_INJECTION"
        && cand.contains("fmt.Sprintf")
        && cand.contains("db.Query")
    {
        issues.push("fmt.Sprintf query construction still present - replace ALL query-building lines with ONE parameterized db.Query using ? placeholder".to_string());
    }
    // Go CMDi: bare variable to exec.Command needs allowlist
    if finding.pattern_name == "GO_COMMAND_INJECTION" {
        if let Some(pos) = cand.find("exec.Command(") {
            let ac = &cand[pos + "exec.Command(".len()..];
            let tc = ac.trim_start();
            if tc.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && !cand.contains("map[string]bool{")
                && !cand.contains("allowed :=")
                && !cand.contains("allowed=")
            {
                issues.push("exec.Command with bare variable and no allowlist definition - add allowed := map[string]bool{...} before the call".to_string());
            }
        }
    }
    // Python SQLi: f-strings must be replaced
    if finding.pattern_name == "SQL_INJECTION"
        && lang_str.eq_ignore_ascii_case("python")
        && (cand.contains("f\"") || cand.contains("f'"))
        && (cand.contains("SELECT")
            || cand.contains("INSERT")
            || cand.contains("UPDATE")
            || cand.contains("DELETE"))
    {
        issues.push("SQL f-string interpolation still present - use parameterized execute with bound parameters".to_string());
    }
    let oe_r = finding.language.tree_sitter_error_count_for_path(&finding.path, &file_source);
    let ne_r = finding.language.tree_sitter_error_count_for_path(&finding.path, &cs);
    let ts_r = match (oe_r, ne_r) {
        (Some(0), Some(0)) => true,
        (Some(oe), Some(ne)) if oe > 0 && ne <= oe => {
            finding.language.parses_cleanly_for_path(&finding.path, &cand)
        }
        _ => false,
    };
    if !ts_r {
        issues.push("tree-sitter syntax check failed".to_string());
    } else if oe_r == Some(0) {
        let (l_ok, l_diag) = external_lint_with_diag(&lang_str, &cs, &finding.path);
        if l_ok == Some(false) {
            issues.push(format!("compiler/lint error: {}", l_diag));
        }
    }
    if issues.is_empty() {
        let ns = eff_start + 1;
        let ne = ns + cand.lines().count().saturating_sub(1);
        let res = PolyglotScanner::scan_source(&finding.path, &cs, &rules);
        if res.iter().any(|f| {
            f.pattern_name == finding.pattern_name
                && f.sink_start_line + 2 >= ns
                && f.sink_end_line <= ne + 2
        }) {
            issues.push(format!(
                "AST rescan still detects {} sink; eliminate the unsafe sink",
                finding.pattern_name
            ));
        }
    }
    issues
}

#[allow(clippy::too_many_arguments)]
fn generate_retry_patch(
    finding: &SecurityFinding,
    file_source: &str,
    lines: &[&str],
    live_sink_start: usize,
    live_sink_end: usize,
    live_sink_line: usize,
    lang_str: &str,
    rules: &[SecurityRule],
) -> std::result::Result<(String, usize, usize), (&'static str, String)> {
    let (eff_start, eff_end) = compute_effective_span(
        finding,
        file_source,
        lines,
        live_sink_start,
        live_sink_end,
        live_sink_line,
    );
    let effective_snippet = lines[eff_start..=eff_end].join("\n");

    let header_imports: String = lines.iter().take(30).copied().collect::<Vec<_>>().join("\n");
    let context_snippet = format!(
        "{}\n\n// ... enclosing function context ...\n{}",
        header_imports, finding.source_snippet
    );

    let mut replacement = String::new();
    let mut gen_err: Option<String> = None;
    let mut gate_err: Option<String> = None;
    let mut feedback = String::new();
    for attempt in 0..3 {
        let ctx = if feedback.is_empty() {
            context_snippet.clone()
        } else {
            format!("{}\n\nPREVIOUS ATTEMPT REJECTED: {}\nFix this. Keep identifiers and table-name expressions exactly as in the snippet; never hardcode names.", context_snippet, feedback)
        };
        match nexus_ast_tool::client::ApiClient::generate_security_patch_with_context(
            &finding.pattern_name,
            &effective_snippet,
            &ctx,
            &lang_str,
        ) {
            Ok(r) => replacement = r,
            Err(e) => {
                gen_err = Some(e.to_string());
                break;
            }
        }
        if false {
            break;
        }
        let is_php_retry = lang_str.eq_ignore_ascii_case("PHP");
        let cand_raw = nexus_ast_tool::sanitizer::sanitize_model_patch(&replacement, is_php_retry);
        let cand = format_with_indentation(&cand_raw, lines[eff_start]);
        let mut cs = lines[..eff_start].join("\n");
        cs.push('\n');
        cs.push_str(&cand);
        if eff_end + 1 < lines.len() {
            cs.push('\n');
            cs.push_str(&lines[eff_end + 1..].join("\n"));
        }
        let issues = check_candidate_issues(
            &cand,
            &cs,
            eff_start,
            eff_end,
            &effective_snippet,
            file_source,
            finding,
            lang_str,
            rules,
        );
        if issues.is_empty() {
            gate_err = None;
            break;
        }
        let issue_summary = issues.join("; ");
        if attempt == 2 {
            gate_err = Some(issue_summary);
            break;
        }
        let preview: String = cand.chars().take(1200).collect();
        feedback = format!("{}\nRejected candidate was:\n```\n{}\n```", issue_summary, preview);
        println!(
            "        [🔁 Retry {}/2] Gate failed ({}). Regenerating.",
            attempt + 1,
            issue_summary
        );
    }
    if let Some(e) = gen_err {
        return Err(("Patch Gen Error", e));
    }
    if let Some(ge) = gate_err {
        return Err(("Patch Rejected", ge));
    }

    let is_php = lang_str.eq_ignore_ascii_case("PHP");
    let raw_cleaned = nexus_ast_tool::sanitizer::sanitize_model_patch(&replacement, is_php);
    let target_first_line = lines[eff_start];
    let indented_patch = format_with_indentation(&raw_cleaned, target_first_line);

    Ok((indented_patch, eff_start, eff_end))
}

fn build_patched_source(
    file_source: &str,
    lines: &[&str],
    effective_start: usize,
    effective_end: usize,
    cleaned_patch: &str,
) -> (String, String) {
    let crlf = file_source.matches("\r\n").count() * 2 > file_source.matches('\n').count();
    let sep = if crlf { "\r\n" } else { "\n" };
    let patch_text =
        if crlf { cleaned_patch.replace('\n', "\r\n") } else { cleaned_patch.to_string() };

    let mut new_source = String::with_capacity(file_source.len() + patch_text.len());
    new_source.push_str(&lines[..effective_start].join(sep));
    if effective_start > 0 {
        new_source.push_str(sep);
    }
    new_source.push_str(&patch_text);
    if effective_end + 1 < lines.len() {
        new_source.push_str(sep);
        new_source.push_str(&lines[effective_end + 1..].join(sep));
    }
    if file_source.ends_with('\n') && !new_source.ends_with('\n') {
        new_source.push_str(sep);
    }
    (new_source, patch_text)
}

#[allow(clippy::too_many_arguments)]
fn run_verification_gates(
    finding: &SecurityFinding,
    file_source: &str,
    new_source: &str,
    cleaned_patch: &str,
    patch_text: &str,
    effective_start: usize,
    lang_str: &str,
    rules: &[SecurityRule],
) -> GateOutcome {
    // Gate 1: Formal Syntax Check (differential when original file has pre-existing syntax errors)
    let orig_errors =
        finding.language.tree_sitter_error_count_for_path(&finding.path, &file_source);
    let new_errors = finding.language.tree_sitter_error_count_for_path(&finding.path, &new_source);
    let ts_ok = match (orig_errors, new_errors) {
        (Some(0), Some(0)) => true,
        (Some(oe), Some(ne)) if oe > 0 && ne <= oe => {
            finding.language.parses_cleanly_for_path(&finding.path, &cleaned_patch)
        }
        _ => false,
    };
    let lint = if ts_ok && orig_errors == Some(0) {
        external_lint_with_diag(&lang_str, &new_source, &finding.path).0
    } else {
        None
    };
    let syntax_ok = ts_ok && lint.unwrap_or(true);

    // Gate 2: Semantic Integrity Gate
    let mut semantic_error = String::new();
    let semantic_ok = if syntax_ok {
        match PolyglotScanner::verify_semantic_integrity(
            &finding.pattern_name,
            finding.language,
            &file_source,
            &cleaned_patch,
        ) {
            Ok(()) => true,
            Err(err) => {
                semantic_error = err;
                false
            }
        }
    } else {
        false
    };

    // Gate 3: Strict AST Rescan
    let ast_ok = if syntax_ok && semantic_ok {
        let new_start = effective_start + 1;
        let new_end = new_start + patch_text.lines().count().saturating_sub(1);
        let residuals = PolyglotScanner::scan_source(&finding.path, &new_source, &rules);
        !residuals.iter().any(|f| {
            f.pattern_name == finding.pattern_name
                && f.sink_start_line + 2 >= new_start
                && f.sink_end_line <= new_end + 2
        })
    } else {
        false
    };

    let mut static_error = String::new();
    let static_ok = if syntax_ok && semantic_ok && ast_ok && lang_str.eq_ignore_ascii_case("python")
    {
        let mut issues = patch_static_issues(&file_source, &new_source);
        if cleaned_patch.contains("json.loads") {
            let mut from = 0usize;
            while let Some(pos) = new_source[from..].find("dumps(") {
                let abs = from + pos;
                if !new_source[..abs].ends_with("json.") {
                    issues.push(
                        "deserializer swapped but a non-json dumps() write site remains"
                            .to_string(),
                    );
                    break;
                }
                from = abs + 6;
            }
        }
        if issues.is_empty() {
            true
        } else {
            static_error = issues.join("; ");
            false
        }
    } else {
        true
    };
    GateOutcome {
        ts_ok,
        lint,
        syntax_ok,
        semantic_ok,
        semantic_error,
        ast_ok,
        static_ok,
        static_error,
    }
}
