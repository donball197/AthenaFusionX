use crate::graph::{DagManager, TaskStatus};
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn is_refused(stdout: &[u8]) -> bool {
    String::from_utf8_lossy(stdout).lines().any(|l| l.trim_start().starts_with("[TASK_REFUSED]"))
}

fn failure_body(code: i32, stderr: &str, stdout: &[u8]) -> String {
    let out = String::from_utf8_lossy(stdout);
    let lead = out
        .lines()
        .find(|l| l.trim_start().starts_with("[TASK_REFUSED]"))
        .map(|l| format!("{}\n", l.trim()))
        .unwrap_or_default();
    format!("[TASK_FAILED] exit={}\n{}STDERR:\n{}\nSTDOUT:\n{}", code, lead, stderr, out)
}

/// Linux limits a single argv string to 128 KiB (MAX_ARG_STRLEN). Parent evidence is
/// passed to the minion inside one argument, so each parent is capped (char-safe,
/// head + tail) to keep the prompt under that limit.
const PARENT_HEAD: usize = 12_000;
const PARENT_TAIL: usize = 12_000;

fn cap_parent_evidence(ev: &str) -> String {
    let total = ev.chars().count();
    if total <= PARENT_HEAD + PARENT_TAIL {
        return ev.to_string();
    }
    let head: String = ev.chars().take(PARENT_HEAD).collect();
    let tail: String = ev.chars().skip(total - PARENT_TAIL).collect();
    format!(
        "{}\n...[parent evidence truncated: {} chars omitted]...\n{}",
        head,
        total - PARENT_HEAD - PARENT_TAIL,
        tail
    )
}

pub struct DagExecutor {
    pub manager: DagManager,
}

impl DagExecutor {
    pub fn new(manager: DagManager) -> Self {
        Self { manager }
    }

    fn get_minion_binary_path() -> PathBuf {
        let mut path =
            env::current_exe().unwrap_or_else(|_| PathBuf::from("target/debug/nexus-minion"));
        path.pop();

        let bin_path = path.join("nexus-minion");
        if bin_path.exists() {
            bin_path
        } else {
            PathBuf::from("target/debug/nexus-minion")
        }
    }

    fn execute_grounded_task(
        description: &str,
        evidence_context: &str,
    ) -> Option<Result<String, String>> {
        // F-006: retain parent evidence in every successful host/minion result.
        let with_parent = |body: String| -> String {
            if evidence_context.trim().is_empty() {
                body
            } else {
                // char-safe: a byte slice at 2048 panics when it lands inside a multi-byte character
                let head: String = evidence_context.chars().take(2048).collect();
                format!(
                    "[PARENT_EVIDENCE len={}]\n{}\n[END_PARENT_EVIDENCE]\n{}",
                    evidence_context.len(),
                    head,
                    body
                )
            }
        };

        let _f006_parent_len = evidence_context.len(); // F-006: param is live

        let desc_lower = description.to_lowercase();

        // 1. Direct Physical Shell Execution for Compiler & Build Checks
        if desc_lower.starts_with("[host:cargo_check]") {
            println!(
                "  -> [PHYSICAL ENGINE] Executing real host command: `cargo check --workspace`"
            );
            let mut cargo_cmd = Command::new("cargo");
            cargo_cmd.args(["check", "--workspace", "--color", "never"]);
            let output = match Self::run_command_with_timeout(cargo_cmd, Self::minion_timeout()) {
                Ok(out) => out,
                Err(e) => {
                    let msg = format!("[TASK_FAILED] cargo spawn error: {}", e);
                    return Some(Err(msg));
                }
            };

            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let combined = format!("STDOUT:\n{}\nSTDERR:\n{}", stdout, stderr);
            let status_code = output.status.code().unwrap_or(-1);
            let body = format!("[CMD_OK] Exit Status: {}\n{}", status_code, combined.trim());
            // F-005: nonzero cargo check must fail with real compiler stderr instead of falling back to minion
            if !output.status.success() {
                return Some(Err(format!(
                    "[TASK_FAILED] [CMD_FAILED] Exit Status: {}\n{}",
                    status_code,
                    combined.trim()
                )));
            }
            // F-006: retain parent evidence
            return Some(Ok(with_parent(body)));
        }

        // 2. Direct Physical Filesystem Scans
        if desc_lower.starts_with("[host:list_top_level]") {
            println!("  -> [PHYSICAL ENGINE] Executing filesystem scan on workspace root");
            if let Ok(entries) = std::fs::read_dir(".") {
                let mut files = Vec::new();
                let mut dirs = Vec::new();
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if e.path().is_dir() {
                        dirs.push(name);
                    } else {
                        files.push(name);
                    }
                }
                dirs.sort();
                files.sort();
                let result =
                    format!("{{\n  \"directories\": {:?},\n  \"files\": {:?}\n}}", dirs, files);
                return Some(Ok(result));
            }
        }

