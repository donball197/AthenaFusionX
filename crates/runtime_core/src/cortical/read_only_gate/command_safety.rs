//! READ-ONLY mission enforcement helpers (pure, no `self`).
//!
//! An allowlist screen for shell commands. It narrows what a read-only
//! mission can run; it is NOT a sandbox (see the PodmanShield note).

use crate::agent_protocol::AgentAction;
use crate::cortical::capability::is_mutation;

const SAFE_COMMANDS: &[&str] = &[
    "grep", "egrep", "fgrep", "cat", "ls", "wc", "head", "tail", "find", "sort", "stat", "pwd",
    "echo", "test", "tr", "cut", "nl", "diff", "basename", "dirname", "realpath", "git",
    // Shell built-ins used to chain read-only recon in a single action:
    //   cd /repo && git status
    //   printf '===\n' && git status
    // `cd` changes only the shell's process cwd, not the repo. `printf`
    // writes to stdout (or to fd 0 as a formatting hint), not to the
    // filesystem. Neither can mutate a tracked file. `>` is still rejected
    // at the parser level, so `printf ... > file` remains refused.
    "cd", "printf", // sysinspect: read-only host inspection for runtime/baseline audits.
    "ps", "free", "ss", "netstat", "uptime", "nproc", "df", "du", "uname", "whoami", "id", "date",
    "lscpu", "vmstat", "pgrep", "which", "ulimit", "true", "false", "sed", "sqlite3", "cargo",
    "curl",
];
const SAFE_GIT: &[&str] = &[
    "log",
    "diff",
    "show",
    "status",
    "ls-files",
    "grep",
    "blame",
    "rev-parse",
    "rev-list",
    "describe",
    // `git branch` with no positional args lists branches (read-only).
    // `git branch <name>` would CREATE a branch, but the SAFE_GIT check
    // only gates the subcommand name; positional args that create/delete
    // branches must be rejected by the extended check below.
    "branch",
];
const BAD_FIND: &[&str] =
    &["-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf", "-fls"];

fn norm(tok: &str) -> String {
    tok.chars().filter(|c| !matches!(c, '"' | '\'' | '\\')).collect()
}

/// True only for pipelines of allowlisted read-only commands.
/// True only when a `sqlite3` invocation is a bounded read.
///
/// Accepts:
///   * dot-commands `.schema`, `.tables`, `.indexes`, `.databases`
///     (no -readonly required; these cannot mutate)
///   * SQL starting with SELECT / PRAGMA / WITH, gated by `-readonly` AND
///     free of write or side-effect keywords
///
/// Refuses:
///   * unknown flags
///   * dot commands outside the allow-list (`.shell`, `.read`, `.output`,
///     `.import`, `.recover`, `.backup`, etc. — all escape the DB-level
///     read-only flag)
///   * SQL containing any write/side-effect keyword
///   * empty payload (interactive session)
fn sqlite3_is_safe(args: &[String]) -> bool {
    if args.is_empty() {
        return false;
    }
    // Metadata-only invocations never touch a database file.
    if args.iter().all(|a| matches!(a.as_str(), "--version" | "-version" | "--help" | "-help")) {
        return true;
    }
    let mut db_idx: Option<usize> = None;
    let mut has_readonly = false;
    for (i, a) in args.iter().enumerate() {
        if a == "-readonly" || a == "--readonly" {
            has_readonly = true;
        } else if matches!(
            a.as_str(),
            "-header"
                | "-noheader"
                | "-column"
                | "-line"
                | "-list"
                | "-csv"
                | "-json"
                | "-table"
                | "-box"
                | "-markdown"
        ) {
            // Output-format flags only; they cannot write or run commands.
        } else if a.starts_with('-') {
            return false;
        } else if db_idx.is_none() {
            db_idx = Some(i);
        }
    }
    let Some(db_idx) = db_idx else {
        return false;
    };
    let db = &args[db_idx];
    if !(db.ends_with(".db") || db.ends_with(".sqlite") || db.ends_with(".sqlite3")) {
        return false;
    }
    let payload_parts: Vec<&str> = args[db_idx + 1..].iter().map(|s| s.as_str()).collect();
    if payload_parts.is_empty() {
        return false;
    }
    let payload = payload_parts.join(" ").to_lowercase();
    // Strip surrounding quotes. The shell parser preserves them in `args`,
    // so ".schema plan_runs" arrives with literal quotes and would fail
    // starts_with('.') unless we trim here.
    let payload = payload.trim().trim_matches(|c: char| c == '"' || c == '\'').trim();
    if payload.starts_with('.') {
        let cmd = payload.trim_start_matches('.').split_whitespace().next().unwrap_or("");
        return matches!(cmd, "schema" | "tables" | "indexes" | "databases");
    }
    if !has_readonly {
        return false;
    }
    const WRITE_WORDS: &[&str] = &[
        "insert", "update", "delete", "drop", "create", "alter", "attach", "detach", "vacuum",
        "reindex", "replace",
    ];
    const BAD_SUBSTR: &[&str] = &[
        "load_extension",
        "writable_schema",
        "pragma_",
        "writefile",
        "readfile",
        "edit(",
        "fts3_tokenizer",
        "zipfile",
    ];
    let has_word = |w: &str| {
        payload.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|tok| tok == w)
    };
    if WRITE_WORDS.iter().any(|w| has_word(w)) || BAD_SUBSTR.iter().any(|b| payload.contains(b)) {
        return false;
    }
    payload.starts_with("select ") || payload.starts_with("pragma ") || payload.starts_with("with ")
}

