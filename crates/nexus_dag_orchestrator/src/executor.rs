use crate::graph::{DagManager, TaskStatus};
use std::env;
use std::path::PathBuf;
use std::process::Command;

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

        let bin_path = path.join("nexus_minion");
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
        if desc_lower.contains("cargo check")
            || desc_lower.contains("compiler check")
            || desc_lower.contains("build dry-run")
        {
            println!(
                "  -> [PHYSICAL ENGINE] Executing real host command: `cargo check --workspace`"
            );
            let output = Command::new("cargo")
                .args(["check", "--workspace", "--color", "never"])
                .output()
                .ok()?;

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
        if (desc_lower.contains("scan") || desc_lower.contains("list"))
            && desc_lower.contains("top-level")
        {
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

    pub fn run_step(&mut self) -> Result<usize, String> {
        let ready_tasks = self.manager.get_ready_tasks();
        let mut executed_count = 0;

        if ready_tasks.is_empty() {
            return Ok(0);
        }

        let bin_path = Self::get_minion_binary_path();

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
                            dep, dep_node.result_evidence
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

            // Check if task can be physically executed directly on host
            let task_output: Result<String, String> =
                if let Some(grounded_res) = Self::execute_grounded_task(&description, &parent_evidence) {
                    match &grounded_res {
                        Ok(physical_output) => println!("\n[+] Physical Result:\n{}", physical_output),
                        Err(err_body) => eprintln!("\n[!] Physical Engine Failed:\n{}", err_body),
                    }
                    grounded_res
                } else {
                    // Otherwise pipe prompt + parent evidence to the minion binary
                    let full_prompt = if parent_evidence.is_empty() {
                        description.clone()
                    } else {
                        format!(
                            "{}\n\nBACKGROUND CONTEXT (Results from previous steps):\n{}",
                            description, parent_evidence
                        )
                    };

                    let output =
                        Command::new(&bin_path).arg("--tier").arg(&tier).arg(&full_prompt).output();

                    match output {
                        Ok(out) if out.status.success() => {
                            let text = String::from_utf8_lossy(&out.stdout).to_string();
                            print!("{}", text);
                            Ok(text)
                        }
                        Ok(out) => {
                            let err = String::from_utf8_lossy(&out.stderr);
                            let code = out.status.code().unwrap_or(-1);
                            eprintln!(
                                "\n[Orchestrator] Task [{}] FAILED with code: {} | {}",
                                task_id, out.status, err
                            );
                            Err(format!(
                                "[TASK_FAILED] exit={}\nSTDERR:\n{}\nSTDOUT:\n{}",
                                code,
                                err,
                                String::from_utf8_lossy(&out.stdout)
                            ))
                        }
                        Err(e) => {
                            eprintln!(
                                "\n[Orchestrator] FATAL: Failed to execute minion daemon: {}",
                                e
                            );
                            Err(format!("[TASK_FAILED] spawn error: {}", e))
                        }
                    }
                };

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
                }
            }
        }

        Ok(executed_count)
    }
}