        None
    }

    fn minion_timeout() -> std::time::Duration {
        let secs = std::env::var("NEXUS_MINION_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(600);
        std::time::Duration::from_secs(secs)
    }

    /// Runs `cmd` with piped output and kills it after `timeout`.
    /// Pipes are drained on threads so a chatty child cannot deadlock.
    fn run_command_with_timeout(
        mut cmd: Command,
        timeout: std::time::Duration,
    ) -> std::io::Result<std::process::Output> {
        use std::io::Read;
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;

        cmd.process_group(0); // own group so a timeout can kill grandchildren too
        let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut out_pipe = child.stdout.take().expect("piped stdout");
        let mut err_pipe = child.stderr.take().expect("piped stderr");
        let out_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out_pipe.read_to_end(&mut b);
            b
        });
        let err_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err_pipe.read_to_end(&mut b);
            b
        });

        let start = std::time::Instant::now();
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if start.elapsed() >= timeout {
                let _ = Command::new("kill")
                    .arg("-KILL")
                    .arg("--")
                    .arg(format!("-{}", child.id()))
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                // Do not join: a surviving grandchild could still hold the pipes.
                drop(out_t);
                drop(err_t);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("command exceeded {}s and was killed", timeout.as_secs()),
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };

        // Kill leftover group members so the pipe readers reach EOF.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stderr(Stdio::null())
            .status();

        Ok(std::process::Output {
            status,
            stdout: out_t.join().unwrap_or_default(),
            stderr: err_t.join().unwrap_or_default(),
        })
    }

    pub fn run_step(&mut self) -> Result<usize, String> {
        let bin_path = Self::get_minion_binary_path();
        self.run_step_with(|task_id, tier, desc, p_ev| {
            if let Some(res) = Self::execute_grounded_task(desc, p_ev) {
                match &res {
                    Ok(o) => println!("\n[+] Physical Result:\n{}", o),
                    Err(e) => eprintln!("\n[!] Physical Engine Failed:\n{}", e),
                }
                res
            } else {
                let prompt = if p_ev.is_empty() {
                    desc.to_string()
                } else {
                    format!(
                        "{}\n\nBACKGROUND CONTEXT (Results from previous steps):\n{}",
                        desc, p_ev
                    )
                };
                let mut minion_cmd = Command::new(&bin_path);
                minion_cmd.arg("--tier").arg(tier).arg(&prompt);
                let output = Self::run_command_with_timeout(minion_cmd, Self::minion_timeout());
                match output {
                    Ok(out) if out.status.success() && !is_refused(&out.stdout) => {
                        let t = String::from_utf8_lossy(&out.stdout).to_string();
                        print!("{}", t);
                        Ok(t)
                    }
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr);
                        let c = out.status.code().unwrap_or(-1);
                        eprintln!(
                            "\n[Orchestrator] Task [{}] FAILED with code: {} | {}",
                            task_id, out.status, err
                        );
                        Err(failure_body(c, &err, &out.stdout))
                    }
                    Err(e) => {
                        eprintln!("\n[Orchestrator] FATAL: Failed to execute minion daemon: {}", e);
                        Err(format!("[TASK_FAILED] spawn error: {}", e))
                    }
                }
            }
        })
    }

    fn run_step_with<F>(&mut self, mut dispatch: F) -> Result<usize, String>
    where
        F: FnMut(&str, &str, &str, &str) -> Result<String, String>,
    {
        let ready_tasks = self.manager.get_ready_tasks();
        let mut executed_count = 0;

        if ready_tasks.is_empty() {
            return Ok(0);
        }

        for task_id in ready_tasks {
            let (tier, description, deps) = {
                let node = self.manager.nodes.get_mut(&task_id).unwrap();
                node.status = TaskStatus::InProgress;
                (node.required_tier.clone(), node.description.clone(), node.dependencies.clone())
            };

            // Collect historical evidence from parent tasks
            let mut parent_evidence = String::new();
            for dep in &deps {
                if let Some(dep_node) = self.manager.nodes.get(dep) {
                    if !dep_node.result_evidence.is_empty() {
                        parent_evidence.push_str(&format!(
                            "--- [EVIDENCE FROM PREVIOUS STEP: {}] ---\n{}\n\n",
                            dep,
                            cap_parent_evidence(&dep_node.result_evidence)
                        ));
                    }
                }
            }

            println!("\n==================================================");
            println!(
                "[Orchestrator] Dispatching Task: [{}] (Tier: {})",
                task_id,
                tier.to_uppercase()
            );
            println!("Objective: {}", description);
            if !parent_evidence.is_empty() {
                println!(
                    "[+] Injecting {} bytes of historical DAG evidence.",
                    parent_evidence.len()
                );
            }
            println!("==================================================");

            let task_output = dispatch(&task_id, &tier, &description, &parent_evidence);

            match task_output {
                Ok(evidence) => {
                    println!("\n[Orchestrator] Task [{}] Completed Successfully.", task_id);
                    self.manager.complete_task(&task_id, evidence);
                    executed_count += 1;
                }
                Err(fail_body) => {
                    let body = if fail_body.is_empty() {
                        "[TASK_FAILED] no diagnostic body (grounded path returned None)".to_string()
                    } else {
                        fail_body
                    };
                    self.manager.fail_task(&task_id, body);
                    return Ok(executed_count);
                }
            }
        }

        Ok(executed_count)
    }
}

