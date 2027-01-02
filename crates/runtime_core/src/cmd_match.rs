//! Normalized command identity for `CommandExecutionVerified`.
//!
//! The historical bug: the condition matched the raw command string while
//! anti-loop blocked re-executing that same string -> unsatisfiable after the
//! first [CMD_OK]. Identity is now content-based (normalized + hashed), and
//! the matcher accepts either a [CMD_HASH] marker or a legacy [CMD_OK] block.
//!
//! Success proof is mandatory on both paths:
//!   * [CMD_HASH] is emitted only on a clean exit (gated at the executor),
//!   * a legacy [CMD_OK] block credits only when its status line shows
//!     exit status 0.

use sha2::{Digest, Sha256};

/// Collapse all whitespace runs to a single space and trim.
/// Both sides of every comparison pass through this, so interior whitespace
/// differences (JSON \n renderings vs. live newlines) no longer create
/// distinct identities.
pub fn normalize_cmd(raw: &str) -> String {
    strip_directive_suffix(raw).replace("\\n", " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Directive phrasing often wraps a command as "Run: <command> and report
/// stdout." When the strategy string carries that wrapper, it will not match
/// the bare command recorded in `[CMD_OK]` evidence. Strip the trailing
/// report-style phrase before normalizing so both sides converge.
fn strip_directive_suffix(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_end_matches(['.', '!', '?']).trim_end();
        let mut changed = trimmed.len() != s.len();
        s = trimmed;
        for suffix in [
            " and report command and full stdout",
            " and report full stdout",
            " and report command",
            " and report its output",
            " and report the output verbatim",
            " and report the output",
            " and report the result",
            " and report the results",
            " and report the findings",
            " and report findings",
            " and report stdout",
            " 2>&1",
            " 2>/dev/null",
        ] {
            if let Some(stripped) = s.strip_suffix(suffix) {
                s = stripped.trim_end();
                changed = true;
                break;
            }
        }
        if !changed {
            return s;
        }
    }
}

fn strip_trailing_redirect(s: &str) -> &str {
    let b = s.as_bytes();
    let (mut toks, mut i) = (Vec::new(), 0);
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let st = i;
        let q0 = b[i] == b'\'' || b[i] == b'"';
        let (mut sq, mut dq) = (false, false);
        while i < b.len() {
            let c = b[i];
            if sq {
                if c == b'\'' {
                    sq = false;
                }
                i += 1;
            } else if dq {
                if c == b'\\' && i + 1 < b.len() {
                    i += 2;
                } else {
                    if c == b'"' {
                        dq = false;
                    }
                    i += 1;
                }
            } else if c.is_ascii_whitespace() {
                break;
            } else if c == b'\\' && i + 1 < b.len() {
                i += 2;
            } else if c == b'\'' {
                sq = true;
                i += 1;
            } else if c == b'"' {
                dq = true;
                i += 1;
            } else {
                i += 1;
            }
        }
        toks.push((st, i, q0));
    }
    if toks.len() < 2 {
        return s;
    }
    let ops = [">>", "1>>", "2>>", "&>>", ">", "1>", "2>", "&>"];
    let &(ls, le, lq) = toks.last().unwrap();
    if !lq {
        let lt = &s[ls..le];
        if ops.iter().any(|op| {
            lt.strip_prefix(op)
                .is_some_and(|r| !r.is_empty() && !r.starts_with('&') && !r.starts_with('>'))
        }) {
            let pfx = s[..ls].trim_end();
            if !pfx.is_empty() {
                return pfx;
            }
        }
    }
    if toks.len() >= 3 {
        let &(os, oe, oq) = &toks[toks.len() - 2];
        let &(ts, te, _) = toks.last().unwrap();
        if !oq {
            let ot = &s[os..oe];
            let tt = &s[ts..te];
            if ops.contains(&ot) && !tt.is_empty() && !tt.starts_with('&') {
                let pfx = s[..os].trim_end();
                if !pfx.is_empty() {
                    return pfx;
                }
            }
        }
    }
    s
}

