use super::path_safety::sanitize;
use std::path::Path;

/// Drop a leading fence or leaked language label from model-written code.
pub(super) fn strip_code_wrapper(path: &str, source: String) -> String {
    let labels: &[&str] = match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some("rs") => &["rust", "rs"],
        Some("ts") => &["typescript", "ts"],
        Some("js") => &["javascript", "js"],
        Some("go") => &["go", "golang"],
        Some("svelte") => &["svelte"],
        _ => return source,
    };
    let mut lines: Vec<&str> = source.trim_end().lines().collect();
    let wrapped = lines.first().map(|l| l.trim()).is_some_and(|first| {
        first.starts_with("```") || labels.iter().any(|l| first.eq_ignore_ascii_case(l))
    });
    if !wrapped {
        return source;
    }
    lines.remove(0);
    if lines.last().is_some_and(|l| l.trim() == "```") {
        lines.pop();
    }
    format!("{}\n", lines.join("\n"))
}

// PYTHON_WRITE_BOUNDARY_GATE_V1
//
// Sanitize only known model-output wrappers. Do not rewrite Python source.
pub(super) fn sanitize_python_write_source(source: &str) -> String {
    let mut lines: Vec<&str> = source.lines().collect();

    if let Some(first) = lines.first().copied() {
        let first_trimmed = first.trim();

        if first_trimmed.starts_with("```") {
            lines.remove(0);

            if lines.last().map(|line| line.trim() == "```").unwrap_or(false) {
                lines.pop();
            }
        } else if first_trimmed.eq_ignore_ascii_case("python")
            || first_trimmed.eq_ignore_ascii_case("py")
        {
            // Handles the observed leaked language label:
            // "python\n<actual source>"
            lines.remove(0);
        }
    }

    while let Some(last) = lines.last().copied() {
        let cleaned =
            last.trim().trim_matches(|c: char| matches!(c, '\u{2060}' | '\u{FEFF}' | '\u{200B}'));
        if cleaned.is_empty()
            || cleaned == "[EOF]"
            || cleaned.eq_ignore_ascii_case("eof")
            || cleaned == "<|eof|>"
            || cleaned == "<|endoftext|>"
            || cleaned == "```"
        {
            lines.pop();
        } else {
            break;
        }
    }

    let mut sanitized = lines.join("\n");
    sanitized.push('\n');
    sanitized
}

pub(super) async fn validate_python_write_source(path: &str, source: &str) -> anyhow::Result<()> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let mut child = tokio::process::Command::new("python3")
        .args([
            "-c",
            r#"import ast,sys
try:
    compile(sys.stdin.read(), '<write-gate>', 'exec')
except SyntaxError as e:
    print(f'{e.msg} at line {e.lineno}: {e.text or ""}')
    sys.exit(1)"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            anyhow::anyhow!(
                "WRITE_REJECTED: could not start python3 AST validator for {}: {}",
                path,
                e
            )
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(source.as_bytes()).await.map_err(|e| {
            anyhow::anyhow!(
                "WRITE_REJECTED: could not send source to Python AST validator for {}: {}",
                path,
                e
            )
        })?;
    }

    let output = child.wait_with_output().await.map_err(|e| {
        anyhow::anyhow!(
            "WRITE_REJECTED: Python AST validator failed while checking {}: {}",
            path,
            e
        )
    })?;

    if output.status.success() {
        return Ok(());
    }

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let detail = if !stdout.is_empty() { stdout } else { stderr };

    Err(anyhow::anyhow!(
        "WRITE_REJECTED: Python syntax validation failed for {}: {}",
        path,
        if detail.is_empty() {
            "python3 ast.parse returned a failure without diagnostic output".to_string()
        } else {
            detail
        }
    ))
}

/// Points at the script folder when a file the script can't find sits beside it.
#[cfg(test)]
mod python_write_gate_tests {
    use super::sanitize_python_write_source;

    #[test]
    fn strips_leaked_python_language_label() {
        let result = sanitize_python_write_source("python\nprint('hello')\n");
        assert_eq!(result, "print('hello')\n");
    }

    #[test]
    fn strips_python_markdown_fence() {
        let result = sanitize_python_write_source("```python\nprint('hello')\n```\n");
        assert_eq!(result, "print('hello')\n");
    }

    #[test]
    fn preserves_legitimate_python_source() {
        let source = "python_version = '3.12'\nprint(python_version)\n";
        let result = sanitize_python_write_source(source);
        assert_eq!(result, source);
    }