fn is_safe_pytest_invocation(first: &str, args: &[String]) -> bool {
    let is_pytest_bin = first == "pytest" || first.ends_with("/pytest");
    let is_python_bin = first == "python"
        || first == "python3"
        || first.ends_with("/python")
        || first.ends_with("/python3");

    let pytest_args = if is_pytest_bin {
        args
    } else if is_python_bin && args.len() >= 2 && args[0] == "-m" && args[1] == "pytest" {
        &args[2..]
    } else {
        return false;
    };

    !pytest_args.iter().any(|a| {
        a.contains("..")
            || a == "-c"
            || a.starts_with("-c=")
            || a == "-o"
            || a.starts_with("--override-ini")
            || a.starts_with("--basetemp")
            || a.starts_with("--confcutdir")
            || a.starts_with("--cache-clear")
    })
}

fn cargo_is_safe(args: &[String]) -> bool {
    let mut it = args.iter().filter(|a| !a.starts_with('+'));
    let Some(sub) = it.next() else { return false };
    if !matches!(sub.as_str(), "check" | "metadata" | "tree" | "test") {
        return false;
    }
    !args.iter().any(|a| {
        a == "--config"
            || a.starts_with("--config=")
            || a == "-Z"
            || a.starts_with("-Z")
            || a == "--target-dir"
            || a.starts_with("--target-dir=")
            || a == "--release-dir"
    })
}

fn curl_is_safe(args: &[String]) -> bool {
    let mut has_url = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg.starts_with("http://") || arg.starts_with("https://") {
            if has_url || arg.contains('@') {
                return false;
            }
            has_url = true;
            i += 1;
            continue;
        }
        if arg.contains("://") || arg.starts_with('@') {
            return false;
        }
        if arg == "-X" || arg == "--request" {
            let Some(method) = args.get(i + 1) else { return false };
            if !matches!(method.to_ascii_uppercase().as_str(), "GET" | "HEAD") {
                return false;
            }
            i += 2;
            continue;
        }
        if let Some(method) = arg.strip_prefix("--request=").or_else(|| arg.strip_prefix("-X")) {
            if !matches!(method.to_ascii_uppercase().as_str(), "GET" | "HEAD") {
                return false;
            }
            i += 1;
            continue;
        }
        if matches!(
            arg,
            "-m" | "--max-time"
                | "--connect-timeout"
                | "-w"
                | "--write-out"
                | "-A"
                | "--user-agent"
                | "-e"
                | "--referer"
        ) {
            let Some(val) = args.get(i + 1) else { return false };
            if val.is_empty()
                || val.starts_with('@')
                || val.starts_with('-')
                || val.contains("%output{")
            {
                return false;
            }
            i += 2;
            continue;
        }
        if ["--max-time=", "--connect-timeout=", "--write-out=", "--user-agent=", "--referer="]
            .iter()
            .any(|p| {
                arg.strip_prefix(p).is_some_and(|v| {
                    !v.is_empty() && !v.starts_with('@') && !v.contains("%output{")
                })
            })
        {
            i += 1;
            continue;
        }
        if let Some(flags) = arg.strip_prefix('-') {
            if !flags.is_empty()
                && !flags.starts_with('-')
                && flags.chars().all(|c| matches!(c, 'f' | 's' | 'S' | 'I'))
            {
                i += 1;
                continue;
            }
            return false;
        }
        if !has_url
            && (arg.starts_with("localhost:") || arg.starts_with("127.0.0.1:"))
            && !arg.contains('@')
        {
            has_url = true;
            i += 1;
            continue;
        }
        return false;
    }
    has_url
}