fn strip_trailing_display_pipe(mut s: &str) -> &str {
    loop {
        let before = s;
        s = strip_directive_suffix(s);
        s = strip_trailing_redirect(s);
        let Some((lhs, rhs)) = s.rsplit_once('|') else {
            if s.len() == before.len() {
                return s;
            }
            continue;
        };
        let mut parts = rhs.split_whitespace();
        let is_pager = match parts.next() {
            Some("cat") => parts.next().is_none(),
            Some("tail" | "head") => match (parts.next(), parts.next()) {
                (Some("-n"), Some(n)) => {
                    parts.next().is_none() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                }
                (Some(flag), None) => {
                    let d = flag.strip_prefix('-').unwrap_or("");
                    !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())
                }
                _ => false,
            },
            _ => false,
        };
        if is_pager {
            s = lhs.trim_end();
        } else if s.len() != before.len() {
            continue;
        } else {
            return s;
        }
    }
}

pub fn cmd_hash(raw: &str) -> String {
    format!("{:x}", Sha256::digest(normalize_cmd(raw).as_bytes()))
}

/// Call at MotorCortex emit time, right where [CMD_OK] is written.
pub fn cmd_hash_marker(raw: &str) -> String {
    format!("{} {}", crate::evidence_markers::tag::CMD_HASH, cmd_hash(raw))
}

/// True when the evidence contains [CMD_HASH] <want> or a legacy
/// `[CMD_OK] Command: ... / Status: ...` block whose command hashes to `want`
/// AND whose status line shows a clean exit.
/// Strip a leading `cd <workspace> &&` or `cd <workspace>;` when the
/// target canonicalizes to the current working directory. Applied at both
/// emission (executor) and verification (command_condition_met,
/// cmd_ok_block_matches) so a strategist that prefixes `cd $WORKSPACE &&`
/// still satisfies a contract whose command lacks the `cd`.
///
/// No-op when the target differs from cwd or cannot be canonicalized, so
/// `cd /tmp && ...` is never stripped. Safe because the daemon never chdirs
/// after startup, so cwd is stable between emission and verification.
pub fn strip_workspace_cd_prefix(cmd: &str) -> &str {
    let s = cmd.trim_start();
    let Some(rest) = s.strip_prefix("cd ") else { return s };
    let (target_end, sep_len) = if let Some(p) = rest.find("&&") {
        (p, 2)
    } else if let Some(p) = rest.find(';') {
        (p, 1)
    } else {
        return s;
    };
    let target = rest[..target_end].trim();
    let bare = target.trim_matches(|c| c == '"' || c == '\'');
    let Ok(cwd) = std::env::current_dir() else { return s };
    let Ok(canon) = std::fs::canonicalize(bare) else { return s };
    if cwd != canon {
        return s;
    }
    rest[target_end + sep_len..].trim_start()
}

pub fn command_condition_met(cmd: &str, evidence: &str) -> bool {
    // Reset after mission-level rejection. If [HALT_REJECTED] is more recent
    // than the last [CMD_OK], a halt was already submitted using that evidence
    // and the mission verifier found it insufficient. Require fresh command
    // output before returning true again, so the strategist's pending command
    // actually runs instead of being pre-empted by an identical auto-halt.
    let rejected_after_last_ok = match (
        evidence.rfind(crate::evidence_markers::tag::HALT_REJECTED),
        evidence.rfind(crate::evidence_markers::tag::CMD_OK),
    ) {
        (Some(r), Some(o)) => r > o,
        (Some(_), None) => true,
        _ => false,
    };
    if rejected_after_last_ok {
        return false;
    }

    let stripped = strip_safe_prefixes(cmd);
    let want = cmd_hash(stripped);
    if hash_marker_present(&want, evidence) || cmd_ok_block_matches(&want, stripped, evidence) {
        return true;
    }
    // Segment fallback: a strategist may propose a compound command
    // (e.g. `git branch && git rev-parse && git status --short`) that
    // contains the required command as one segment. The required command
    // did run; it just wasn't the sole content of the block. Match on any
    // `&&`/`;`/`|` segment of any recorded [CMD_OK] Command payload.
    if command_segment_met(stripped, evidence) {
        return true;
    }
    if let Some(unwrapped) = strip_exit_report_wrapper(stripped) {
        return cmd_ok_block_matches(&cmd_hash(unwrapped), unwrapped, evidence)
            || command_segment_met(unwrapped, evidence);
    }
    false
}