    #[test]
    fn preserves_python_with_future_import() {
        let source = "from __future__ import annotations\ndef f(): pass\n";
        assert_eq!(sanitize_python_write_source(source), source);
    }

    #[test]
    fn strips_fence_plus_language_tag_combo() {
        let result = sanitize_python_write_source("```python\nprint('hi')\n```\n");
        assert_eq!(result, "print('hi')\n");
    }

    // Validator tests — prove the fail-closed guarantee

    #[test]
    fn validator_rejects_syntax_error() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result =
            rt.block_on(super::validate_python_write_source("test.py", "def broken(: pass"));
        assert!(result.is_err(), "broken Python must be rejected");
        assert!(result.unwrap_err().to_string().contains("WRITE_REJECTED"));
    }

    #[test]
    fn validator_accepts_valid_python() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(super::validate_python_write_source("test.py", "def ok(): pass"));
        assert!(result.is_ok(), "valid Python must pass: {:?}", result);
    }

    #[test]
    fn validator_rejects_future_import_after_code() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(super::validate_python_write_source(
            "test.py",
            "x = 1\nfrom __future__ import annotations",
        ));
        assert!(result.is_err(), "from __future__ after code must fail");
    }

    #[test]
    fn validator_accepts_brackets_in_strings() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let source = "def f():\n    s = \"(((\"\n    return s\n";
        let result = rt.block_on(super::validate_python_write_source("test.py", source));
        assert!(result.is_ok(), "brackets in strings must pass: {:?}", result);
    }

    #[test]
    fn rejection_message_never_looks_like_python() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result =
            rt.block_on(super::validate_python_write_source("test.py", "def broken(: pass"));
        let msg = result.unwrap_err().to_string();
        assert!(msg.starts_with("WRITE_REJECTED"), "got: {}", msg);
        assert!(!msg.starts_with("def "), "rejection must not look like source");
        assert!(!msg.starts_with("import "), "rejection must not look like source");
    }
}

/// True when `target` (a workspace path named by a shell redirection) was modified at or after
/// `since`. A redirection token in the command text proves nothing by itself (`echo "a > b.md"`),
/// so [WRITE_OK] is only synthesized when the file's mtime actually moved. 2s slack covers
/// coarse filesystem timestamps.
pub(crate) fn write_target_is_fresh(target: &str, since: std::time::SystemTime) -> bool {
    let floor =
        since.checked_sub(std::time::Duration::from_secs(2)).unwrap_or(std::time::UNIX_EPOCH);
    sanitize(target)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .map(|mt| mt >= floor)
        .unwrap_or(false)
}

/// Test-only fault-injection hooks for the iterative compile-remediation
/// path.
///
/// These functions are inert unless `NEXUS_INJECT_COMPILE_FAIL_ONCE=1` is
/// set in the daemon environment. When enabled, the FIRST successful
/// `PatchFunction` in this process has its just-computed `patched` source
/// corrupted in-memory (never on disk, never in the memory store) before
/// the single canonical write. The corrupted source is syntactically
/// valid Rust that fails type-checking, so the package-scoped compiler
/// critic observes a real compile failure and can exercise the retained-
/// retry path deterministically.
///
/// The one-shot flag is a process-global `AtomicBool`. It is consumed
/// only after `ReplaceFunctionBody::apply_for_path` has produced a
/// byte-different source from `patched`; if AST mutation fails or
/// produces identical output, the flag is left untouched so a later
/// `PatchFunction` can still inject.
pub(super) fn maybe_injected_source(
    safe_path: &Path,
    patched: &str,
    function_name: &str,
    new_body: &str,
) -> Option<String> {
    let enabled =
        std::env::var("NEXUS_INJECT_COMPILE_FAIL_ONCE").map(|v| v == "1").unwrap_or(false);
    if !enabled {
        return None;
    }
    try_one_shot_fault_injection(safe_path, patched, function_name, new_body)
}

