//! Pre-flight, citation, and Python conformance helpers
//! for `CorticalLoop::handle_strategize`.

use super::recovery_gates::strip_read_bodies_for_markers;
use super::*;

/// True when the strategist's raw proposal wire form contains control-token
/// leak markers. Such proposals fail `json_parser::extract_actions` and leave
/// `actions` empty, but auto-halt must NOT fire in that case: the model's
/// intent was to run a command (the command is embedded in the leaked halt
/// reasoning). Parsing failure means we cannot extract that intent, and the
/// only safe recovery is parse-fault handling (evidence marker + belief decay
/// + re-strategize), not a synthesized halt that discards the intent.
pub(super) fn proposal_was_malformed(raw: &str) -> bool {
    raw.contains("<|end|>")
        || raw.contains("<|start|>")
        || raw.contains("<rfl:")
        || raw.contains("to=execute_command")
        || raw.contains("to=halt")
        || raw.contains("to=read_file")
        || raw.contains("to=write_file")
        || raw.contains("assistant to=")
        || raw.contains("Assistant to=")
        || raw.contains("tool to=")
}

/// Strategist parse faults recorded since the last successful `[..._OK]` evidence.
pub(super) fn consecutive_parse_faults(evidence: &str) -> usize {
    let clean = strip_read_bodies_for_markers(evidence);
    let mut n = 0usize;
    for l in clean.lines() {
        let t = l.trim_start();
        if t.starts_with("[PARSE_FAULT]") || t.starts_with("[PRIOR_PARSE_FAULT]") {
            n += 1;
        } else if t
            .strip_prefix('[')
            .and_then(|r| r.split(']').next())
            .map(|m| m.ends_with("_OK"))
            .unwrap_or(false)
        {
            n = 0;
        }
    }
    n
}

fn is_deliverable_keep_header(ts: &str) -> bool {
    ts.starts_with(crate::evidence_markers::tag::CMD_OK)
        || ts.starts_with(crate::evidence_markers::tag::READ_OK)
        || ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        || ts.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
        || ts.starts_with(crate::evidence_markers::tag::SEARCH_CHECKED_OK)
        || ts.starts_with("[DAG LINEAGE")
        || ts.starts_with("[CONFORMANCE_FILE_SLICE]")
}

fn is_deliverable_stop_marker(ts: &str) -> bool {
    !ts.starts_with("[CMD_HASH]")
        && ts.starts_with('[')
        && ts.find(']').is_some_and(|idx| {
            idx >= 3
                && ts[1..idx].chars().all(|c| {
                    c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | ' ' | '-')
                })
        })
}

fn parse_chunk_start_line(ts: &str) -> usize {
    ts.split("| Lines ")
        .nth(1)
        .and_then(|rest| rest.split('-').next())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1)
}

pub(super) fn format_deliverable_evidence(raw: &str, max_chars: usize) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_keep = false;
    let mut next_line: Option<usize> = None;
    let mut pending_body = false;

    for line in raw.lines() {
        let ts = line.trim_start();
        if is_deliverable_keep_header(ts) {
            if in_keep && !cur.is_empty() {
                blocks.push(std::mem::take(&mut cur));
            }
            in_keep = true;
            next_line = None;
            pending_body = ts.starts_with(crate::evidence_markers::tag::READ_OK) || ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK);
            if ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK) {
                next_line = Some(parse_chunk_start_line(ts));
            } else if ts.starts_with(crate::evidence_markers::tag::READ_OK) {
                next_line = Some(1);
            }
            cur.push_str(line);
            cur.push('\n');
            continue;
        }
        if is_deliverable_stop_marker(ts) {
            if in_keep && !cur.is_empty() {
                blocks.push(std::mem::take(&mut cur));
            }
            in_keep = false;
            next_line = None;
            pending_body = false;
            continue;
        }
        if !in_keep {
            continue;
        }
        if pending_body {
            cur.push_str(line);
            cur.push('\n');
            if ts == "FULL FILE CONTENT:" || ts == "CONTENT:" {
                pending_body = false;
            } else if ts == "DIRECTORY LISTING:" {
                pending_body = false;
                next_line = None;
            }
            continue;
        }
        if ts.starts_with("[CONTENT TRUNCATED") || ts.starts_with("[INHERITED_EVIDENCE_BODY_") {
            next_line = None;
        }
        if let Some(n) = next_line {
            cur.push_str(&format!("L{}: {}\n", n, line));
            next_line = Some(n.saturating_add(1));
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if in_keep && !cur.is_empty() {
        blocks.push(cur);
    }
    if blocks.is_empty() {
        return raw.chars().take(120_000).collect();
    }
    let total: usize = blocks.iter().map(String::len).sum();
    if total <= max_chars {
        return blocks.concat();
    }
    let per_block = (max_chars / blocks.len().max(1)).max(2_000);
    let mut out = String::with_capacity(max_chars.min(total));
    for b in blocks {
        if out.len() >= max_chars {
            break;
        }
        let room = max_chars - out.len();
        let cap = per_block.min(room);
        for c in b.chars().take(cap) {
            out.push(c);
        }
    }
    out
}

pub(super) fn strip_outer_markdown_fence(raw: &str) -> String {
    let mut t = raw.trim();
    for tag in ["</arg_value>", "</tool_call>", "</invoke>", "</parameter>", "<|end|>", "<|start|>"]
    {
        if let Some(idx) = t.rfind(tag) {
            if idx + tag.len() + 32 >= t.len() {
                t = t[..idx].trim_end();
            }
        }
    }
    if let Some((first_line, rest)) = t.split_once('\n') {
        let fl = first_line.trim();
        let is_fence_lang = matches!(fl, "markdown" | "md" | "text" | "txt")
            || (fl.starts_with("```") && t.trim_end().ends_with("```"));
        if is_fence_lang {
            t = rest.trim_start_matches(['\r', '\n']);
            if let Some(stripped) = t.trim_end().strip_suffix("```") {
                t = stripped.trim_end();
            }
        }
    }
    format!("{}\n", t.trim_end())
}
/// A pinned `read_file:<dir>` strategy can only ever yield a directory listing,
/// so it is operationalized by reading files INSIDE that directory. Admit a
/// read_file / read_file_chunk whose path is strictly under the pinned
/// directory (component-wise, no `..`). Every other mismatch still violates.
use crate::cortical::python_conformance::is_python_test_file;

pub(super) fn strip_code_fences(raw: &str) -> String {
    let t = raw.trim();
    let t = t
        .strip_prefix("```python")
        .or_else(|| t.strip_prefix("```py"))
        .or_else(|| t.strip_prefix("```"))
        .unwrap_or(t);
    let t = t.trim_start_matches(['\r', '\n']);
    let t = if let Some(rest) = t.strip_prefix("python\n").or_else(|| t.strip_prefix("python\r\n"))
    {
        rest
    } else if let Some(rest) = t.strip_prefix("py\n").or_else(|| t.strip_prefix("py\r\n")) {
        rest
    } else {
        t
    };
    let mut t = t.trim_end();
    for tag in ["</arg_value>", "</tool_call>", "</invoke>", "</parameter>", "<|end|>", "<|start|>"]
    {
        if let Some(idx) = t.rfind(tag) {
            if idx + tag.len() + 32 >= t.len() {
                t = t[..idx].trim_end();
            }
        }
    }
    t = t.strip_suffix("```").unwrap_or(t).trim_end();
    format!("{}\n", t)
}