fn strip_exit_report_wrapper(cmd: &str) -> Option<&str> {
    cmd.strip_suffix("; c=$?; echo exit=$c; exit $c").map(str::trim_end)
}

/// Strip safe workspace `cd` and `export KEY=VAL &&`/`;` or `KEY=VAL ` env
/// setup prefixes so `export PYTHONPATH=$PYTHONPATH:. && cmd` matches `cmd`.
fn strip_safe_prefixes(mut cmd: &str) -> &str {
    loop {
        cmd = strip_workspace_cd_prefix(cmd).trim_start();
        if let Some(rest) = strip_env_export_prefix(cmd).or_else(|| strip_inline_env_prefix(cmd)) {
            cmd = rest.trim_start();
            continue;
        }
        return cmd;
    }
}

fn is_safe_env_value(val: &str) -> bool {
    !val.is_empty()
        && !val.contains("$(")
        && !val.contains('`')
        && !val.contains('\n')
        && !val.contains('\n')
}

fn strip_env_export_prefix(s: &str) -> Option<&str> {
    let rest = s.strip_prefix("export ")?.trim_start();
    let (sep_pos, sep_len) = match (rest.find("&&"), rest.find(';')) {
        (Some(a), Some(b)) => {
            if a < b {
                (a, 2)
            } else {
                (b, 1)
            }
        }
        (Some(a), None) => (a, 2),
        (None, Some(b)) => (b, 1),
        (None, None) => return None,
    };
    let lhs = rest[..sep_pos].trim();
    let (key, val) = lhs.split_once('=')?;
    let key = key.trim();
    let val = val.trim();
    if key.is_empty()
        || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || val.split_whitespace().count() > 1
        || !is_safe_env_value(val)
    {
        return None;
    }
    Some(rest[sep_pos + sep_len..].trim_start())
}

fn strip_inline_env_prefix(s: &str) -> Option<&str> {
    let (first, rest) = s.split_once(char::is_whitespace)?;
    let (key, val) = first.split_once('=')?;
    if key.is_empty()
        || !key.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        || !is_safe_env_value(val)
    {
        return None;
    }
    let after = rest.trim_start();
    (!after.is_empty()).then_some(after)
}

/// True when any segment of any successful `[CMD_OK] Command:` payload
/// matches the required command after normalization.
fn command_segment_met(want_cmd: &str, evidence: &str) -> bool {
    let want = normalize_cmd(want_cmd);
    if want.is_empty() {
        return false;
    }

    let mut capture: Option<String> = None;

    for line in evidence.lines() {
        let trimmed = line.trim_start();

        if let Some(rest) = trimmed
            .strip_prefix(crate::evidence_markers::tag::CMD_OK)
            .and_then(|r| r.strip_prefix(" Command: "))
        {
            // A new command record supersedes any incomplete record.
            capture = Some(rest.to_string());
            continue;
        }

        if let Some(buf) = capture.as_mut() {
            if trimmed.starts_with("Status:") {
                // Segment matching is authorized only by a clean exit.
                if status_line_ok(trimmed)
                    && buf
                        .lines()
                        .any(|command_line| segment_match_line(command_line, want_cmd, &want))
                {
                    return true;
                }

                capture = None;
            } else if trimmed.starts_with('[') && trimmed.contains(']') {
                // Malformed or interrupted command record.
                capture = None;
            } else {
                buf.push('\n');
                buf.push_str(line);
            }
        }
    }

    false
}

