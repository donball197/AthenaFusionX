//! Python AST/pytest conformance and stalled-symbol repair helpers for `preflight`.

use super::super::recovery_gates::strip_read_bodies_for_markers;
use super::super::*;
use crate::cortical::python_conformance::is_python_test_file;

pub(in crate::cortical_loop) async fn py_ast_check(code: &str) -> Result<(), String> {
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

pub(in crate::cortical_loop) fn should_use_pytest_last_failed(evidence: &str) -> bool {
    let clean = strip_read_bodies_for_markers(evidence);
    let episode = clean
        .rfind(crate::evidence_markers::tag::CONFORMANCE_PASSED)
        .map(|i| &clean[i..])
        .unwrap_or(&clean);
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

pub(in crate::cortical_loop) async fn run_delegated_python_test_check_with_lf(
    path: &str,
    use_lf: bool,
) -> Option<Result<String, String>> {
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
        let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.trim().is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&stderr);
        }
        return Some(Ok(combined));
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

pub(in crate::cortical_loop) fn has_direct_python_entrypoint(content: &str) -> bool {
    content.contains("__main__")
        || content.lines().any(|l| l.starts_with("assert "))
        || content.lines().any(|l| {
            !l.starts_with(' ')
                && !l.starts_with('\t')
                && l.trim_start().starts_with("test_")
                && l.contains('(')
        })
}

pub(in crate::cortical_loop) async fn run_direct_python_test_check(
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
    if combined.contains("AssertionError") && !combined.contains("AssertionError:") {
        const DIAG: &str = r##"
import ast, os, sys
p = sys.argv[1]
sys.path.insert(0, os.path.dirname(p))
src = open(p).read()
tree = ast.parse(src, filename=p)
class R(ast.NodeTransformer):
    def visit_Assert(self, n):
        if n.msg is None and isinstance(n.test, ast.Compare) and len(n.test.ops) == 1:
            L, op, C = n.test.left, n.test.ops[0], n.test.comparators[0]
            n.test = ast.Call(
                func=ast.Name(id="_af_chk", ctx=ast.Load()),
                args=[L, ast.Constant(op.__class__.__name__), C],
                keywords=[],
            )
        return n
def _af_chk(l, op, r):
    ops = {
        "Eq": l == r, "NotEq": l != r, "Lt": l < r, "LtE": l <= r,
        "Gt": l > r, "GtE": l >= r, "Is": l is r, "IsNot": l is not r,
        "In": l in r, "NotIn": l not in r,
    }
    if ops.get(op) is False:
        raise AssertionError(f"actual LHS={l!r} vs expected RHS={r!r} ({op})")
    return True
tree = R().visit(tree)
ast.fix_missing_locations(tree)
exec(compile(tree, p, "exec"), {"__name__": "__main__", "__file__": p, "_af_chk": _af_chk})
"##;
        let dfut = tokio::process::Command::new(&py_bin).arg("-c").arg(DIAG).arg(&abs_path).output();
        if let Ok(Ok(dout)) = tokio::time::timeout(std::time::Duration::from_secs(10), dfut).await
        {
            let derr = String::from_utf8_lossy(&dout.stderr);
            if !derr.trim().is_empty() && derr.contains("AssertionError:") {
                combined = derr.into_owned();
            }
        }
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

pub(in crate::cortical_loop) fn path_matches_python_target(
    fpath: &str,
    target_path: Option<&str>,
) -> bool {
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
        if t.starts_with(crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE)
            || t.starts_with(crate::evidence_markers::tag::CONF_STATE_PREFIX)
            || t.starts_with(crate::evidence_markers::tag::AST_TARGET_STALLED)
            || t.starts_with(crate::evidence_markers::tag::CONFORMANCE_EDIT_NOTE)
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

pub(in crate::cortical_loop) fn unread_source_ref_for_write(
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
    let tail = cleaned_ev
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .map(|p| &cleaned_ev[p..])
        .unwrap_or("");
    let end = [
        crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE,
        crate::evidence_markers::tag::CONF_STATE_PREFIX,
        crate::evidence_markers::tag::AST_TARGET_STALLED,
        crate::evidence_markers::tag::CONFORMANCE_EDIT_NOTE,
        "Fix failing tests directly via",
        "=========================== short test summary info",
    ]
    .iter()
    .filter_map(|m| tail.find(m))
    .min()
    .unwrap_or(tail.len());
    &tail[..end]
}

pub(in crate::cortical_loop) fn has_multi_name_or_import_fault(cleaned_ev: &str) -> bool {
    let body = pytest_failure_body(cleaned_ev);
    body.matches("E   NameError: name '").count() >= 2
        || body.contains("E   ImportError:")
        || body.contains("E   ModuleNotFoundError:")
        || body.contains("E   cannot import name ")
        || body.contains("ImportError while importing test module")
}

pub(in crate::cortical_loop) fn has_shared_pytest_failure_reason(cleaned_ev: &str) -> bool {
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

pub(in crate::cortical_loop) fn has_mostly_passing_episode(cleaned_ev: &str) -> bool {
    if latest_pytest_pass_fail(cleaned_ev)
        .is_some_and(|(failed, passed)| passed >= 10 && passed > failed)
    {
        return true;
    }
    let episode = cleaned_ev
        .rfind(crate::evidence_markers::tag::CONFORMANCE_PASSED)
        .map(|i| &cleaned_ev[i..])
        .unwrap_or(cleaned_ev);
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

pub(in crate::cortical_loop) fn latest_pytest_pass_fail(
    cleaned_ev: &str,
) -> Option<(usize, usize)> {
    let tail = cleaned_ev
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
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

#[derive(Default)]
struct StalledPythonState {
    stalled: std::collections::HashSet<String>,
    persistent_stalled: std::collections::HashSet<String>,
    unproductive_edits: std::collections::HashMap<String, usize>,
    pending_patched: Vec<String>,
    recent_mutated_fn: Option<String>,
    last_conf_reason: Option<String>,
}

impl StalledPythonState {
    fn clear_all(&mut self) {
        self.stalled.clear();
        self.persistent_stalled.clear();
        self.unproductive_edits.clear();
        self.pending_patched.clear();
        self.recent_mutated_fn = None;
    }

    fn mark_patched_fn(&mut self, fn_trim: &str) -> bool {
        if !is_valid_py_ident(fn_trim) {
            return false;
        }
        if !self.pending_patched.iter().any(|s| s == fn_trim) {
            self.pending_patched.push(fn_trim.to_string());
        }
        self.stalled.remove(fn_trim);
        !fn_trim.starts_with("test_")
    }

    fn clear_helper_stall(&mut self) {
        self.stalled.retain(|s| !s.starts_with("test_"));
        self.persistent_stalled.clear();
        self.unproductive_edits.clear();
    }

    fn target_matches(p: &str, target_path: Option<&str>) -> bool {
        target_path
            .is_none_or(|tp| path_matches_python_target(p, Some(tp)) || tp.trim() == p.trim())
    }

    fn process_line(&mut self, t: &str, target_path: Option<&str>) {
        if self.process_status_line(t, target_path) {
            return;
        }
        self.process_mutation_or_veto_line(t, target_path);
    }

    fn process_status_line(&mut self, t: &str, target_path: Option<&str>) -> bool {
        if t.starts_with(crate::evidence_markers::tag::CONFORMANCE_PROGRESS_STEP) {
            for fn_name in self.pending_patched.drain(..) {
                self.unproductive_edits.remove(&fn_name);
                self.stalled.remove(&fn_name);
                self.persistent_stalled.remove(&fn_name);
            }
            return true;
        }
        if t.starts_with(crate::evidence_markers::tag::CODER_RECOVERY)
            || t.starts_with(crate::evidence_markers::tag::CONFORMANCE_PASSED)
        {
            self.clear_all();
            return true;
        }
        if t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            || t.starts_with(crate::evidence_markers::tag::PRIOR_CONFORMANCE_FAILED)
        {
            for fn_name in self.pending_patched.drain(..) {
                if fn_name.starts_with("test_") {
                    let cnt = self.unproductive_edits.entry(fn_name.clone()).or_insert(0);
                    *cnt += 1;
                    if *cnt >= 2 {
                        self.persistent_stalled.insert(fn_name);
                    }
                }
            }
            return true;
        }
        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::CONF_STATE_REASON_PREFIX) {
            let trimmed = rest.trim_end_matches(']');
            let parts: Vec<&str> = trimmed.splitn(3, ':').collect();
            if parts.len() == 3 {
                let (p, _hash, reason) = (parts[0], parts[1], parts[2]);
                if Self::target_matches(p, target_path) && !reason.is_empty() {
                    if let Some(prev) = &self.last_conf_reason {
                        if prev != reason {
                            self.stalled.clear();
                        }
                    }
                    self.last_conf_reason = Some(reason.to_string());
                }
            }
            return true;
        }
        false
    }

    fn process_mutation_or_veto_line(&mut self, t: &str, target_path: Option<&str>) {
        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::CONFORMANCE_EDIT_NOTE) {
            let note_path = rest.split('`').nth(1).unwrap_or("").trim();
            if note_path.is_empty() || Self::target_matches(note_path, target_path) {
                if let Some(p_idx) = rest.find("(patched:") {
                    let after = &rest[p_idx + "(patched:".len()..];
                    let fn_list = after.split(')').next().unwrap_or("");
                    let mut cleared_helper = false;
                    for raw_fn in fn_list.split(',') {
                        if self.mark_patched_fn(raw_fn.trim().trim_matches('`')) {
                            cleared_helper = true;
                        }
                    }
                    if cleared_helper {
                        self.clear_helper_stall();
                    }
                    self.recent_mutated_fn = None;
                } else {
                    self.clear_all();
                }
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
            if let Some((p, fn_name)) = rest.trim().rsplit_once(':') {
                if Self::target_matches(p, target_path) {
                    let fn_trim = fn_name.split_whitespace().next().unwrap_or("").trim();
                    if self.mark_patched_fn(fn_trim) {
                        self.clear_helper_stall();
                    }
                    self.recent_mutated_fn = None;
                }
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::WRITE_OK) {
            let p = rest.split_whitespace().next().unwrap_or("").trim();
            if p.is_empty() || Self::target_matches(p, target_path) {
                self.clear_all();
            }
        } else if let Some(rest) = t
            .strip_prefix(crate::evidence_markers::tag::AST_TARGET_STALLED_PREFIX)
            .or_else(|| t.strip_prefix(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK))
        {
            if let Some((p, fn_name)) = rest.trim().rsplit_once(':') {
                if Self::target_matches(p, target_path) && is_valid_py_ident(fn_name.trim()) {
                    self.stalled.insert(fn_name.trim().to_string());
                }
            }
        } else if t.starts_with(crate::evidence_markers::tag::LOOP_VETO) {
            let mut search = t;
            while let Some(idx) = search.find("patch_function:") {
                let after = &search[idx + "patch_function:".len()..];
                let token = after.split([')', ' ', ',', ';']).next().unwrap_or("");
                if let Some((prefix, _hash)) = token.rsplit_once(':') {
                    if let Some((_p, fn_name)) = prefix.rsplit_once(':') {
                        if is_valid_py_ident(fn_name.trim()) {
                            self.stalled.insert(fn_name.trim().to_string());
                        }
                    }
                }
                search = after;
            }
        } else if let Some(rest) =
            t.strip_prefix(crate::evidence_markers::tag::PATCH_MUTATION_VERIFIED)
        {
            if let Some((_p, fn_name)) = rest.trim().rsplit_once(':') {
                let fn_trim = fn_name.split_whitespace().next().unwrap_or("").trim();
                if is_valid_py_ident(fn_trim) {
                    self.recent_mutated_fn = Some(fn_trim.to_string());
                }
            }
        } else if t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_REJECTED) {
            if let Some(fn_name) = self.recent_mutated_fn.take() {
                self.stalled.insert(fn_name);
            }
            if let Some(idx) = t.find("FAILED ") {
                let id = t[idx + "FAILED ".len()..].split_whitespace().next().unwrap_or("");
                let fn_name =
                    id.rsplit("::").next().unwrap_or(id).split('[').next().unwrap_or("").trim();
                if is_valid_py_ident(fn_name) {
                    self.stalled.insert(fn_name.to_string());
                }
            }
        }
    }
}

pub(crate) fn stalled_python_repair_symbols(
    evidence: &str,
    target_path: Option<&str>,
) -> std::collections::HashSet<String> {
    let clean = strip_read_bodies_for_markers(evidence);
    let mut state = StalledPythonState::default();
    for line in clean.lines() {
        state.process_line(line.trim(), target_path);
    }
    state.stalled.extend(state.persistent_stalled);
    state.stalled
}

pub(crate) fn unresolved_pytest_conformance_needs_inspection(evidence: &str) -> bool {
    let cleaned = strip_read_bodies_for_markers(evidence);
    let mut last_pytest_fail: Option<usize> = None;
    let mut last_progress: Option<usize> = None;
    for (i, line) in cleaned.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            && t.contains("pytest check failed:")
        {
            last_pytest_fail = Some(i);
        } else if t.starts_with(crate::evidence_markers::tag::READ_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_FUNCTION_OK)
            || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
            || t.starts_with(crate::evidence_markers::tag::SEARCH_MEMORY_OK)
            || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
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
        if t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            && t.contains("pytest check failed:")
        {
            last_pytest_fail = Some(i);
        } else if t.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || t.starts_with(crate::evidence_markers::tag::ATOMIC_PATCH_OK)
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

pub(in crate::cortical_loop) fn condense_pytest_output(raw: &str, max_bytes: usize) -> String {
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