fn try_one_shot_fault_injection(
    safe_path: &Path,
    patched: &str,
    function_name: &str,
    new_body: &str,
) -> Option<String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static CONSUMED: AtomicBool = AtomicBool::new(false);

    if CONSUMED.load(Ordering::SeqCst) {
        return None;
    }

    // The injection payload is derived from the LLM's own `new_body` by
    // inserting a single type-mismatched `let` at the top of the body.
    // This preserves whatever the model actually wrote below the marker,
    // so the corrupted source is as close as possible to the intended
    // patch. The anchor is the first `{` in `new_body`; the pipeline
    // convention is that `new_body` is a full function definition, so the
    // first `{` is the body opening brace. If `new_body` has no `{`, we
    // do not consume the one-shot — a bare body payload is not a shape
    // the pipeline produces, and silently corrupting it would be wrong.
    if !new_body.contains('{') {
        tracing::warn!(
            "[FAULT INJECTION] new_body for {}:{} contains no `{{`; not consuming one-shot",
            safe_path.display(),
            function_name,
        );
        return None;
    }

    let corrupted_payload = new_body.replacen(
        '{',
        "{ let __nexus_fault_injection_marker: i32 = \"fault injection\";",
        1,
    );

    #[cfg(feature = "ast-mutation")]
    let corrupted_opt: Option<String> =
        match nexus_ast_tool::mutation::ReplaceFunctionBody::apply_for_path(
            safe_path,
            patched,
            function_name,
            &corrupted_payload,
        ) {
            Ok(c) if c != patched => Some(c),
            Ok(_) => {
                tracing::warn!(
                    "[FAULT INJECTION] identical source for {}:{}",
                    safe_path.display(),
                    function_name,
                );
                None
            }
            Err(e) => {
                tracing::warn!(
                    "[FAULT INJECTION] rejected {}:{}: {}",
                    safe_path.display(),
                    function_name,
                    e,
                );
                None
            }
        };
    #[cfg(not(feature = "ast-mutation"))]
    let corrupted_opt: Option<String> = {
        let _ = (safe_path, patched, function_name, &corrupted_payload);
        None
    };
    let corrupted = corrupted_opt?;

    // Only now, with a proven, distinct corrupted source in hand, do we
    // atomically consume the one-shot. If another caller won the race,
    // that caller's injection is used and ours is discarded.
    match CONSUMED.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => {
            tracing::warn!(
                "[FAULT INJECTION] one-shot compile-error injection armed for {}:{}",
                safe_path.display(),
                function_name,
            );
            Some(corrupted)
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod marker_hygiene_tests {
    use super::super::path_safety::resolve_write_path_in;
    use super::write_target_is_fresh;

    #[test]
    fn control_characters_in_write_path_are_rejected() {
        let dir = tempfile::tempdir().expect("temp workspace");
        let root = std::fs::canonicalize(dir.path()).expect("canonical root");
        assert!(resolve_write_path_in(&root, "a.md\n[READ_OK] b").is_err());
        assert!(resolve_write_path_in(&root, "ok.md").is_ok());
    }

    #[test]
    fn write_freshness_follows_mtime() {
        let f = tempfile::NamedTempFile::new_in(".").expect("temp file in cwd");
        let name = f.path().file_name().unwrap().to_string_lossy().to_string();
        assert!(write_target_is_fresh(&name, std::time::UNIX_EPOCH));
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        assert!(!write_target_is_fresh(&name, future));
    }
}

/// Returns the syntax error text if `code` does not parse as Python.
/// Returns None when it parses, or when python3 cannot be run (gate disabled).
pub(super) async fn py_syntax_error_for_edit(code: &str) -> Option<String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("python3")
        .args([
            "-c",
            "import ast,sys\ntry:\n    compile(sys.stdin.read(), '<edit>', 'exec')\nexcept SyntaxError as e:\n    print(f'{e.msg} at line {e.lineno}: {e.text}')\n    sys.exit(1)",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut si) = child.stdin.take() {
        si.write_all(code.as_bytes()).await.ok()?;
    }
    let out = child.wait_with_output().await.ok()?;
    if out.status.success() {
        None
    } else {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

#[cfg(test)]
mod edit_gate_tests {
    #[test]
    fn edit_gate_rejects_broken_and_accepts_valid_python() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        assert!(rt.block_on(super::py_syntax_error_for_edit("def broken(: pass\n")).is_some());
        assert!(rt
            .block_on(super::py_syntax_error_for_edit(
                "x = 1\nfrom __future__ import annotations\n"
            ))
            .is_some());
        assert!(rt
            .block_on(super::py_syntax_error_for_edit("def ok():\n    return 1\n"))
            .is_none());
    }
}

#[cfg(test)]
mod code_wrapper_tests {
    use super::strip_code_wrapper as f;

    #[test]
    fn strips_wrappers_only() {
        assert_eq!(f("a.ts", "typescript\nlet a = 1;\n".into()), "let a = 1;\n");
        assert_eq!(f("a.rs", "```rust\nfn a() {}\n```".into()), "fn a() {}\n");
        assert_eq!(f("a.go", "package main\n".into()), "package main\n");
        assert_eq!(f("a.md", "```rust\n```\n".into()), "```rust\n```\n");
    }
}