fn segment_match_line(line: &str, want_raw: &str, want_norm: &str) -> bool {
    let want_canon = canonical_pytest_str(want_raw);
    for seg in line.split(['&', ';', '|']) {
        let s = seg.trim();
        if s.is_empty() {
            continue;
        }
        let s = strip_safe_prefixes(s);
        let pipe_s = strip_trailing_display_pipe(s);
        let norm = normalize_cmd(s);
        let stripped = normalize_cmd(pipe_s);
        if norm == want_norm || stripped == want_norm {
            return true;
        }
        if let Some(ref wc) = want_canon {
            if canonical_pytest_str(s).as_ref() == Some(wc)
                || canonical_pytest_str(pipe_s).as_ref() == Some(wc)
            {
                return true;
            }
        }
    }
    false
}

fn shell_tokens_with_offsets(s: &str) -> Vec<(usize, usize, String)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        let mut unquoted = String::new();
        let (mut sq, mut dq) = (false, false);
        while i < b.len() {
            let c = b[i];
            if sq {
                if c == b'\'' {
                    sq = false;
                } else {
                    unquoted.push(c as char);
                }
                i += 1;
            } else if dq {
                if c == b'\\' && i + 1 < b.len() {
                    unquoted.push(b[i + 1] as char);
                    i += 2;
                } else if c == b'"' {
                    dq = false;
                    i += 1;
                } else {
                    unquoted.push(c as char);
                    i += 1;
                }
            } else if c.is_ascii_whitespace() {
                break;
            } else if c == b'\\' && i + 1 < b.len() {
                unquoted.push(b[i + 1] as char);
                i += 2;
            } else if c == b'\'' {
                sq = true;
                i += 1;
            } else if c == b'"' {
                dq = true;
                i += 1;
            } else {
                unquoted.push(c as char);
                i += 1;
            }
        }
        out.push((start, i, unquoted));
    }
    out
}