pub(super) async fn py_ast_check(code: &str) -> Result<(), String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("python3")
        .args([
            "-c",
            "import ast,sys\ntry:\n    ast.parse(sys.stdin.read())\nexcept SyntaxError as e:\n    print(f'{e.msg} at line {e.lineno}: {e.text}')\n    sys.exit(1)",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut si) = child.stdin.take() {
        si.write_all(code.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

pub(super) fn should_use_pytest_last_failed(evidence: &str) -> bool {
    let clean = strip_read_bodies_for_markers(evidence);
    let episode = clean.rfind("[CONFORMANCE_PASSED]").map(|i| &clean[i..]).unwrap_or(&clean);
    let Some(pos) = episode.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) else {
        return false;
    };
    let tail = &episode[pos..];
    tail.contains("FAILED ")
        && !tail.contains("ERROR collecting")
        && !tail.contains("Interrupted:")
        && !tail.contains("syntax error:")
        && !tail.contains("SyntaxError:")
        && !tail.contains("IndentationError:")
}

pub(super) async fn run_delegated_python_test_check_with_lf(
    path: &str,
    use_lf: bool,
) -> Option<Result<(), String>> {
    if !is_python_test_file(path) {
        return None;
    }
    let abs_path = tokio::fs::canonicalize(path).await.ok()?;
    let mut project_root: Option<std::path::PathBuf> = None;
    let mut cur = abs_path.parent();
    for _ in 0..4 {
        let Some(dir) = cur else { break };
        if tokio::fs::try_exists(dir.join(".venv/bin/python")).await.unwrap_or(false) {
            project_root = Some(dir.to_path_buf());
            break;
        }
        cur = dir.parent();
    }
    let project_root = project_root?;
    let venv_python = project_root.join(".venv/bin/python");
    let rel_test = abs_path.strip_prefix(&project_root).ok()?.to_string_lossy().to_string();

    if use_lf {
        let lf_path = project_root.join(".pytest_cache/v/cache/lastfailed");
        let has_lf =
            tokio::fs::read_to_string(&lf_path).await.ok().is_some_and(|c| c.contains(&rel_test));
        if has_lf {
            let fut = tokio::process::Command::new(&venv_python)
                .args(["-m", "pytest", &rel_test, "--lf", "-vv", "--tb=short"])
                .current_dir(&project_root)
                .output();
            if let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(90), fut).await
            {
                if !out.status.success() {
                    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if !stderr.trim().is_empty() {
                        combined.push('\n');
                        combined.push_str(&stderr);
                    }
                    if combined.contains(" failed") || combined.contains("ERROR ") {
                        return Some(Err(combined));
                    }
                }
            }
        }
    }

    let fut = tokio::process::Command::new(&venv_python)
        .arg("-m")
        .arg("pytest")
        .arg(&rel_test)
        .arg("-q")
        .arg("--tb=short")
        .current_dir(&project_root)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(90), fut).await.ok()?.ok()?;
    if output.status.success() {
        return Some(Ok(()));
    }
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("No module named pytest") {
        return None;
    }
    if !stderr.trim().is_empty() {
        combined.push('\n');
        combined.push_str(&stderr);
    }
    Some(Err(combined))
}

pub(super) fn has_direct_python_entrypoint(content: &str) -> bool {
    content.contains("__main__")
        || content.lines().any(|l| l.starts_with("assert "))
        || content.lines().any(|l| {
            !l.starts_with(' ')
                && !l.starts_with('\t')
                && l.trim_start().starts_with("test_")
                && l.contains('(')
        })
}

pub(super) async fn run_direct_python_test_check(
    path: &str,
    content: &str,
) -> Option<Result<(), String>> {
    if !is_python_test_file(path) || !has_direct_python_entrypoint(content) {
        return None;
    }
    let abs_path = tokio::fs::canonicalize(path).await.ok()?;
    let mut py_bin = "python3".to_string();
    let mut cur = abs_path.parent();
    for _ in 0..4 {
        let Some(dir) = cur else { break };
        let cand = dir.join(".venv/bin/python");
        if tokio::fs::try_exists(&cand).await.unwrap_or(false) {
            py_bin = cand.to_string_lossy().into_owned();
            break;
        }
        cur = dir.parent();
    }
    let fut = tokio::process::Command::new(&py_bin).arg(&abs_path).output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), fut).await.ok()?.ok()?;
    if output.status.success() {
        return Some(Ok(()));
    }
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    Some(Err(combined))
}

pub(crate) fn ast_test_repair_enabled() -> bool {
    !std::env::var("NEXUS_AST_TEST_REPAIR")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "0" | "false" | "FALSE" | "no" | "NO"))
}

fn is_valid_py_ident(s: &str) -> bool {
    !s.is_empty()
        && s != "<module>"
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !s.chars().next().unwrap().is_ascii_digit()
}

pub(super) fn path_matches_python_target(fpath: &str, target_path: Option<&str>) -> bool {
    let f = fpath.trim().trim_start_matches("./");
    if !f.ends_with(".py") {
        return false;
    }
    match target_path {
        Some(tp) => {
            let t = tp.trim().trim_start_matches("./");
            if t == f || t.ends_with(&format!("/{}", f)) {
                return true;
            }
            t.rsplit('/').next().is_some_and(|base| f == base || f.ends_with(&format!("/{}", base)))
        }
        None => f.starts_with("tests/") || f.contains("/tests/") || f.starts_with("test_"),
    }
}

pub(crate) fn failing_python_repair_symbols(
    evidence: &str,
    target_path: Option<&str>,
) -> Vec<String> {
    collect_failing_python_repair_symbols(evidence, target_path).unwrap_or_default()
}

pub(crate) fn next_failing_python_repair_symbol(
    evidence: &str,
    target_path: Option<&str>,
) -> Option<String> {
    failing_python_repair_symbols(evidence, target_path).into_iter().next()
}

fn collect_failing_python_repair_symbols(
    evidence: &str,
    target_path: Option<&str>,
) -> Option<Vec<String>> {
    let clean = strip_read_bodies_for_markers(evidence);
    let pos = clean.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)?;
    let tail = &clean[pos..];

    let mut candidates: Vec<String> = Vec::new();
    let mut cur_test: Option<String> = None;
    let mut cur_inner: Option<String> = None;

    let flush_block = |candidates: &mut Vec<String>,
                       cur_test: &mut Option<String>,
                       cur_inner: &mut Option<String>| {
        if let Some(inner) = cur_inner.take() {
            if !candidates.iter().any(|c| c == &inner) {
                candidates.push(inner);
            }
        }
        if let Some(test_fn) = cur_test.take() {
            if !candidates.iter().any(|c| c == &test_fn) {
                candidates.push(test_fn);
            }
        }
    };

    for line in tail.lines() {
        let t = line.trim();
        if t.starts_with("[CONFORMANCE_FILE_SLICE]")
            || t.starts_with("[CONF_STATE_")
            || t.starts_with("[AST_TARGET_STALLED]")
            || t.starts_with("[CONFORMANCE_EDIT_NOTE]")
        {
            break;
        }
        if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
            flush_block(&mut candidates, &mut cur_test, &mut cur_inner);
            let name = t.trim_matches('_').trim();
            let fn_name =
                name.rsplit('.').next().unwrap_or(name).split('[').next().unwrap_or("").trim();
            if fn_name.starts_with("test_") && is_valid_py_ident(fn_name) {
                cur_test = Some(fn_name.to_string());
            }
            continue;
        }
        if t.starts_with("===") && t.ends_with("===") && !t.contains("FAILURES") {
            flush_block(&mut candidates, &mut cur_test, &mut cur_inner);
            continue;
        }
        if cur_test.is_some() {
            if let Some((left, right)) = t.split_once(": in ") {
                if let Some((fpath, linestr)) = left.rsplit_once(':') {
                    let linestr = linestr.trim();
                    if !linestr.is_empty()
                        && linestr.chars().all(|c| c.is_ascii_digit())
                        && path_matches_python_target(fpath, target_path)
                    {
                        let fn_name = right.split_whitespace().next().unwrap_or("").trim();
                        if is_valid_py_ident(fn_name) {
                            cur_inner = Some(fn_name.to_string());
                        }
                    }
                }
            }
        }
        if let Some(rest) = t.strip_prefix("FAILED ") {
            let id = rest.split_whitespace().next().unwrap_or("");
            let fn_name =
                id.rsplit("::").next().unwrap_or(id).split('[').next().unwrap_or("").trim();
            if fn_name.starts_with("test_")
                && is_valid_py_ident(fn_name)
                && !candidates.iter().any(|c| c == fn_name)
            {
                candidates.push(fn_name.to_string());
            }
        }
    }
    flush_block(&mut candidates, &mut cur_test, &mut cur_inner);

    let stalled = stalled_python_repair_symbols(evidence, target_path);
    Some(candidates.into_iter().filter(|c| !stalled.contains(c)).collect())
}

type GapTarget = (String, String, Option<(u32, u32)>);

pub(super) fn unread_source_ref_for_write(
    read_only: bool,
    objective: &str,
    targets: &[String],
    local_evidence: &str,
    coverage_current: Option<&str>,
    open_gap: Option<(u32, u32)>,
    dpath: &str,
) -> Option<GapTarget> {
    if read_only
        || crate::evidence_markers::has_mutation_marker(local_evidence)
        || unresolved_pytest_conformance_failure(local_evidence)
        || strip_read_bodies_for_markers(local_evidence)
            .matches("[CRITIC_VETO] READ-BEFORE-WRITE GATE:")
            .count()
            >= 3
        || crate::cortical::halt_claims::is_report_artifact(dpath)
        || !crate::cortical::source_ref::is_code_or_test_path(dpath)
    {
        return None;
    }
    let missing = crate::cortical::source_ref::unread_referenced_sources(
        objective,
        targets,
        local_evidence,
        coverage_current,
        open_gap.is_some(),
    );
    let unread = missing.into_iter().find(|m| {
        std::path::Path::new(m).is_file()
            && !is_deliverable_alias(m, dpath)
            && !targets.iter().any(|t| is_deliverable_alias(m, t))
    })?;
    let sat = crate::cortical::source_ref::source_read_satisfied(local_evidence, &unread);
    let (next_read, gap_used) = if let (true, Some((gs, ge))) = (sat, open_gap) {
        (format!("read_file_chunk:{}:{}:{}", unread, gs, ge), Some((gs, ge)))
    } else {
        (format!("read_file:{}", unread), None)
    };
    Some((unread, next_read, gap_used))
}