fn push_unquoted_segment_char(
    chars: &[char],
    i: &mut usize,
    cur: &mut String,
    segments: &mut Vec<String>,
    single: &mut bool,
    double: &mut bool,
) -> bool {
    let rest: String = chars[*i..].iter().take(11).collect();
    if rest.starts_with("2>&1") {
        *i += 4;
        return true;
    }
    if rest.starts_with("2>/dev/null") {
        *i += 11;
        return true;
    }
    match chars[*i] {
        '\'' => {
            *single = true;
            cur.push('\'');
        }
        '"' => {
            *double = true;
            cur.push('"');
        }
        '|' => {
            segments.push(std::mem::take(cur));
            if chars.get(*i + 1) == Some(&'|') {
                *i += 2;
                return true;
            }
        }
        '&' => {
            if chars.get(*i + 1) == Some(&'&') {
                segments.push(std::mem::take(cur));
                *i += 2;
                return true;
            }
            return false;
        }
        ';' => {
            if !cur.trim().is_empty() {
                segments.push(std::mem::take(cur));
            } else {
                cur.clear();
            }
        }
        '(' | ')' => cur.push(' '),
        '>' | '<' | '`' | '\n' | '\r' => return false,
        '$' if chars.get(*i + 1) == Some(&'(') => return false,
        other => cur.push(other),
    }
    *i += 1;
    true
}