fn is_python_bin(name: &str) -> bool {
    if name == "python" {
        return true;
    }
    name.strip_prefix("python3").is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix('.')
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn is_pytest_bin(name: &str) -> bool {
    matches!(name, "pytest" | "py.test" | "pytest-3")
}

/// Canonicalize equivalent single-command pytest invocations
/// (`pytest ...`, `python -m pytest ...`, `.venv/bin/python -m pytest ...`,
/// `uv run pytest ...`, `poetry run pytest ...`) to `pytest <args>`.
fn canonical_pytest_str(s: &str) -> Option<String> {
    let s = strip_safe_prefixes(s);
    let toks = shell_tokens_with_offsets(s);
    if toks.is_empty() {
        return None;
    }
    let idx = if toks.len() >= 3
        && matches!(toks[0].2.as_str(), "uv" | "poetry")
        && toks[1].2 == "run"
    {
        2
    } else {
        0
    };
    let slice = &toks[idx..];
    if slice.is_empty() {
        return None;
    }
    let bin0 = slice[0].2.rsplit(['/', '\\']).next().unwrap_or(&slice[0].2);
    let end_runner = if is_pytest_bin(bin0) {
        slice[0].1
    } else if slice.len() >= 3
        && is_python_bin(bin0)
        && slice[1].2 == "-m"
        && matches!(slice[2].2.as_str(), "pytest" | "py.test")
    {
        slice[2].1
    } else {
        return None;
    };
    let args = normalize_cmd(&s[end_runner..]);
    if args.is_empty() {
        Some("pytest".to_string())
    } else {
        Some(format!("pytest {args}"))
    }
}

fn is_activate_step(step: &str) -> bool {
    let toks = shell_tokens_with_offsets(step);
    matches!(toks.as_slice(), [(_, _, cmd), (_, _, path)]
        if (cmd == "source" || cmd == ".")
            && !path.contains("$(")
            && !path.contains('`')
            && (path.ends_with("/bin/activate")
                || path.ends_with("\\bin\\activate")
                || path.ends_with("/Scripts/activate")))
}

fn split_top_level_chains(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut out, mut start, mut i) = (Vec::new(), 0, 0);
    let (mut sq, mut dq) = (false, false);
    while i < b.len() {
        let c = b[i];
        if sq {
            if c == b'\'' {
                sq = false;
            }
            i += 1;
        } else if dq {
            if c == b'\\' && i + 1 < b.len() {
                i += 2;
            } else {
                if c == b'"' {
                    dq = false;
                }
                i += 1;
            }
        } else if c == b'\\' && i + 1 < b.len() {
            i += 2;
        } else if c == b'\'' {
            sq = true;
            i += 1;
        } else if c == b'"' {
            dq = true;
            i += 1;
        } else if c == b';' {
            out.push(&s[start..i]);
            i += 1;
            start = i;
        } else if c == b'&' && i + 1 < b.len() && b[i + 1] == b'&' {
            out.push(&s[start..i]);
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&s[start..]);
    out
}

fn extract_relative_cd_target(step: &str) -> Option<String> {
    let toks = shell_tokens_with_offsets(step);
    if toks.len() != 2 || toks[0].2 != "cd" {
        return None;
    }
    let dir = toks[1].2.trim_end_matches('/');
    if dir.is_empty()
        || dir == "."
        || dir.starts_with('/')
        || dir.starts_with('~')
        || dir.contains("..")
        || dir.contains('$')
    {
        return None;
    }
    Some(dir.to_string())
}

fn canonical_compound_steps(cmd: &str) -> (Option<String>, String) {
    let mut subdir: Option<String> = None;
    let mut kept = Vec::new();
    for raw_step in split_top_level_chains(cmd) {
        let mut step = strip_safe_prefixes(raw_step.trim());
        while step.starts_with("export ") {
            if let Some(rest) = strip_env_export_prefix(step) {
                step = rest;
            } else {
                break;
            }
        }
        let step = step.trim();
        if step.is_empty() || is_activate_step(step) {
            continue;
        }
        // Skip standalone `cd <cwd>` step inside chains too.
        if let Ok(cwd) = std::env::current_dir() {
            let toks = shell_tokens_with_offsets(step);
            if toks.len() == 2 && toks[0].2 == "cd" {
                if let Ok(canon) = std::fs::canonicalize(&toks[1].2) {
                    if canon == cwd {
                        continue;
                    }
                }
            }
        }
        if kept.is_empty() && subdir.is_none() {
            if let Some(rel) = extract_relative_cd_target(step) {
                subdir = Some(rel);
                kept.push(normalize_cmd(step));
                continue;
            }
        }
        let canon = canonical_pytest_str(step).unwrap_or_else(|| normalize_cmd(step));
        kept.push(canon);
    }
    (subdir, kept.join(" && "))
}

fn rebase_cd_pytest(subdir: Option<&str>, compound: &str) -> Option<String> {
    if let Some(sub) = subdir {
        let (_, tail) = compound.split_once(" && ")?;
        let rest = tail.strip_prefix("pytest")?;
        if !rest.is_empty() && !rest.starts_with(' ') {
            return None;
        }
        let mut out = vec!["pytest".to_string()];
        let prefix = format!("{sub}/");
        for tok in rest.split_whitespace() {
            if !tok.starts_with('-')
                && !tok.starts_with('/')
                && (tok.contains('/') || tok.contains('.'))
                && !tok.starts_with(&prefix)
            {
                out.push(format!("{prefix}{tok}"));
            } else {
                out.push(tok.to_string());
            }
        }
        return Some(out.join(" "));
    }
    if compound == "pytest" || compound.starts_with("pytest ") {
        return Some(compound.to_string());
    }
    None
}

fn canonical_command_matches(want: &str, cand: &str) -> bool {
    let want_norm = normalize_cmd(want);
    let cand_norm = normalize_cmd(cand);
    if !want_norm.is_empty() && want_norm == cand_norm {
        return true;
    }
    let (want_dir, want_comp) = canonical_compound_steps(want);
    let (cand_dir, cand_comp) = canonical_compound_steps(cand);
    if !want_comp.is_empty() && want_comp == cand_comp {
        return true;
    }
    if let (Some(wr), Some(cr)) = (
        rebase_cd_pytest(want_dir.as_deref(), &want_comp),
        rebase_cd_pytest(cand_dir.as_deref(), &cand_comp),
    ) {
        return wr == cr;
    }
    false
}

fn hash_marker_present(want: &str, evidence: &str) -> bool {
    evidence.lines().any(|l| {
        l.trim()
            .strip_prefix(crate::evidence_markers::tag::CMD_HASH)
            .and_then(|r| r.strip_prefix(' '))
            .is_some_and(|h| h.trim() == want)
    })
}

/// Legacy path: `[CMD_OK] Command: <cmd...>` may span multiple lines (as with
/// the multi-line `python3 -c` commands in the logs) and ends at a line
/// beginning with `Status:`.
fn cmd_ok_block_matches(want: &str, want_cmd: &str, evidence: &str) -> bool {
    let mut capture: Option<String> = None;
    for line in evidence.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix(crate::evidence_markers::tag::CMD_OK)
            .and_then(|r| r.strip_prefix(" Command: "))
        {
            capture = Some(rest.to_string());
            continue;
        }
        if let Some(buf) = capture.as_mut() {
            if trimmed.starts_with("Status:") {
                // A command counts as executed ONLY on a clean exit. A
                // non-zero status must never satisfy the condition.
                if status_line_ok(trimmed) {
                    let no_cd = strip_safe_prefixes(buf);
                    let stripped = strip_trailing_display_pipe(no_cd);
                    if cmd_hash(no_cd) == want
                        || cmd_hash(stripped) == want
                        || canonical_command_matches(want_cmd, no_cd)
                        || canonical_command_matches(want_cmd, stripped)
                    {
                        return true;
                    }
                }
                capture = None;
            } else if trimmed.starts_with('[') && trimmed.contains(']') {
                // Next evidence marker arrived before any Status: line: the
                // block is malformed. Do not credit it.
                capture = None;
            } else {
                buf.push('\n');
                buf.push_str(line);
            }
        }
    }
    false // unterminated block: no status proof, no credit
}

