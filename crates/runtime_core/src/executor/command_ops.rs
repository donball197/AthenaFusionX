use super::RoboticExecutor;
use anyhow::{anyhow, Result};

fn cwd_hint(stderr: &str) -> Option<String> {
    let missing = stderr
        .split("FileNotFoundError: [Errno 2] No such file or directory: '")
        .nth(1)?
        .split('\'')
        .next()?;
    if std::path::Path::new(missing).is_absolute() {
        return None;
    }
    let script = stderr
        .lines()
        .filter_map(|l| l.trim().strip_prefix("File \""))
        .find_map(|l| l.split('"').next())?;
    let script = std::path::Path::new(script);
    let dir = script.parent()?;
    if !dir.join(missing).is_file() {
        return None;
    }
    let name = script.file_name()?.to_str()?;
    Some(format!(
        "CWD HINT: `{missing}` is next to `{name}`. Run from that folder: cd {} && python3 {name} (redirect paths are then relative to it)",
        dir.display()
    ))
}

fn resolve_venv_pytest_command(command: &str) -> String {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.contains(".venv/")
        || trimmed.contains("PYTHONPATH=")
        || trimmed.contains("&&")
        || trimmed.contains(';')
        || trimmed.contains('|')
    {
        return command.to_string();
    }
    let rest = if let Some(r) = trimmed.strip_prefix("pytest ") {
        r
    } else if let Some(r) = trimmed.strip_prefix("python3 -m pytest ") {
        r
    } else if let Some(r) = trimmed.strip_prefix("python -m pytest ") {
        r
    } else {
        return command.to_string();
    };
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(_) => return command.to_string(),
    };
    for raw_tok in rest.split_whitespace() {
        let tok = raw_tok.trim_matches(|c: char| matches!(c, '\'' | '"' | '`'));
        if !tok.ends_with(".py") {
            continue;
        }
        let cand = std::path::Path::new(tok);
        let abs = if cand.is_absolute() { cand.to_path_buf() } else { cwd.join(cand) };
        let mut cur = abs.parent();
        for _ in 0..4 {
            let Some(dir) = cur else { break };
            let venv_py = dir.join(".venv/bin/python");
            if venv_py.is_file() {
                let d_s = dir.to_string_lossy().replace('\'', "'\\''");
                let p_s = venv_py.to_string_lossy().replace('\'', "'\\''");
                return format!("PYTHONPATH='{}' '{}' -m pytest {}", d_s, p_s, rest);
            }
            cur = dir.parent();
        }
    }
    command.to_string()
}

#[cfg(test)]
mod venv_pytest_tests {
    use super::resolve_venv_pytest_command;

    #[test]
    fn rewrites_bare_pytest_when_target_subproject_has_venv() {
        let dir = tempfile::TempDir::new().unwrap();
        let ws = dir.path();
        let venv_py = ws.join("subproj/.venv/bin/python");
        std::fs::create_dir_all(venv_py.parent().unwrap()).unwrap();
        std::fs::write(&venv_py, "").unwrap();
        let test_file = ws.join("subproj/tests/test_a.py");
        std::fs::create_dir_all(test_file.parent().unwrap()).unwrap();
        std::fs::write(&test_file, "def test_ok(): assert True\n").unwrap();

        let cmd = format!("pytest -q {}", test_file.display());
        let resolved = resolve_venv_pytest_command(&cmd);
        assert!(resolved.contains("-m pytest -q"), "{resolved}");
        assert!(resolved.contains(".venv/bin/python"), "{resolved}");
        assert!(resolved.contains("PYTHONPATH="), "{resolved}");
    }

    #[test]
    fn leaves_chained_and_explicit_venv_commands_unchanged() {
        let chained = "pytest -q a.py && echo done";
        assert_eq!(resolve_venv_pytest_command(chained), chained);
        let explicit = ".venv/bin/python -m pytest -q a.py";
        assert_eq!(resolve_venv_pytest_command(explicit), explicit);
    }
}

impl RoboticExecutor {
    pub(super) async fn execute_command(&mut self, command: String) -> Result<String> {
        if let Some(t) = crate::executor::detect_shell_write_target(&command) {
            if t.ends_with(".rs") || t.ends_with(".py") {
                return Ok(format!(
                    "[CMD_REJECTED] shell writes to source files are not allowed: {}. Command not run. Use write_file or a patch action.",
                    t
                ));
            }
        }

        let cache_key =
            crate::memory_cortex::ActionCache::generate_key(&command, "v7_workspace_ast");
        {
            let cache = self.action_cache.lock().await;
            if let Some(cached) = cache.get(&cache_key) {
                return Ok(format!("[CACHE_HIT] (Cached execution)\n{}", cached.output));
            }
        }

        let cmd_started = std::time::SystemTime::now();
        let cmd_clone = resolve_venv_pytest_command(&command);
        let exec_res = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            tokio::task::spawn_blocking(move || {
                crate::podman::PodmanShield::execute_capture_status(&cmd_clone)
            }),
        )
        .await;

        let out = match exec_res {
            Ok(Ok(Ok(output))) => output,
            Ok(Ok(Err(e))) => return Err(anyhow!("Command execution error: {}", e)),
            Ok(Err(join_err)) => return Err(anyhow!("Task spawn error: {}", join_err)),
            Err(_) => {
                return Ok(format!("[TIMEOUT] Command timed out after 60s: `{}`", command));
            }
        };
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();