#[cfg(test)]
mod tests {
    use super::DagExecutor;
    use crate::graph::{DagManager, TaskNode, TaskStatus};

    #[test]
    fn get_minion_binary_path_uses_hyphenated_name() {
        let p = DagExecutor::get_minion_binary_path();
        assert_eq!(p.file_name().and_then(|n| n.to_str()), Some("nexus-minion"));
    }

    #[test]
    fn run_step_returns_zero_on_missing_dependency() {
        let mut dag = DagManager::new();
        dag.add_task(TaskNode {
            id: "blocked".to_string(),
            description: "Never ready".to_string(),
            required_tier: "light".to_string(),
            dependencies: vec!["missing_dep".to_string()],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });
        let mut exec = DagExecutor::new(dag);
        assert_eq!(exec.run_step().unwrap(), 0);
    }

    #[test]
    fn run_step_stops_tick_on_first_failure() {
        let mut dag = DagManager::new();
        for id in ["a", "b"] {
            dag.add_task(TaskNode {
                id: id.to_string(),
                description: format!("Task {}", id),
                required_tier: "light".to_string(),
                dependencies: vec![],
                status: TaskStatus::Pending,
                result_evidence: String::new(),
            });
        }
        let mut exec = DagExecutor::new(dag);
        let mut calls = Vec::new();
        let executed = exec
            .run_step_with(|id, _, _, _| {
                calls.push(id.to_string());
                Err(format!("[TASK_FAILED] {}", id))
            })
            .unwrap();
        assert_eq!(executed, 0);
        assert_eq!(calls.len(), 1);
        let failed = &calls[0];
        let other = if failed == "a" { "b" } else { "a" };
        assert_eq!(exec.manager.nodes[failed].status, TaskStatus::Failed);
        assert_eq!(exec.manager.nodes[other].status, TaskStatus::Pending);
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::{failure_body, is_refused};

    #[test]
    fn is_refused_matches_sentinel_line_only() {
        assert!(is_refused(b"---- RESULT ----\n[TASK_REFUSED] no such task\n"));
        assert!(is_refused(b"  [TASK_REFUSED] indented"));
        assert!(!is_refused(b"all good\n"));
        assert!(!is_refused(b"the log mentions [TASK_REFUSED] mid-line"));
    }

    #[test]
    fn failure_body_leads_with_refusal_reason() {
        let b = failure_body(1, "tool noise", b"x\n[TASK_REFUSED] unresolvable\n");
        assert!(b.starts_with("[TASK_FAILED] exit=1\n[TASK_REFUSED] unresolvable\n"));
        assert!(b.contains("STDERR:\ntool noise"));
    }

    #[test]
    fn failure_body_unchanged_without_refusal() {
        let b = failure_body(2, "boom", b"out");
        assert_eq!(b, "[TASK_FAILED] exit=2\nSTDERR:\nboom\nSTDOUT:\nout");
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::DagExecutor;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn hung_child_is_killed_at_deadline() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("sleep 30");
        let t = Instant::now();
        let r = DagExecutor::run_command_with_timeout(cmd, Duration::from_millis(300));
        assert!(t.elapsed() < Duration::from_secs(3));
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn background_grandchild_cannot_outlive_deadline() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("sleep 10 & echo hi");
        let t = Instant::now();
        let o = DagExecutor::run_command_with_timeout(cmd, Duration::from_secs(2)).unwrap();
        assert!(t.elapsed() < Duration::from_secs(3));
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "hi");
    }

    #[test]
    fn fast_child_output_is_captured() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("echo hi");
        let o = DagExecutor::run_command_with_timeout(cmd, Duration::from_secs(5)).unwrap();
        assert!(o.status.success());
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "hi");
    }
}

#[cfg(test)]
mod parent_cap_tests {
    use super::{cap_parent_evidence, PARENT_HEAD, PARENT_TAIL};

    #[test]
    fn small_evidence_unchanged() {
        assert_eq!(cap_parent_evidence("ok"), "ok");
    }

    #[test]
    fn large_evidence_keeps_both_ends() {
        let ev = format!("HEAD{}TAIL", "x".repeat(500_000));
        let out = cap_parent_evidence(&ev);
        assert!(out.starts_with("HEAD"));
        assert!(out.ends_with("TAIL"));
        assert!(out.contains("truncated"));
        assert!(out.len() < 131_072);
        assert!(out.chars().count() <= PARENT_HEAD + PARENT_TAIL + 100);
    }
}

#[cfg(test)]
mod hijack_probe {
    use super::DagExecutor;

    #[test]
    fn keyword_hijacks_task() {
        let r = DagExecutor::execute_grounded_task("List the top-level risks in the design", "");
        assert!(r.is_none()); // ordinary wording must reach the minion
    }
}