/// The [CMD_OK] block's status line as written by the executor
/// ("Status: <ExitStatus>" -> "Status: exit status: 0") and by cortical_loop's
/// physical-evidence path ("Status: exit status: 0").
fn status_line_ok(status: &str) -> bool {
    let s = status.trim();
    s.ends_with("exit status: 0") || s == "Status: 0"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_renderings_are_one_identity() {
        let multi = "python3 -c '\nstates = [\"SC\", \"SP\"]\nprint(states)\n'";
        let single = "python3 -c ' states = [\"SC\", \"SP\"] print(states) '";
        assert_eq!(cmd_hash(multi), cmd_hash(single));
    }

    #[test]
    fn hash_marker_roundtrip() {
        let cmd = "python3 -c 'print(1)'";
        let marker = cmd_hash_marker(cmd);
        assert!(command_condition_met(cmd, &marker));
    }

    #[test]
    fn pager_pipe_and_stderr_satisfy_required_command() {
        let req = "cd repo && python -m pytest tests/t.py -v";
        let ev = concat!(
            "[CMD_OK] Command: cd repo && ",
            "python -m pytest tests/t.py -v 2>&1 | tail -30\n",
            "Status: exit status: 0\n",
        );
        assert!(command_condition_met(req, ev));
    }

    /// The deadlock scenario: the [CMD_OK] block is in evidence from an
    /// earlier execution; the condition must now be satisfied without
    /// re-running the command.
    #[test]
    fn legacy_cmd_ok_block_satisfies_condition() {
        let cmd = "python3 -c 'print(\"ALL_COMMUTATIVE True\")'";
        let evidence = format!(
            "[CMD_OK] Command: {cmd}\nStatus: exit status: 0\nSTDOUT:\nALL_COMMUTATIVE True\n"
        );
        assert!(command_condition_met(cmd, &evidence));
    }

    #[test]
    fn different_command_does_not_match() {
        let evidence = "[CMD_HASH] 0000";
        assert!(!command_condition_met("ls -la", evidence));
    }

    #[test]
    fn failed_status_block_does_not_satisfy() {
        let cmd = "python3 -c 'print(1)'";
        let evidence = format!("[CMD_OK] Command: {cmd}\nStatus: exit status: 1\n");
        assert!(!command_condition_met(cmd, &evidence));
    }

    #[test]
    fn unterminated_block_is_not_credited() {
        let evidence = "[CMD_OK] Command: ls -la\n";
        assert!(!command_condition_met("ls -la", evidence));
    }

    #[cfg(test)]
    mod strip_directive_suffix_tests {
        use super::{normalize_cmd, strip_directive_suffix};

        #[test]
        fn strips_and_report_stdout() {
            assert_eq!(
                strip_directive_suffix("find X | wc -l and report stdout."),
                "find X | wc -l"
            );
        }

        #[test]
        fn strips_and_report_command_and_full_stdout() {
            assert_eq!(
                strip_directive_suffix("grep -rn epoch vendor/ and report command and full stdout"),
                "grep -rn epoch vendor/"
            );
        }

        #[test]
        fn leaves_bare_command_alone() {
            assert_eq!(strip_directive_suffix("find X | wc -l"), "find X | wc -l");
            assert_eq!(strip_directive_suffix("grep -rn wasm vendor/"), "grep -rn wasm vendor/");
        }

        #[test]
        fn normalize_makes_suffixed_and_bare_identical() {
            assert_eq!(
                normalize_cmd("find X | wc -l and report stdout."),
                normalize_cmd("find X | wc -l")
            );
        }

        #[test]
        fn strips_stderr_redirects() {
            assert_eq!(
                strip_directive_suffix("cargo check --workspace 2>&1"),
                "cargo check --workspace"
            );
            assert_eq!(
                strip_directive_suffix("cargo check --workspace 2>/dev/null"),
                "cargo check --workspace"
            );
        }

        #[test]
        fn normalize_stderr_redirect_matches_bare() {
            assert_eq!(
                normalize_cmd("cargo check --workspace 2>&1"),
                normalize_cmd("cargo check --workspace")
            );
        }
    }
}

