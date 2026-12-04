#!/usr/bin/env python3
import shutil, subprocess, sys, time

EX = "crates/runtime_core/src/executor.rs"
EE = "crates/runtime_core/src/epistemic_engine.rs"

ex = open(EX).read()
if "py_syntax_error_for_edit" in ex:
    print("already patched"); sys.exit(0)

OLD = r'''                new_lines.extend(after);

                tokio::fs::write(&safe_path, new_lines.join("\n")).await?;'''
NEW = r'''                new_lines.extend(after);

                let new_content = new_lines.join("\n");
                if safe_path.extension().and_then(|e| e.to_str()) == Some("py")
                    && py_syntax_error_for_edit(&content).await.is_none()
                {
                    if let Some(err) = py_syntax_error_for_edit(&new_content).await {
                        let lo = start_idx.saturating_sub(2);
                        let hi = std::cmp::min(end_idx_actual + 3, lines.len());
                        let ctx: Vec<String> = (lo..hi)
                            .map(|i| format!("{:>5}| {}", i + 1, lines[i]))
                            .collect();
                        return Ok(format!(
                            "[REPLACE_LINES_REJECTED] {} lines {}-{} NOT applied (file unchanged): result would not parse as Python: {}\nCurrent file lines {}-{} (exact; any earlier edit shifts numbers):\n{}",
                            path, start_line, end_line, err, lo + 1, hi, ctx.join("\n")
                        ));
                    }
                }
                tokio::fs::write(&safe_path, new_content).await?;'''
n = ex.count(OLD)
if n != 1:
    print("executor anchor matched " + str(n) + " (need 1); nothing written"); sys.exit(1)
ex = ex.replace(OLD, NEW, 1)

ex += r'''

/// Returns the syntax error text if `code` does not parse as Python.
/// Returns None when it parses, or when python3 cannot be run (gate disabled).
async fn py_syntax_error_for_edit(code: &str) -> Option<String> {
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
'''

bak = EX + ".bak." + str(int(time.time()))
shutil.copy(EX, bak)
open(EX, "w").write(ex)

# optional prompt tweak: prefer diff_patch for surgical edits
ee = open(EE).read()
phrase = "emit replace_lines or diff_patch for that exact path"
ee_bak = None
if ee.count(phrase) == 2:
    ee_bak = EE + ".bak." + str(int(time.time()))
    shutil.copy(EE, ee_bak)
    open(EE, "w").write(ee.replace(phrase, "emit diff_patch (preferred: line numbers go stale after any edit) or replace_lines for that exact path"))
    print("prompt tweak applied")
else:
    print("prompt tweak skipped (phrase count " + str(ee.count(phrase)) + ")")

print("running cargo check")
if subprocess.run("cargo +nightly check -p nexus_runtime_core".split()).returncode != 0:
    shutil.copy(bak, EX)
    if ee_bak: shutil.copy(ee_bak, EE)
    print("check FAILED; reverted"); sys.exit(2)
print("check OK")