pub(crate) fn is_deliverable_alias(candidate: &str, target: &str) -> bool {
    if crate::evidence_paths::paths_equivalent(candidate, target) {
        return true;
    }
    let nc = crate::evidence_paths::normalize_path(candidate);
    let nt = crate::evidence_paths::normalize_path(target);
    !nc.is_empty()
        && !nt.is_empty()
        && (nc == nt || nt.ends_with(&format!("/{}", nc)) || nc.ends_with(&format!("/{}", nt)))
}

fn pytest_failure_body(cleaned_ev: &str) -> &str {
    let tail =
        cleaned_ev.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).map(|p| &cleaned_ev[p..]).unwrap_or("");
    let end = [
        "[CONFORMANCE_FILE_SLICE]",
        "[CONF_STATE_",
        "[AST_TARGET_STALLED]",
        "[CONFORMANCE_EDIT_NOTE]",
        "Fix failing tests directly via",
        "=========================== short test summary info",
    ]
    .iter()
    .filter_map(|m| tail.find(m))
    .min()
    .unwrap_or(tail.len());
    &tail[..end]
}

pub(super) fn has_multi_name_or_import_fault(cleaned_ev: &str) -> bool {
    let body = pytest_failure_body(cleaned_ev);
    body.matches("E   NameError: name '").count() >= 2
        || body.contains("E   ImportError:")
        || body.contains("E   ModuleNotFoundError:")
        || body.contains("E   cannot import name ")
        || body.contains("ImportError while importing test module")
}

pub(super) fn has_shared_pytest_failure_reason(cleaned_ev: &str) -> bool {
    let body = pytest_failure_body(cleaned_ev);
    if body.is_empty() {
        return false;
    }
    let mut keys: Vec<String> = Vec::new();
    let mut cur_actual: Option<String> = None;
    let mut cur_other: Option<String> = None;
    let mut in_block = false;
    let flush = |keys: &mut Vec<String>, a: &mut Option<String>, o: &mut Option<String>| {
        if let Some(k) = a.take().or_else(|| o.take()) {
            keys.push(k);
        }
        *o = None;
    };
    for line in body.lines() {
        let t = line.trim();
        if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
            flush(&mut keys, &mut cur_actual, &mut cur_other);
            in_block = true;
            continue;
        }
        if !in_block {
            continue;
        }
        if let Some(rest) = t.strip_prefix("E   ") {
            let r = rest.trim();
            if r.starts_with("Actual message:") {
                cur_actual = Some(r.to_string());
            } else if cur_other.is_none() {
                cur_other = Some(r.to_string());
            }
        }
    }
    flush(&mut keys, &mut cur_actual, &mut cur_other);
    for i in 0..keys.len() {
        if keys[i + 1..].iter().any(|k| k == &keys[i]) {
            return true;
        }
    }
    false
}

pub(super) fn has_mostly_passing_episode(cleaned_ev: &str) -> bool {
    if latest_pytest_pass_fail(cleaned_ev)
        .is_some_and(|(failed, passed)| passed >= 10 && passed > failed)
    {
        return true;
    }
    let episode =
        cleaned_ev.rfind("[CONFORMANCE_PASSED]").map(|i| &cleaned_ev[i..]).unwrap_or(cleaned_ev);
    let mut best_passed = 0usize;
    for line in episode.lines() {
        if let Some((f, p)) = parse_pytest_counts_line(line) {
            if p >= 10 && p > f {
                best_passed = best_passed.max(p);
            }
        }
    }
    best_passed >= 10
        && latest_pytest_pass_fail(cleaned_ev).is_some_and(|(failed, _)| failed < best_passed)
}

#[cfg(test)]
mod phase5_lf_tests {
    use super::{has_mostly_passing_episode, should_use_pytest_last_failed};

    #[test]
    fn lf_gate_skips_collection_and_syntax_errors() {
        let ok = concat!(
            "[WRITE_CONFORMANCE_FAILED] t.py: FAILED t.py::a\n",
            "[PATCH_FUNCTION_OK] t.py:a\n",
        );
        assert!(should_use_pytest_last_failed(ok));
        let col = "[WRITE_CONFORMANCE_FAILED] t.py: ERROR collecting t.py\n";
        assert!(!should_use_pytest_last_failed(col));
        let done = format!("{ok}[CONFORMANCE_PASSED] t.py\n");
        assert!(!should_use_pytest_last_failed(&done));
    }

    #[test]
    fn mostly_passing_episode_survives_lf_subset_runs() {
        let ev = concat!(
            "[PRIOR_CONFORMANCE_FAILED] [FULL_COUNTS: 13 failed, 77 passed]\n",
            "[WRITE_CONFORMANCE_FAILED] t.py: 5 failed, 85 deselected\n"
        );
        assert!(has_mostly_passing_episode(ev));
    }
}

fn parse_pytest_counts_line(line: &str) -> Option<(usize, usize)> {
    let tr = line.trim().trim_matches('=').trim();
    if !tr.contains(" passed") && !tr.contains(" failed") {
        return None;
    }
    let mut failed = 0usize;
    let mut passed = 0usize;
    let mut matched = false;
    let toks: Vec<&str> = tr.split_whitespace().collect();
    for w in toks.windows(2) {
        let num = w[0].trim_matches(|c: char| !c.is_ascii_digit());
        let Ok(v) = num.parse::<usize>() else {
            continue;
        };
        let lbl = w[1].trim_end_matches([',', ';', '.', ']']);
        if lbl == "failed" {
            failed = v;
            matched = true;
        } else if lbl == "passed" {
            passed = v;
            matched = true;
        }
    }
    if matched {
        Some((failed, passed))
    } else {
        None
    }
}

pub(super) fn latest_pytest_pass_fail(cleaned_ev: &str) -> Option<(usize, usize)> {
    let tail = cleaned_ev
        .rfind("[WRITE_CONFORMANCE_FAILED]")
        .map(|i| &cleaned_ev[i..])
        .unwrap_or(cleaned_ev);
    let mut best: Option<(usize, usize)> = None;
    for line in tail.lines() {
        if let Some(pair) = parse_pytest_counts_line(line) {
            best = Some(pair);
        }
    }
    best
}