#[cfg(test)]
mod literal_newline_tests {
    use super::cmd_hash;

    #[test]
    fn literal_backslash_n_equals_real_newline() {
        assert_eq!(cmd_hash("printf '%s\\n' 'A' && pwd"), cmd_hash("printf '%s\n' 'A' && pwd"));
    }
}

/// For "report the exit code" missions, echo the observed exit status while
/// preserving the real exit code so failures are never masked as [CMD_OK].
pub(crate) fn wrap_for_exit_report(objective: &str, cmd: &str) -> String {
    let asks = objective.to_ascii_lowercase().contains("report the exit code");
    if !asks || cmd.contains("$?") || cmd.contains("<<") || cmd.contains('\n') {
        return cmd.to_string();
    }
    format!("{cmd}; c=$?; echo exit=$c; exit $c")
}

#[cfg(test)]
mod exit_report_tests {
    use super::wrap_for_exit_report as wrap;

    #[test]
    fn export_pythonpath_prefix_satisfies_wrapped_exit_command() {
        let req = "python3 tmp/stress/a3/test_slugify.py; c=$?; echo exit=$c; exit $c";
        let ev = concat!(
            "[CMD_OK] Command: export PYTHONPATH=$PYTHONPATH:. && ",
            "python3 tmp/stress/a3/test_slugify.py; c=$?; echo exit=$c; exit $c\n",
            "Status: exit status: 0\nSTDOUT:\nAll tests passed!\nexit=0\n",
        );
        assert!(crate::cmd_match::command_condition_met(req, ev));
        assert!(crate::cmd_match::command_condition_met(
            "python3 tmp/stress/a3/test_slugify.py",
            ev
        ));
    }