        let mut stdout_trunc = stdout;
        let mut stderr_trunc = stderr;
        let stdout_len = stdout_trunc.chars().count();
        if stdout_len > 28000 {
            let safe_head: String = stdout_trunc.chars().take(14000).collect();
            let safe_tail: String =
                stdout_trunc.chars().skip(stdout_len.saturating_sub(14000)).collect();
            stdout_trunc = format!(
                "{}\n...[STDOUT MIDDLE TRUNCATED ({} chars total)]...\n{}",
                safe_head, stdout_len, safe_tail
            );
        }
        if stderr_trunc.chars().count() > 4000 {
            let total_chars = stderr_trunc.chars().count();
            let safe_tail: String =
                stderr_trunc.chars().skip(total_chars.saturating_sub(4000)).collect();
            stderr_trunc = format!("[... TRUNCATED TO SAVE TOKENS ...]\n{}", safe_tail);
        }

        let netlink_permission_denied = stderr_trunc
            .contains("Cannot open netlink socket: Permission denied")
            && stdout_trunc.lines().filter(|l| !l.trim().is_empty()).count() <= 1;
        let cmd_succeeded =
            format!("{}", out.status).contains("exit status: 0") && !netlink_permission_denied;
        let status_line = if netlink_permission_denied {
            format!("{} (permission denied on netlink socket)", out.status)
        } else {
            format!("{}", out.status)
        };
        let command_display = crate::evidence_markers::defang_markers(command.trim());

        let command_marker = if cmd_succeeded { "[CMD_OK]" } else { "[CMD_ERR]" };

        let failure_record = if !cmd_succeeded {
            format!("[ACTION FAILED] Command execution completed with status: {}\n", status_line)
        } else {
            String::new()
        };

        let failure_record = match cwd_hint(&stderr_trunc) {
            Some(h) if !cmd_succeeded => format!("{failure_record}{h}\n"),
            _ => failure_record,
        };

        let mut res = format!(
            "{} Command: {}\nStatus: {}\n{}{}\n",
            command_marker,
            command_display,
            status_line,
            failure_record,
            if cmd_succeeded {
                crate::cmd_match::cmd_hash_marker(crate::cmd_match::strip_workspace_cd_prefix(
                    command.trim(),
                ))
            } else {
                String::new()
            }
        );
        if !stdout_trunc.trim().is_empty() {
            res.push_str("STDOUT:\n");
            res.push_str(&crate::evidence_markers::defang_markers(&stdout_trunc));
            res.push('\n');
        }
        if !stderr_trunc.trim().is_empty() {
            res.push_str("STDERR:\n");
            res.push_str(&crate::evidence_markers::defang_markers(&stderr_trunc));
            res.push('\n');
        }
        if stdout_trunc.trim().is_empty() && stderr_trunc.trim().is_empty() {
            res.push_str("(Command produced no output)\n");
        }

        if out.status.success() {
            if let Some(write_target) = crate::executor::detect_shell_write_target(&command) {
                if crate::executor::write_target_is_fresh(&write_target, cmd_started) {
                    res.push_str(&format!("[WRITE_OK] {}\n", write_target));
                }
            }
        }

        {
            let mut cache = self.action_cache.lock().await;
            cache.insert(
                cache_key,
                res.clone(),
                if netlink_permission_denied { 1 } else { out.status.code().unwrap_or(0) },
            );
        }

        Ok(res)
    }

    pub(super) async fn execute_run_tests(&self, test_target: String) -> Result<String> {
        if !crate::cortical::util::is_safe_test_target(&test_target) {
            return Ok(format!(
                "[TEST_REJECTED] test_target contains characters outside the allowed set: '{}'",
                test_target
            ));
        }
        let cmd = if test_target.is_empty() || test_target == "." {
            "cargo test --workspace --color never 2>&1".to_string()
        } else {
            format!("cargo test {} --color never 2>&1", test_target)
        };

        let out =
            crate::podman::PodmanShield::execute(&cmd).unwrap_or_else(|e| std::process::Output {
                status: std::os::unix::process::ExitStatusExt::from_raw(1),
                stdout: Vec::new(),
                stderr: format!("TEST HARNESS FAILED: {}", e).into_bytes(),
            });

        let output_str = String::from_utf8_lossy(&out.stdout);
        let err_str = String::from_utf8_lossy(&out.stderr);
        let combined = format!(
            "STDOUT:\n{}\nSTDERR:\n{}",
            crate::evidence_markers::defang_markers(&output_str),
            crate::evidence_markers::defang_markers(&err_str)
        );

        let char_count = combined.chars().count();
        let trunc = if char_count > 3000 {
            let safe_tail: String =
                combined.chars().skip(char_count.saturating_sub(3000)).collect();
            format!("{}...\n[OUTPUT TRUNCATED]", safe_tail)
        } else {
            combined
        };

        if out.status.success() {
            Ok(format!("[TEST_OK] Tests passed for target '{}':\n{}", test_target, trunc))
        } else {
            Ok(format!("[TEST_FAILED] Tests failed for target '{}':\n{}", test_target, trunc))
        }
    }
}

#[cfg(test)]
mod cwd_hint_tests {
    use super::cwd_hint;

    #[test]
    fn hints_only_when_the_file_is_beside_the_script() {
        let script = format!("{}/src/main.py", env!("CARGO_MANIFEST_DIR"));
        let err = |f: &str| {
            format!("  File \"{script}\", line 1\nFileNotFoundError: [Errno 2] No such file or directory: '{f}'")
        };
        assert!(cwd_hint(&err("lib.rs")).is_some());
        assert!(cwd_hint(&err("nope.json")).is_none());
    }
}