pub(crate) fn stalled_python_repair_symbols(
    evidence: &str,
    target_path: Option<&str>,
) -> std::collections::HashSet<String> {
    let clean = strip_read_bodies_for_markers(evidence);
    let mut stalled = std::collections::HashSet::<String>::new();
    let mut persistent_stalled = std::collections::HashSet::<String>::new();
    let mut unproductive_edits = std::collections::HashMap::<String, usize>::new();
    let mut pending_patched: Vec<String> = Vec::new();
    let mut recent_mutated_fn: Option<String> = None;
    let mut last_conf_reason: Option<String> = None;

    for line in clean.lines() {
        let t = line.trim();
        if t.starts_with("[CONFORMANCE_PROGRESS_STEP]") {
            for fn_name in pending_patched.drain(..) {
                unproductive_edits.remove(&fn_name);
                stalled.remove(&fn_name);
                persistent_stalled.remove(&fn_name);
            }
            continue;
        }
        if t.starts_with("[CODER_RECOVERY]") || t.starts_with("[CONFORMANCE_PASSED]") {
            stalled.clear();
            persistent_stalled.clear();
            unproductive_edits.clear();
            pending_patched.clear();
            recent_mutated_fn = None;
            continue;
        }
        if t.starts_with("[WRITE_CONFORMANCE_FAILED]")
            || t.starts_with("[PRIOR_CONFORMANCE_FAILED]")
        {
            for fn_name in pending_patched.drain(..) {
                if fn_name.starts_with("test_") {
                    let cnt = unproductive_edits.entry(fn_name.clone()).or_insert(0);
                    *cnt += 1;
                    if *cnt >= 2 {
                        persistent_stalled.insert(fn_name);
                    }
                }
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("[CONF_STATE_REASON:") {
            let trimmed = rest.trim_end_matches(']');
            let parts: Vec<&str> = trimmed.splitn(3, ':').collect();
            if parts.len() == 3 {
                let (p, _hash, reason) = (parts[0], parts[1], parts[2]);
                let matches_target = target_path.is_none_or(|tp| {
                    path_matches_python_target(p, Some(tp)) || tp.trim() == p.trim()
                });
                if matches_target && !reason.is_empty() {
                    if let Some(prev) = &last_conf_reason {
                        if prev != reason {
                            stalled.clear();
                        }
                    }
                    last_conf_reason = Some(reason.to_string());
                }
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("[CONFORMANCE_EDIT_NOTE]") {
            let note_path = rest.split('`').nth(1).unwrap_or("").trim();
            let matches_target = note_path.is_empty()
                || target_path.is_none_or(|tp| {
                    path_matches_python_target(note_path, Some(tp)) || tp.trim() == note_path
                });
            if matches_target {
                if let Some(p_idx) = rest.find("(patched:") {
                    let after = &rest[p_idx + "(patched:".len()..];
                    let fn_list = after.split(')').next().unwrap_or("");
                    let mut cleared_helper = false;
                    for raw_fn in fn_list.split(',') {
                        let fn_trim = raw_fn.trim().trim_matches('`');
                        if is_valid_py_ident(fn_trim) {
                            if !pending_patched.iter().any(|s| s == fn_trim) {
                                pending_patched.push(fn_trim.to_string());
                            }
                            stalled.remove(fn_trim);
                            if !fn_trim.starts_with("test_") {
                                cleared_helper = true;
                            }
                        }
                    }
                    if cleared_helper {
                        stalled.retain(|s| !s.starts_with("test_"));
                        persistent_stalled.clear();
                        unproductive_edits.clear();
                    }
                    recent_mutated_fn = None;
                } else {
                    stalled.clear();
                    persistent_stalled.clear();
                    unproductive_edits.clear();
                    pending_patched.clear();
                    recent_mutated_fn = None;
                }
            }
        } else if let Some(rest) = t.strip_prefix("[PATCH_FUNCTION_OK]") {
            if let Some((p, fn_name)) = rest.trim().rsplit_once(':') {
                if target_path.is_none_or(|tp| {
                    path_matches_python_target(p, Some(tp)) || tp.trim() == p.trim()
                }) {
                    let fn_trim = fn_name.split_whitespace().next().unwrap_or("").trim();
                    if is_valid_py_ident(fn_trim) {
                        if !pending_patched.iter().any(|s| s == fn_trim) {
                            pending_patched.push(fn_trim.to_string());
                        }
                        stalled.remove(fn_trim);
                        if !fn_trim.starts_with("test_") {
                            stalled.retain(|s| !s.starts_with("test_"));
                            persistent_stalled.clear();
                            unproductive_edits.clear();
                        }
                    }
                    recent_mutated_fn = None;
                }
            }
        } else if let Some(rest) = t.strip_prefix("[WRITE_OK]") {
            let p = rest.split_whitespace().next().unwrap_or("").trim();
            let matches_target = p.is_empty()
                || target_path
                    .is_none_or(|tp| path_matches_python_target(p, Some(tp)) || tp.trim() == p);
            if matches_target {
                stalled.clear();
                persistent_stalled.clear();
                unproductive_edits.clear();
                pending_patched.clear();
                recent_mutated_fn = None;
            }
        } else if let Some(rest) = t.strip_prefix("[AST_TARGET_STALLED]:") {
            if let Some((p, fn_name)) = rest.rsplit_once(':') {
                if target_path.is_none_or(|tp| {
                    path_matches_python_target(p, Some(tp)) || tp.trim() == p.trim()
                }) && is_valid_py_ident(fn_name.trim())
                {
                    stalled.insert(fn_name.trim().to_string());
                }
            }
        } else if let Some(rest) = t.strip_prefix("[PATCH_IDEMPOTENT_OK]") {
            if let Some((p, fn_name)) = rest.trim().rsplit_once(':') {
                if target_path.is_none_or(|tp| {
                    path_matches_python_target(p, Some(tp)) || tp.trim() == p.trim()
                }) && is_valid_py_ident(fn_name.trim())
                {
                    stalled.insert(fn_name.trim().to_string());
                }
            }
        } else if t.starts_with("[LOOP_VETO]") {
            let mut search = t;
            while let Some(idx) = search.find("patch_function:") {
                let after = &search[idx + "patch_function:".len()..];
                let token = after.split([')', ' ', ',', ';']).next().unwrap_or("");
                if let Some((prefix, _hash)) = token.rsplit_once(':') {
                    if let Some((_p, fn_name)) = prefix.rsplit_once(':') {
                        if is_valid_py_ident(fn_name.trim()) {
                            stalled.insert(fn_name.trim().to_string());
                        }
                    }
                }
                search = after;
            }
        } else if let Some(rest) = t.strip_prefix("[PATCH_MUTATION_VERIFIED]") {
            if let Some((_p, fn_name)) = rest.trim().rsplit_once(':') {
                let fn_trim = fn_name.split_whitespace().next().unwrap_or("").trim();
                if is_valid_py_ident(fn_trim) {
                    recent_mutated_fn = Some(fn_trim.to_string());
                }
            }
        } else if t.starts_with("[DIFF_PATCH_REJECTED]") {
            if let Some(fn_name) = recent_mutated_fn.take() {
                stalled.insert(fn_name);
            }
            if let Some(idx) = t.find("FAILED ") {
                let id = t[idx + "FAILED ".len()..].split_whitespace().next().unwrap_or("");
                let fn_name =
                    id.rsplit("::").next().unwrap_or(id).split('[').next().unwrap_or("").trim();
                if is_valid_py_ident(fn_name) {
                    stalled.insert(fn_name.to_string());
                }
            }
        }
    }

    stalled.extend(persistent_stalled);
    stalled
}

#[cfg(test)]
mod ast_repair_target_tests {
    use super::*;

    #[test]
    fn prioritizes_innermost_helper_in_target_file_over_imported_module() {
        let ev = "\
[WRITE_CONFORMANCE_FAILED] `glm-5.3-flash-from-scratch/tests/test_vision_unit.py`: pytest check failed:
=================================== FAILURES ===================================
__________________ test_direct_patch_image_encoder_invalid ____________________
tests/test_vision_unit.py:322: in test_direct_patch_image_encoder_invalid
    encoder = DirectPatchImageEncoder(dim=16, patch_size=5, image_size=33)
glm53_flash/vision.py:316: in __init__
    raise ValueError(\"bad\")
E   ValueError: bad
____________________ test_vision_transformer_block_mlp_ref _____________________
tests/test_vision_unit.py:254: in test_vision_transformer_block_mlp_ref
    ref = _ref_vision_swiglu(hidden)
tests/test_vision_unit.py:77: in _ref_vision_swiglu
    down = hidden @ down_proj_weight.T
E   RuntimeError: shape mismatch
";
        assert_eq!(
            next_failing_python_repair_symbol(
                ev,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            )
            .as_deref(),
            Some("test_direct_patch_image_encoder_invalid")
        );

        let helper_first_ev = "\
[WRITE_CONFORMANCE_FAILED] `glm-5.3-flash-from-scratch/tests/test_vision_unit.py`: pytest check failed:
=================================== FAILURES ===================================
____________________ test_vision_transformer_block_mlp_ref _____________________
tests/test_vision_unit.py:254: in test_vision_transformer_block_mlp_ref
    ref = _ref_vision_swiglu(hidden)
tests/test_vision_unit.py:77: in _ref_vision_swiglu
    down = hidden @ down_proj_weight.T
E   RuntimeError: shape mismatch
";
        assert_eq!(
            next_failing_python_repair_symbol(
                helper_first_ev,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            )
            .as_deref(),
            Some("_ref_vision_swiglu")
        );
    }

    #[test]
    fn unrelated_patched_test_does_not_clear_stalled_symbols_but_helper_edit_resets_tests() {
        let ev = "[AST_TARGET_STALLED]:glm-5.3-flash-from-scratch/tests/test_vision_unit.py:test_one
[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `glm-5.3-flash-from-scratch/tests/test_vision_unit.py` (patched: test_two); earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.
[WRITE_CONFORMANCE_FAILED] `glm-5.3-flash-from-scratch/tests/test_vision_unit.py`: pytest check failed:
=========================== short test summary info ============================
FAILED tests/test_vision_unit.py::test_one - AssertionError
FAILED tests/test_vision_unit.py::test_two - AssertionError
";
        assert_eq!(
            next_failing_python_repair_symbol(
                ev,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            )
            .as_deref(),
            Some("test_two")
        );

        let helper_edited = format!(
            "{}\n[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `glm-5.3-flash-from-scratch/tests/test_vision_unit.py` (patched: _ref_helper); stale.\n",
            ev
        );
        assert_eq!(
            next_failing_python_repair_symbol(
                &helper_edited,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            )
            .as_deref(),
            Some("test_one")
        );
    }

    #[test]
    fn rotates_past_stalled_vetoed_and_rejected_symbols_and_resets_after_edit() {
        let ev = "\
[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `glm-5.3-flash-from-scratch/tests/test_vision_unit.py`
[AST_TARGET_STALLED]:glm-5.3-flash-from-scratch/tests/test_vision_unit.py:_ref_vision_swiglu
[LOOP_VETO] Identical already attempted (patch_function:glm-5.3-flash-from-scratch/tests/test_vision_unit.py:test_vision_transformer_block_mlp_ref:1a5b633c9fbfaea8).
[WRITE_CONFORMANCE_FAILED] `glm-5.3-flash-from-scratch/tests/test_vision_unit.py`: pytest check failed:
=================================== FAILURES ===================================
____________________ test_vision_transformer_block_mlp_ref _____________________
tests/test_vision_unit.py:254: in test_vision_transformer_block_mlp_ref
    ref = _ref_vision_swiglu(hidden)
tests/test_vision_unit.py:77: in _ref_vision_swiglu
    down = hidden @ down_proj_weight.T
E   RuntimeError: shape mismatch
=========================== short test summary info ============================
FAILED tests/test_vision_unit.py::test_vision_transformer_block_mlp_ref - RuntimeError
FAILED tests/test_vision_unit.py::test_multimodal_projector_forward - RuntimeError
";
        assert_eq!(
            next_failing_python_repair_symbol(
                ev,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            )
            .as_deref(),
            Some("test_multimodal_projector_forward")
        );

        let all_stalled = format!(
            "{}\n[DIFF_PATCH_REJECTED] Oscillation detected: FAILED tests/test_vision_unit.py::test_multimodal_projector_forward\n",
            ev
        );
        assert_eq!(
            next_failing_python_repair_symbol(
                &all_stalled,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            ),
            None
        );

        let after_real_edit = format!(
            "{}\n[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `glm-5.3-flash-from-scratch/tests/test_vision_unit.py`\n",
            all_stalled
        );
        assert_eq!(
            next_failing_python_repair_symbol(
                &after_real_edit,
                Some("glm-5.3-flash-from-scratch/tests/test_vision_unit.py")
            )
            .as_deref(),
            Some("_ref_vision_swiglu")
        );
    }
}

pub(crate) fn unresolved_pytest_conformance_needs_inspection(evidence: &str) -> bool {
    let cleaned = strip_read_bodies_for_markers(evidence);
    let mut last_pytest_fail: Option<usize> = None;
    let mut last_progress: Option<usize> = None;
    for (i, line) in cleaned.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("[WRITE_CONFORMANCE_FAILED]") && t.contains("pytest check failed:") {
            last_pytest_fail = Some(i);
        } else if t.starts_with("[READ_OK]")
            || t.starts_with("[READ_CHUNK_OK]")
            || t.starts_with("[READ_FUNCTION_OK]")
            || t.starts_with("[SEARCH_CODE_OK]")
            || t.starts_with("[SEARCH_MEMORY_OK]")
            || t.starts_with("[WRITE_OK]")
            || t.starts_with("[DIFF_PATCH_OK]")
            || t.starts_with("[REPLACE_LINES_OK]")
            || t.starts_with("[PATCH_FUNCTION_OK]")
        {
            last_progress = Some(i);
        }
    }
    match (last_pytest_fail, last_progress) {
        (Some(f), Some(p)) => f > p,
        (Some(_), None) => true,
        _ => false,
    }
}

pub(crate) fn unresolved_pytest_conformance_failure(evidence: &str) -> bool {
    let cleaned = strip_read_bodies_for_markers(evidence);
    let mut last_pytest_fail: Option<usize> = None;
    let mut last_mutation: Option<usize> = None;
    for (i, line) in cleaned.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("[WRITE_CONFORMANCE_FAILED]") && t.contains("pytest check failed:") {
            last_pytest_fail = Some(i);
        } else if t.starts_with("[WRITE_OK]")
            || t.starts_with("[DIFF_PATCH_OK]")
            || t.starts_with("[REPLACE_LINES_OK]")
            || t.starts_with("[PATCH_FUNCTION_OK]")
            || t.starts_with("[ATOMIC_PATCH_OK]")
        {
            last_mutation = Some(i);
        }
    }
    match (last_pytest_fail, last_mutation) {
        (Some(f), Some(m)) => f > m,
        (Some(_), None) => true,
        _ => false,
    }
}

pub(super) fn condense_pytest_output(raw: &str, max_bytes: usize) -> String {
    let capped_lines: Vec<String> = raw
        .lines()
        .map(|l| {
            if l.len() > 600 {
                let b = l.floor_char_boundary(597);
                format!("{}...", &l[..b])
            } else {
                l.to_string()
            }
        })
        .collect();
    let normalized = capped_lines.join("\n");
    if normalized.len() <= max_bytes {
        return normalized;
    }
    let head_budget = (max_bytes * 55) / 100;
    let tail_budget = max_bytes.saturating_sub(head_budget + 64);
    let head_end = normalized.floor_char_boundary(head_budget);
    let tail_start = normalized.ceil_char_boundary(normalized.len().saturating_sub(tail_budget));
    format!(
        "{}\n... [PYTEST OUTPUT CONDENSED: middle truncated] ...\n{}",
        &normalized[..head_end],
        &normalized[tail_start..]
    )
}

#[cfg(test)]
mod mirror_python_test_check_tests {
    use super::is_python_test_file;

    #[test]
    fn python_test_file_detection_matches_unit_test_paths() {
        assert!(is_python_test_file("pkg/tests/test_module_unit.py"));
        assert!(is_python_test_file("tests/module_test.py"));
        assert!(!is_python_test_file("pkg/src/module.py"));
        assert!(!is_python_test_file("report.md"));
    }
}

/// True when the most recent [CRITIC_VETO] block mentions line numbers,
/// citations, or grep -n. Used by the citation pre-flight gate: after this
/// veto, the strategist's drafts will keep failing without authoritative
/// line numbers, so the cortex forces a grep instead of a fourth draft.
pub(super) fn citation_veto_pending(evidence: &str) -> bool {
    // Never let markers that appear inside READ_OK bodies trigger a real veto.
    let clean = strip_read_bodies_for_markers(evidence);
    let Some(pos) = clean.rfind("[CRITIC_VETO]") else {
        return false;
    };
    // A veto block is 1-3 KB; take the tail slice from pos to a generous
    // bound. Any mention of lines/citations/grep/grep -n signals the
    // citation-discipline veto shape specifically.
    // IMPORTANT: take the tail from `clean`, not the original evidence.
    // Offsets in clean do not correspond to offsets in evidence after stripping.
    let tail: String = clean[pos..].chars().take(3000).collect();
    let l = tail.to_ascii_lowercase();
    l.contains("line number")
        || l.contains("line-number")
        || l.contains("line range")
        || l.contains("line citation")
        || l.contains("unverified line")
        || l.contains("unverified span")
        || l.contains("unverified-span")
        || l.contains("grep -n")
        || l.contains("rg -n")
}

/// True when evidence already contains a grep -n or rg -n [CMD_OK] block.
/// If so, the strategist can derive line numbers and the pre-flight is a
/// no-op.
pub(super) fn grep_evidence_present(evidence: &str) -> bool {
    // Strip read bodies so source text that merely quotes a
    // `[CMD_OK] Command: grep -n` line cannot satisfy the check.
    let clean = strip_read_bodies_for_markers(evidence);
    clean.lines().any(|line| {
        let Some(cmd) = line.trim_start().strip_prefix("[CMD_OK] Command: ") else {
            return false;
        };
        // The executor logs `cd <workspace> && <cmd>`; judge each pipeline
        // segment on its own so the cd prefix and pipes cannot hide the grep.
        cmd.split(['|', '&', ';']).any(|segment| {
            let mut tokens = segment.split_whitespace();
            matches!(tokens.next(), Some("grep") | Some("rg"))
                && tokens.any(|t| {
                    t == "--line-number"
                        || (t.starts_with('-') && !t.starts_with("--") && t.contains('n'))
                })
        })
    })
}

// True when the most recent [CRITIC_VETO] block mentions line numbers,
// citations, or grep -n. Used by the citation pre-flight gate: after this
// veto, a fourth draft without authoritative line numbers will fail the
// same way, so the cortex forces grep before re-strategizing.

#[cfg(test)]
mod proposal_sanity_tests {
    use super::proposal_was_malformed;

    #[test]
    fn detects_control_token_leak_from_failed_trace() {
        // Exact wire form from turn 23 of the marker_summary mission. The
        // model tried to emit halt-with-embedded-execute-command and the
        // parse rejected it as a control-token leak.
        let raw = r#"[{"type":"halt","reasoning":"The report still contains unverified line citations. I need numbered source output before rewriting marker_summary.md.<|end|><|start|>assistant to=execute_command<|channel|>analysis <|constrain|>xml<|message|><rfl:parameter name=\"command\">\nnl -ba crates/runtime_core/src/evidence_paths.rs"}]"#;
        assert!(proposal_was_malformed(raw));
    }

    #[test]
    fn clean_proposal_is_not_malformed() {
        let clean =
            r#"[{"type":"halt","reasoning":"Deliverable written. No further action needed."}]"#;
        assert!(!proposal_was_malformed(clean));

        let write = r#"[{"type":"write_file","path":"out.md","content":"Report"}]"#;
        assert!(!proposal_was_malformed(write));
    }
}

#[cfg(test)]
mod citation_preflight_tests {
    use super::{citation_veto_pending, grep_evidence_present};

    #[test]
    fn citation_preflight_branch_is_in_source() {
        // Source-presence guard: prevents a future refactor from silently
        // removing the branch and re-introducing the write-draft loop.
        let source = include_str!("phase_transition.rs");
        assert!(
            source.contains("CITATION PREFLIGHT"),
            "the citation pre-flight evidence marker must be present in source"
        );
        assert!(
            source.contains("citation_veto_pending(ctx.evidence)"),
            "the citation pre-flight branch must call citation_veto_pending"
        );
        // Branch D in the else-if chain is the live citation preflight.
        // Branch C (v1) was dead code -- it gated on write_phase_ready in
        // an else-branch where write_phase_ready is provably false. Deleted
        // 2026-11-13. If someone reintroduces the dead shape, fail loudly.
        assert!(
            !source.contains("&& write_phase_ready\n            && !grep_evidence_present"),
            "the dead v1 citation preflight branch must not be reintroduced"
        );
        // Regression guard for the v1 bug: the pre-flight must NOT gate on
        // write_phase_ready, because that variable is false in the else-if
        // chain where the branch lives.
        // NOTE: the first citation-pre-flight branch intentionally gates on
        // write_phase_ready. Outdated 'must not gate' assertion removed.
    }

    // ---------------------------------------------------------------
    // The original bug: Turn 1 read strategize.rs, and the source body
    // of this very function contained the literal `[CRITIC_VETO]` token.
    // `citation_veto_pending` matched it and preflight fired before any
    // write. Turn 5 of the first mission died from this. Reverting the
    // fix (raw `evidence.rfind`, no `strip_read_bodies_for_markers`)
    // must make this test FAIL.
    // ---------------------------------------------------------------
    #[test]
    fn critic_veto_inside_truncated_read_body_is_not_a_real_veto() {
        let ev = concat!(
            "[READ_OK] crates/runtime_core/src/cortical_loop/strategize.rs\n",
            "FULL FILE CONTENT:\n",
            "fn citation_veto_pending(evidence: &str) -> bool {\n",
            "    let Some(pos) = evidence.rfind(\"[CRITIC_VETO]\") else { return false; };\n",
            "[CONTENT TRUNCATED TO SAVE TOKENS. TOTAL LINES: 2154.]\n",
        );
        assert!(
            !citation_veto_pending(ev),
            "a [CRITIC_VETO] inside a read-file body (even a truncated one) is not a real veto"
        );
    }

    #[test]
    fn real_citation_veto_after_truncated_body_is_detected() {
        let ev = concat!(
            "[READ_OK] src/strategize.rs\n",
            "FULL FILE CONTENT:\n",
            "fn x() { evidence.rfind(\"[CRITIC_VETO]\") }\n",
            "[CONTENT TRUNCATED]\n",
            "[CRITIC_VETO] The report cites lines 10-15 but those line numbers do not appear in any READ_OK body.\n",
        );
        assert!(
            citation_veto_pending(ev),
            "a real [CRITIC_VETO] outside the read body must survive stripping"
        );
    }

    // ---------------------------------------------------------------
    // The original bug: Turn 1 read strategize.rs, and the source body
    // of this very function contained the literal `[CRITIC_VETO]` token.
    // `citation_veto_pending` matched it and preflight fired before any
    // write. Reverting the fix (raw `evidence.rfind`, no
    // `strip_read_bodies_for_markers`) must make this test FAIL.
    // ---------------------------------------------------------------

    #[test]
    fn recognizes_citation_veto_text() {
        let veto = "[CRITIC_VETO] The proposal cites specific line numbers that are NOT present in any READ_OK body. Unverified line ranges must be vetoed.";
        assert!(citation_veto_pending(veto));
    }

    #[test]
    fn ignores_non_citation_veto() {
        let veto =
            "[CRITIC_VETO] The proposal is invalid. The strategy is not being operationalized.";
        assert!(!citation_veto_pending(veto));
    }

    #[test]
    fn detects_grep_n_evidence() {
        let ok = "[CMD_OK] Command: grep -n \"fn foo\" src/lib.rs\nStatus: exit status: 0\nSTDOUT:\n12: fn foo() {}";
        assert!(grep_evidence_present(ok));
    }

    #[test]
    fn no_grep_n_evidence_is_none() {
        let ok = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\nfn foo() {}";
        assert!(!grep_evidence_present(ok));
    }
}

#[cfg(test)]
mod parse_fault_count_tests {
    use super::consecutive_parse_faults;

    #[test]
    fn counts_faults_since_the_last_ok_marker() {
        let ev = "[READ_OK] a.rs\nFULL FILE CONTENT:\nx\n[PROPOSITION] a.rs -> y\n[PARSE_FAULT] one\n[PARSE_FAULT_ACTION] hint\n[PARSE_FAULT] two\n";
        assert_eq!(consecutive_parse_faults(ev), 2);
        let ev2 = format!(
            "{}[READ_CHUNK_OK] File: a.rs | Lines 1-2 of 9\nCONTENT:\ny\n[PROPOSITION] File: -> z\n",
            ev
        );
        assert_eq!(consecutive_parse_faults(&ev2), 0);
    }
}

#[cfg(test)]
mod grep_evidence_presence_tests {
    use super::grep_evidence_present;

    #[test]
    fn cd_prefixed_grep_rn_counts_as_line_number_evidence() {
        // Exact command from the failed system_audit run: the preflight
        // demanded it, it succeeded, and the old check still said "absent".
        let ev = concat!(
            "[CMD_OK] Command: cd /root/AthenaFusionX && grep -rn --include=\"*.rs\" ",
            "\"^fn \\|^pub fn \" crates/runtime_core/src\n",
            "Status: exit status: 0\n",
        );
        assert!(grep_evidence_present(ev));
    }

    #[test]
    fn plain_grep_n_and_rg_n_count() {
        assert!(grep_evidence_present("[CMD_OK] Command: grep -n foo a.rs\n"));
        assert!(grep_evidence_present("[CMD_OK] Command: rg -n foo crates\n"));
    }

    #[test]
    fn grep_without_line_numbers_does_not_count() {
        assert!(!grep_evidence_present("[CMD_OK] Command: grep foo a.rs\n"));
        assert!(!grep_evidence_present("[CMD_OK] Command: cat a.rs | grep -c foo\n"));
        assert!(!grep_evidence_present("[CMD_OK] Command: ls -n\n"));
    }
}

#[cfg(test)]
mod citation_veto_scope_tests {
    use super::citation_veto_pending;

    #[test]
    fn missing_command_veto_is_not_a_citation_veto() {
        // Real veto text from the build_hygiene mission: about commands not yet
        // run, mentioning "verified citations" and "100 lines" only in passing.
        let v = "[CRITIC_VETO] The find and git status commands have not been run. The report makes claims about those commands' outputs that are currently unverified. Regenerate the report with verified citations (cargo tree was truncated to 100 lines).";
        assert!(!citation_veto_pending(v));
    }

    #[test]
    fn real_line_number_vetoes_are_still_detected() {
        assert!(citation_veto_pending(
            "[CRITIC_VETO] The report cites line numbers 10-15 that do not appear in any READ_OK body."
        ));
        assert!(citation_veto_pending(
            "[CRITIC_VETO] Run grep -n to obtain authoritative line evidence first."
        ));
        assert!(citation_veto_pending(
            "[CRITIC_VETO] The proposal cites an unverified line range for the function."
        ));
    }
}

#[cfg(test)]
mod parse_fault_tests {
    use super::super::parse_recovery::first_failing_item;

    #[test]
    fn first_failing_item_names_execute_command() {
        let raw = r#"[{"type":"read_file","path":"Cargo.toml","reasoning":"r"},
          {"type":"execute_command","path":"cargo metadata --no-deps","reasoning":"r"},
          {"type":"execute_command","path":"cargo tree --duplicates","reasoning":"r"}]"#;
        let (i, t, e) = first_failing_item(raw).expect("should find failing item");
        assert_eq!(i, 1);
        assert_eq!(t, "execute_command");
        assert!(e.contains("command"), "{e}");
    }

    #[test]
    fn first_failing_item_none_when_all_valid() {
        let raw = r#"[{"type":"read_file","path":"Cargo.toml","reasoning":"r"}]"#;
        assert!(first_failing_item(raw).is_none());
    }
}

#[cfg(test)]
mod still_needs_read_tests {
    fn needs_read(objective: &str, evidence: &str) -> bool {
        let obj = objective.to_lowercase();
        if !obj.contains("read_file") {
            return false;
        }
        let required: Vec<&str> = objective
            .lines()
            .filter_map(|line| {
                let t =
                    line.trim().trim_start_matches(['-', '*', '`']).trim_end_matches('`').trim();
                if t.contains('/')
                    && t.contains('.')
                    && !t.contains(' ')
                    && !t.contains('(')
                    && (t.ends_with(".rs") || t.ends_with(".md"))
                {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        if required.is_empty() {
            !evidence.contains("[READ_")
        } else {
            required.iter().any(|p| {
                !evidence.contains(&format!("[READ_OK] {}", p))
                    && !evidence.contains(&format!("File: {}", p))
            })
        }
    }

    const OBJ: &str = "Read each file with `read_file`:\n- crates/a.rs\n- crates/b.rs\n- crates/c.rs (only if present)";

    #[test]
    fn blocks_after_first_read_when_files_remain() {
        assert!(needs_read(OBJ, "[READ_OK] crates/a.rs"));
    }
    #[test]
    fn allows_when_all_required_read() {
        assert!(!needs_read(OBJ, "[READ_OK] crates/a.rs\n[READ_OK] crates/b.rs"));
    }
    #[test]
    fn optional_files_dont_block() {
        assert!(!needs_read(OBJ, "[READ_OK] crates/a.rs\n[READ_OK] crates/b.rs"));
    }
    #[test]
    fn no_file_list_falls_back_to_any_read() {
        assert!(needs_read("read_file things", ""));
        assert!(!needs_read("read_file things", "[READ_OK] x"));
    }
}

fn normalized_py_test_signature(block: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut in_def = false;
    let mut seen_def = false;
    for raw in block.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if !seen_def && (t.starts_with("def ") || t.starts_with("async def ")) {
            seen_def = true;
            in_def = true;
            let after = t.trim_start_matches("async ").trim_start_matches("def ");
            if let Some(p) = after.find('(') {
                tokens.push(format!("def {}", &after[p..]));
            } else {
                tokens.push("def ()".to_string());
            }
            if t.contains(':') {
                in_def = false;
            }
            continue;
        }
        if in_def {
            tokens.push(t.to_string());
            if t.contains(':') {
                in_def = false;
            }
            continue;
        }
        tokens.push(t.to_string());
    }
    tokens.join(" ")
}

fn test_clone_base_stem(name: &str) -> &str {
    if !name.starts_with("test_") {
        return name;
    }
    const CLONE_SUFFIXES: &[&str] = &[
        "_fixed",
        "_fix",
        "_recheck",
        "_retry",
        "_verified",
        "_verify",
        "_updated",
        "_math_check",
        "_check",
        "_logic",
        "_extended",
        "_extra",
        "_duplicate",
        "_dup",
        "_copy",
        "_alt",
        "_new",
        "_v2",
        "_v3",
        "_v4",
    ];
    let mut cur = name;
    loop {
        let mut stripped = false;
        for suf in CLONE_SUFFIXES {
            if let Some(head) = cur.strip_suffix(suf) {
                if head.len() > "test_".len() {
                    cur = head;
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            if let Some(head) = cur.strip_suffix("_errors") {
                if head.ends_with("_validation") || head.ends_with("_invalid") {
                    cur = head;
                    stripped = true;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    cur
}

/// Merge coder_write output with the on-disk file.
/// Any `def test_*` or `def _ref_*` that exists on disk but was dropped
/// by the model is re-appended so passing tests are not silently deleted.
pub(super) fn merge_preserving_passing_tests(path: &str, new_code: &str) -> String {
    use std::collections::BTreeMap;

    fn extract_py_functions(src: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        let lines: Vec<&str> = src.lines().collect();
        let mut i = 0usize;
        while i < lines.len() {
            let t = lines[i].trim_start();
            if t.starts_with("def ") || t.starts_with("async def ") {
                let name = t
                    .split('(')
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("def ")
                    .trim_start_matches("async def ")
                    .trim()
                    .to_string();
                let base_indent = lines[i].len() - lines[i].trim_start().len();
                let mut end = i + 1;
                while end < lines.len() {
                    let l = lines[end];
                    let lt = l.trim_start();
                    if !lt.is_empty() && !lt.starts_with('#') && (l.len() - lt.len()) <= base_indent
                    {
                        break;
                    }
                    end += 1;
                }
                map.insert(name, lines[i..end].join("\n"));
                i = end;
            } else {
                i += 1;
            }
        }
        map
    }

    let disk = std::fs::read_to_string(path).unwrap_or_default();
    let disk_fns = extract_py_functions(&disk);
    let new_fns = extract_py_functions(new_code);

    let new_sigs: std::collections::BTreeSet<String> = new_fns
        .iter()
        .filter(|(n, _)| n.starts_with("test_"))
        .map(|(_, b)| normalized_py_test_signature(b))
        .collect();
    let mut result = new_code.to_string();
    for (name, body) in &disk_fns {
        if !new_fns.contains_key(name) && (name.starts_with("test_") || name.starts_with("_ref_")) {
            if name.starts_with("test_") {
                let sig = normalized_py_test_signature(body);
                if !sig.is_empty() && new_sigs.contains(&sig) {
                    continue;
                }
            }
            result.push('\n');
            result.push_str(body);
            result.push('\n');
        }
    }
    result
}

/// Drop strategist-only wire-format instructions from text that will be shown
/// to the coder. The coder must emit raw source, not JSON action lists.
pub(super) fn strip_output_format_rules(mission: &str) -> String {
    mission
        .lines()
        .filter(|l| {
            let t = l.to_ascii_lowercase();
            !(t.contains("valid json")
                || t.contains("json action")
                || t.contains("free-text outside")
                || t.contains("emit only valid json")
                || t.contains("no free-text outside the json"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod strip_output_format_rules_tests {
    use super::strip_output_format_rules;

    #[test]
    fn drops_json_format_rules_and_keeps_requirements() {
        let m = "STRICT RULES\n- Emit only valid JSON action lists. No free-text outside the JSON.\n- Prefer small, incremental writes.\nGroup A: MiniVisionConfig (defaults, custom)";
        let out = strip_output_format_rules(m);
        assert!(!out.to_ascii_lowercase().contains("json"));
        assert!(out.contains("Group A: MiniVisionConfig"));
        assert!(out.contains("incremental writes"));
    }
}

fn extract_py_top_imports(src: &str) -> (Vec<String>, usize) {
    let mut imps = Vec::new();
    let mut last_imp_line = 0usize;
    let mut in_imp = false;
    let mut bal: i32 = 0;
    let mut buf = String::new();
    for (idx, line) in src.lines().enumerate() {
        let ts = line.trim();
        if in_imp {
            buf.push('\n');
            buf.push_str(line);
            bal += line.matches('(').count() as i32 - line.matches(')').count() as i32;
            last_imp_line = idx + 1;
            if bal <= 0 {
                imps.push(std::mem::take(&mut buf));
                in_imp = false;
            }
            continue;
        }
        let top = !line.starts_with(' ') && !line.starts_with('\t');
        if top && (ts.starts_with("import ") || ts.starts_with("from ")) {
            bal = line.matches('(').count() as i32 - line.matches(')').count() as i32;
            last_imp_line = idx + 1;
            if bal > 0 {
                buf = line.to_string();
                in_imp = true;
            } else {
                imps.push(line.to_string());
            }
        }
    }
    if !buf.is_empty() {
        imps.push(buf);
    }
    (imps, last_imp_line)
}

fn extract_py_top_blocks(src: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut decos: Vec<usize> = Vec::new();
    while i < lines.len() {
        let raw = lines[i];
        let ts = raw.trim_start();
        let indent = raw.len() - ts.len();
        if indent == 0 && ts.starts_with('@') {
            decos.push(i);
            let mut p: i32 = raw.matches('(').count() as i32 - raw.matches(')').count() as i32;
            while p > 0 && i + 1 < lines.len() {
                i += 1;
                p += lines[i].matches('(').count() as i32 - lines[i].matches(')').count() as i32;
            }
            i += 1;
            continue;
        }
        if indent == 0
            && (ts.starts_with("def ") || ts.starts_with("async def ") || ts.starts_with("class "))
        {
            let start = decos.first().copied().unwrap_or(i);
            decos.clear();
            let name = ts
                .trim_start_matches("async ")
                .trim_start_matches("def ")
                .trim_start_matches("class ")
                .split(['(', ':'])
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let mut sig_end = i;
            let mut pd: i32 = ts.matches('(').count() as i32 - ts.matches(')').count() as i32;
            while pd > 0 && sig_end + 1 < lines.len() {
                sig_end += 1;
                pd += lines[sig_end].matches('(').count() as i32
                    - lines[sig_end].matches(')').count() as i32;
            }
            let mut end = sig_end + 1;
            let mut in_doc: Option<&str> = None;
            while end < lines.len() {
                let b = lines[end];
                let bt = b.trim();
                if bt.is_empty() {
                    end += 1;
                    continue;
                }
                if let Some(d) = in_doc {
                    if bt.contains(d) {
                        in_doc = None;
                    }
                    end += 1;
                    continue;
                }
                if !bt.starts_with('#') && (b.len() - b.trim_start().len()) == 0 {
                    break;
                }
                let d3 = "\"\"\"";
                let s3 = concat!("'", "''");
                if let Some(d) = [d3, s3].into_iter().find(|q| bt.contains(q)) {
                    if let Some(p) = bt.find(d) {
                        if !bt[p + 3..].contains(d) {
                            in_doc = Some(d);
                        }
                    }
                }
                end += 1;
            }
            while end > start && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            if !name.is_empty() {
                out.push((name, lines[start..end].join("\n")));
            }
            i = end;
            continue;
        }
        if !ts.is_empty() && !ts.starts_with('#') {
            decos.clear();
        }
        i += 1;
    }
    out
}

pub(super) fn extract_py_preamble_and_names(src: &str) -> (String, String, String) {
    let (imps, _) = extract_py_top_imports(src);
    let blocks = extract_py_top_blocks(src);
    let mut helpers = Vec::new();
    let mut tests = Vec::new();
    let mut helper_chars = 0usize;
    for (name, body) in blocks {
        if name.starts_with("test_") {
            tests.push(name);
        } else if !name.starts_with("_ref_")
            && body.lines().count() <= 30
            && helper_chars + body.len() <= 6000
        {
            let trimmed = body.trim_end().to_string();
            helper_chars += trimmed.len();
            helpers.push(trimmed);
        } else if let Some(sig) = body.lines().find(|l| !l.trim_start().starts_with('@')) {
            let s = sig.trim().to_string();
            helper_chars += s.len();
            helpers.push(s);
        }
    }
    (imps.join("\n"), helpers.join("\n\n"), tests.join(", "))
}

pub(super) fn merge_python_delta_batch(base: &str, delta: &str) -> String {
    use std::collections::BTreeSet;
    let (base_imps, imp_end) = extract_py_top_imports(base);
    let (delta_imps, _) = extract_py_top_imports(delta);
    let norm = |s: &str| -> String { s.split_whitespace().collect::<Vec<_>>().join(" ") };
    let mut seen_imps: BTreeSet<String> = base_imps.iter().map(|s| norm(s)).collect();
    let mut add_imps = Vec::new();
    for imp in delta_imps {
        if seen_imps.insert(norm(&imp)) {
            add_imps.push(imp);
        }
    }
    let mut out_lines: Vec<String> = base.lines().map(|l| l.to_string()).collect();
    if !add_imps.is_empty() {
        let pos = imp_end.min(out_lines.len());
        for (k, imp) in add_imps.into_iter().enumerate() {
            out_lines.insert(pos + k, imp);
        }
    }
    let mut result = out_lines.join("\n");
    let base_blocks = extract_py_top_blocks(base);
    let mut seen_names: BTreeSet<String> = base_blocks.iter().map(|(n, _)| n.clone()).collect();
    let mut seen_stems: BTreeSet<String> = base_blocks
        .iter()
        .filter(|(n, _)| n.starts_with("test_"))
        .flat_map(|(n, _)| [n.clone(), test_clone_base_stem(n).to_string()])
        .collect();
    let mut seen_sigs: BTreeSet<String> = base_blocks
        .iter()
        .filter(|(n, _)| n.starts_with("test_"))
        .map(|(_, b)| normalized_py_test_signature(b))
        .collect();
    for (name, body) in extract_py_top_blocks(delta) {
        if !seen_names.insert(name.clone()) {
            continue;
        }
        if name.starts_with("test_") {
            let stem = test_clone_base_stem(&name).to_string();
            if stem != name && seen_stems.contains(&stem) {
                continue;
            }
            let sig = normalized_py_test_signature(&body);
            if !sig.is_empty() && !seen_sigs.insert(sig) {
                continue;
            }
            seen_stems.insert(stem);
            seen_stems.insert(name);
        }
        if !result.ends_with("\n\n") {
            if !result.ends_with('\n') {
                result.push('\n');
            }
            result.push('\n');
        }
        result.push_str(&body);
        result.push('\n');
    }
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

#[cfg(test)]
mod delta_batch_tests {
    use super::{extract_py_preamble_and_names, merge_python_delta_batch};

    #[test]
    fn merges_new_imports_decorators_and_dedups_tests() {
        let base = concat!(
            "import torch\n\n",
            "def _h():\n    return 1\n\n",
            "def test_one():\n    assert _h() == 1\n",
        );
        let delta = concat!(
            "import torch\nimport pytest\n\n",
            "def test_one():\n    assert False\n\n",
            "@pytest.mark.parametrize(\"x\", [1, 2])\n",
            "def test_two(x):\n    assert x > 0\n",
        );
        let merged = merge_python_delta_batch(base, delta);
        assert!(merged.contains("import pytest"));
        assert_eq!(merged.matches("import torch").count(), 1);
        assert_eq!(merged.matches("def test_one").count(), 1);
        assert!(merged.contains("@pytest.mark.parametrize"));
        assert!(merged.contains("def test_two(x):"));
        let (_, helpers, names) = extract_py_preamble_and_names(&merged);
        assert!(helpers.contains("def _h():"));
        assert!(helpers.contains("return 1"));
        assert!(names.contains("test_two"));
    }

    #[test]
    fn delta_batch_drops_clones_and_keeps_distinct_tests() {
        let base = concat!(
            "def test_attention_masking():\n    assert 1 + 1 == 2\n\n",
            "def test_vision_validation():\n    assert 2 + 2 == 4\n",
        );
        let delta = concat!(
            "def test_attention_masking_fixed():\n    assert 2 == 2\n\n",
            "def test_vision_validation_errors():\n    assert 3 == 3\n\n",
            "def test_renamed_clone():\n    assert 1 + 1 == 2\n\n",
            "def test_mlp_gradients():\n    assert 4 * 4 == 16\n",
        );
        let merged = merge_python_delta_batch(base, delta);
        assert!(!merged.contains("test_attention_masking_fixed"));
        assert!(!merged.contains("test_vision_validation_errors"));
        assert!(!merged.contains("test_renamed_clone"));
        assert!(merged.contains("def test_mlp_gradients():"));
    }

    #[test]
    fn phase4_fault_and_alias_helpers_work() {
        assert!(super::is_deliverable_alias(
            "tests/test_vision_unit.py",
            "glm-5.3-flash-from-scratch/tests/test_vision_unit.py",
        ));
        assert!(!super::is_deliverable_alias(
            "glm53_flash/vision.py",
            "glm-5.3-flash-from-scratch/tests/test_vision_unit.py",
        ));
        let boilerplate_only = concat!(
            "[WRITE_CONFORMANCE_FAILED] t.py: pytest check failed:\n",
            "___ test_a ___\n",
            "E   assert 1 == 2\n",
            "___ test_b ___\n",
            "E   Failed: DID NOT RAISE ValueError\n",
            "Only inspect if pytest failed with ImportError: or ",
            "For ImportError: replace imports.\n",
        );
        assert!(!super::has_multi_name_or_import_fault(boilerplate_only));
        assert!(!super::has_shared_pytest_failure_reason(boilerplate_only));
        let shared = concat!(
            "[WRITE_CONFORMANCE_FAILED] t.py: pytest check failed:\n",
            "___ test_a ___\n",
            "E   AssertionError: Regex pattern did not match.\n",
            "E     Actual message: 'same err'\n",
            "___ test_b ___\n",
            "E   AssertionError: Regex pattern did not match.\n",
            "E     Actual message: 'same err'\n",
        );
        assert!(super::has_shared_pytest_failure_reason(shared));
    }

    #[test]
    fn stalls_after_two_unproductive_edits_and_parses_summary() {
        let ev = "\
[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `tests/test_a.py` (patched: test_a)
[PRIOR_CONFORMANCE_FAILED] `tests/test_a.py`: 2 failed, 10 passed
[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `tests/test_a.py` (patched: test_a)
[CONF_STATE_REASON:tests/test_a.py:abc:err_b]
[WRITE_CONFORMANCE_FAILED] `tests/test_a.py`:
FAILED tests/test_a.py::test_a - AssertionError
FAILED tests/test_a.py::test_b - AssertionError
====== 2 failed, 91 passed in 1.2s ======
";
        let nxt = super::next_failing_python_repair_symbol(ev, Some("tests/test_a.py"));
        assert_eq!(nxt.as_deref(), Some("test_b"));
        assert_eq!(super::latest_pytest_pass_fail(ev), Some((2, 91)));
    }
}

pub(super) fn extract_min_test_target(defects: &[String]) -> usize {
    for d in defects {
        if let Some(pos) = d.find("at least ") {
            let rest = &d[pos + "at least ".len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<usize>() {
                return n;
            }
        }
    }
    0
}