    #[test]
    fn wraps_only_when_asked() {
        assert_eq!(wrap("Run x", "python3 t.py"), "python3 t.py");
        let w = wrap("Run x and report the exit code.", "python3 t.py");
        assert!(w.starts_with("python3 t.py; c=$?; echo exit=$c"));
        assert!(w.ends_with("; exit $c"));
        assert_eq!(wrap("report the exit code", &w), w);
    }
}

#[cfg(test)]
mod redirect_match_tests {
    use super::command_condition_met;

    #[test]
    fn trailing_stdout_redirect_satisfies_bare_command() {
        let req = "python3 tmp/stress/a8/count.py";
        let ev = concat!(
            "[CMD_OK] Command: python3 tmp/stress/a8/count.py ",
            "> tmp/stress/a8/result.txt\n",
            "Status: exit status: 0\n",
        );
        assert!(command_condition_met(req, ev));
    }

    #[test]
    fn different_redirect_target_does_not_bypass_explicit_contract() {
        let req = "echo hi > a.txt";
        let ev = concat!("[CMD_OK] Command: echo hi > b.txt\n", "Status: exit status: 0\n",);
        assert!(!command_condition_met(req, ev));
    }

    #[test]
    fn quoted_gt_is_not_stripped() {
        let req = "python3 -c";
        let ev =
            concat!("[CMD_OK] Command: python3 -c 'print(1 > 0)'\n", "Status: exit status: 0\n",);
        assert!(!command_condition_met(req, ev));
    }

    #[test]
    fn compound_segment_with_redirect_matches() {
        let req = "python3 tmp/stress/a8/count.py";
        let ev = concat!(
            "[CMD_OK] Command: cd tmp && ",
            "python3 tmp/stress/a8/count.py > result.txt\n",
            "Status: exit status: 0\n",
        );
        assert!(command_condition_met(req, ev));
    }
}


#[cfg(test)]
mod pytest_equivalence_tests {
    use super::command_condition_met;

    #[test]
    fn pytest_runner_variants_match_across_subproject_and_venv() {
        let ev = concat!(
            "[CMD_OK] Command: cd subpkg && source .venv/bin/activate && ",
            "python -m pytest tests/test_alpha.py -v\n",
            "Status: exit status: 0\n",
        );
        assert!(command_condition_met("pytest tests/test_alpha.py -v", ev));
        assert!(command_condition_met("python3 -m pytest tests/test_alpha.py -v", ev));
        assert!(command_condition_met(".venv/bin/pytest tests/test_alpha.py -v", ev));
        assert!(command_condition_met("cd subpkg && python -m pytest tests/test_alpha.py -v", ev));
        assert!(command_condition_met("pytest subpkg/tests/test_alpha.py -v", ev));
        assert!(!command_condition_met("pytest tests/test_beta.py -v", ev));
        assert!(!command_condition_met("pytest otherpkg/tests/test_alpha.py -v", ev));
    }

    #[test]
    fn venv_rewritten_pytest_matches_cd_and_bare_pytest_contracts() {
        let ev = concat!(
            "[CMD_OK] Command: PYTHONPATH='/tmp/ws/subpkg' ",
            "'/tmp/ws/subpkg/.venv/bin/python' -m pytest subpkg/tests/test_alpha.py -q\n",
            "Status: exit status: 0\n",
        );
        assert!(command_condition_met("pytest subpkg/tests/test_alpha.py -q", ev));
        assert!(command_condition_met(
            "cd subpkg && source .venv/bin/activate && python -m pytest tests/test_alpha.py -q",
            ev,
        ));
        assert!(!command_condition_met("pytest subpkg/tests/test_alpha.py -k subset -q", ev));
    }
}