fn split_safe_command_segments(cmd: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut segments: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut single, mut double) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if single {
            if c == '\'' {
                single = false;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '\\' {
            cur.push(c);
            if let Some(n) = chars.get(i + 1) {
                cur.push(*n);
            }
            i += 2;
            continue;
        }
        if double {
            if c == '"' {
                double = false;
            } else if c == '`' || (c == '$' && chars.get(i + 1) == Some(&'(')) {
                return None;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        if !push_unquoted_segment_char(
            &chars,
            &mut i,
            &mut cur,
            &mut segments,
            &mut single,
            &mut double,
        ) {
            return None;
        }
    }
    if single || double {
        return None;
    }
    if !(cur.trim().is_empty() && cmd.trim_end().ends_with(';')) {
        segments.push(cur);
    }
    (!segments.is_empty()).then_some(segments)
}

fn is_safe_git_command(args: &[String]) -> bool {
    let Some(sub) = args.first() else {
        return false;
    };
    if !SAFE_GIT.contains(&sub.as_str()) {
        return false;
    }
    if args.iter().any(|t| {
        t.starts_with("--output")
            || t.starts_with("--ext-diff")
            || t.starts_with("--open-files-in-pager")
            || t.starts_with("-O")
    }) {
        return false;
    }
    if sub.as_str() == "branch" {
        let mutarg = args.iter().skip(1).any(|t| {
            matches!(
                t.as_str(),
                "-d" | "-D"
                    | "-m"
                    | "-M"
                    | "-c"
                    | "-C"
                    | "-f"
                    | "--delete"
                    | "--move"
                    | "--copy"
                    | "--edit-description"
                    | "--set-upstream-to"
                    | "--unset-upstream"
            ) || (!t.starts_with('-') && t != "branch")
        });
        if mutarg {
            return false;
        }
    }
    true
}

fn is_safe_command_segment(seg: &str, cmd: &str) -> bool {
    let mut toks: Vec<String> = seg.split_whitespace().map(norm).collect();
    if toks.is_empty() {
        return false;
    }
    match toks.first().map(String::as_str) {
        Some("for") | Some("case") | Some("[") | Some("[[") => return true,
        Some("fi") | Some("done") | Some("esac") | Some("}") if toks.len() == 1 => return true,
        _ => {}
    }
    while matches!(
        toks.first().map(String::as_str),
        Some("if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{")
    ) {
        toks.remove(0);
    }
    if toks.is_empty() || matches!(toks[0].as_str(), "[" | "[[") {
        return true;
    }
    let Some(first) = toks.first() else {
        return false;
    };
    let args = &toks[1..];
    if is_safe_pytest_invocation(first.as_str(), args) {
        return true;
    }
    if !SAFE_COMMANDS.contains(&first.as_str()) {
        return false;
    }
    match first.as_str() {
        "sed" => sed_is_safe(args),
        "cargo" => cargo_is_safe(args),
        "curl" => curl_is_safe(args),
        "sqlite3" => !(cmd.contains('\n') || cmd.contains('\r') || !sqlite3_is_safe(args)),
        "find" => !args.iter().any(|t| BAD_FIND.contains(&t.as_str())),
        "sort" => !args.iter().any(|t| {
            t.starts_with("--output")
                || (t.starts_with('-') && !t.starts_with("--") && t.contains('o'))
        }),
        "git" => is_safe_git_command(args),
        "tail" => !args
            .iter()
            .any(|t| matches!(t.as_str(), "-f" | "-F" | "--follow") || t.starts_with("--follow=")),
        "ss" => !args.iter().any(|t| t == "-K" || t == "--kill"),
        "ulimit" => !args.iter().any(|t| t != "-a"),
        "date" => !args.iter().any(|t| {
            let s = t.as_str();
            s == "-s" || s.starts_with("--set") || !(s.starts_with('-') || s.starts_with('+'))
        }),
        _ => true,
    }
}

pub(crate) fn is_read_only_safe_command(cmd: &str) -> bool {
    let Some(segments) = split_safe_command_segments(cmd) else {
        return false;
    };
    segments.iter().all(|seg| is_safe_command_segment(seg, cmd))
}

/// True when `action` must be refused under a READ-ONLY contract.
pub(crate) fn violates_read_only(action: &AgentAction) -> bool {
    match action {
        AgentAction::ExecuteCommand { command, .. } => !is_read_only_safe_command(command),
        // `run_tests` is allowed under READ-ONLY: tests are observation,
        // not mutation. The gate screens the underlying shell command.
        AgentAction::RunTests { .. } => false,
        other => is_mutation(other),
    }
}


/// `sed` is allowed only as a pure line-range print: sed -n 'N p' or
/// sed -n 'A,Bp' [files]. Anything else (w, e, r, s///e, -i, -ni, -f, -s)
/// can write files or run commands.
fn sed_is_safe(args: &[String]) -> bool {
    if args.len() < 2 || args[0] != "-n" {
        return false;
    }
    let Some(body) = args[1].strip_suffix('p') else {
        return false;
    };
    let addr_ok = |s: &str| s == "$" || (!s.is_empty() && s.chars().all(|c| c.is_ascii_digit()));
    let mut parts = body.split(',');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    if parts.next().is_some() || !addr_ok(first) {
        return false;
    }
    if let Some(sec) = second {
        if !addr_ok(sec) {
            return false;
        }
    }
    args[2..].iter().all(|a| !a.starts_with('-'))
}

/// A non-.rs write to a path the contract itself requires is the audit
/// deliverable, not a read-only violation.
pub(crate) fn is_required_report_write(
    action: &AgentAction,
    required: &[crate::completion_engine::ArtifactSpec],
) -> bool {
    let path = match action {
        AgentAction::WriteFile { path, .. } => path,
        AgentAction::SynthesizeReport { output_path, .. } => output_path,
        _ => return false,
    };
    let p = path.trim();
    !p.ends_with(".rs")
        && required.iter().any(|a| crate::evidence_paths::paths_equivalent(&a.path, p))
}
