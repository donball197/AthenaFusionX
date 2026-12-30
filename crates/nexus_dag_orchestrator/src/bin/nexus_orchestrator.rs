use dotenvy::dotenv;
use nexus_dag_orchestrator::executor::DagExecutor;
use nexus_dag_orchestrator::graph::{DagManager, TaskNode, TaskStatus};
use nexus_dag_orchestrator::planner::DagPlanner;
use std::env;
use std::thread;
use std::time::Duration;

fn main() {
    dotenv().ok();
    let args: Vec<String> = env::args().collect();

    // Accept objective from CLI or use a default test objective
    let objective = if args.len() > 1 {
        args[1..].join(" ")
    } else {
        "Audit the local file system structure, then analyze it for security flaws.".to_string()
    };

    println!("==================================================");
    println!(" AthenaFusionX: Executive Cortex & DAG Orchestrator");
    println!(" Target: ARM64 Shared DNA");
    println!(" Objective: {}", objective);
    println!("==================================================");

    println!("[*] Executive Cortex: Generating DAG blueprint...");

    let planned_tasks = match DagPlanner::generate_dag(&objective) {
        Ok(tasks) => tasks,
        Err(e) => {
            eprintln!("[-] FATAL: Planner failed to generate DAG: {}", e);
            std::process::exit(1);
        }
    };

    println!("[+] Blueprint Acquired: {} tasks dynamically mapped.", planned_tasks.len());

    let mut manager = DagManager::new();
    for pt in planned_tasks {
        if manager.nodes.contains_key(&pt.id) {
            eprintln!("[-] FATAL: Planner emitted duplicate task id: {}", pt.id);
            std::process::exit(1);
        }
        println!(
            "  -> Node: [{}] Tier: [{}] Deps: {:?}",
            pt.id,
            pt.required_tier.to_uppercase(),
            pt.dependencies
        );
        manager.add_task(TaskNode {
            id: pt.id,
            description: pt.description,
            required_tier: pt.required_tier,
            dependencies: pt.dependencies,
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });
    }

    let mut executor = DagExecutor::new(manager);
    println!("\n[*] Executing Directed Acyclic Graph...\n");

    let code = match run_dag(&mut executor, Duration::from_secs(2)) {
        RunOutcome::Complete => 0,
        _ => 1,
    };
    std::process::exit(code);
}

#[derive(Debug, PartialEq)]
enum RunOutcome {
    Complete,
    Failed,
    Stalled,
    ExecError,
}

fn run_dag(executor: &mut DagExecutor, tick_sleep: Duration) -> RunOutcome {
    let mut loop_count = 1;
    loop {
        let all_complete =
            executor.manager.nodes.values().all(|n| n.status == TaskStatus::Completed);
        if all_complete {
            println!("\n[+] DAG Execution Complete. All nodes synchronized.");
            return RunOutcome::Complete;
        }

        let failed = executor.manager.nodes.values().any(|n| n.status == TaskStatus::Failed);
        if failed {
            eprintln!("\n[-] DAG Execution Halted. One or more tasks failed.");
            for (id, node) in &executor.manager.nodes {
                if node.status == TaskStatus::Failed {
                    let ev = summarize_evidence(&node.result_evidence);
                    eprintln!(
                        "  -> [{}] {}",
                        id,
                        if ev.is_empty() { "(no result_evidence)" } else { &ev }
                    );
                }
            }
            return RunOutcome::Failed;
        }

        println!("--- [Tick {}] Evaluating DAG State ---", loop_count);
        match executor.run_step() {
            Ok(0) => {
                if should_continue_after_zero_progress(&executor.manager) {
                    continue;
                }
                eprintln!("  -> No tasks ready (cycle or missing dependency).");
                return RunOutcome::Stalled;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("[-] Executor Error: {}", e);
                return RunOutcome::ExecError;
            }
        }

        loop_count += 1;
        thread::sleep(tick_sleep);
    }
}

fn summarize_evidence(ev: &str) -> String {
    let n = ev.chars().count();
    if n <= 800 {
        return ev.to_string();
    }
    let head: String = ev.chars().take(300).collect();
    let tail: String = ev.chars().skip(n - 500).collect();
    format!("{}\n…[{} chars omitted]…\n{}", head, n - 800, tail)
}

fn should_continue_after_zero_progress(manager: &DagManager) -> bool {
    manager.nodes.values().any(|n| n.status == TaskStatus::Failed)
}

#[cfg(test)]
mod tests {
    use super::should_continue_after_zero_progress;
    use nexus_dag_orchestrator::graph::{DagManager, TaskNode, TaskStatus};

    #[test]
    fn stops_when_incomplete_graph_has_no_failed_tasks() {
        let mut dag = DagManager::new();
        dag.add_task(TaskNode {
            id: "a".to_string(),
            description: "Completed root".to_string(),
            required_tier: "light".to_string(),
            dependencies: vec![],
            status: TaskStatus::Completed,
            result_evidence: "ok".to_string(),
        });
        dag.add_task(TaskNode {
            id: "b".to_string(),
            description: "Cyclic/missing dep".to_string(),
            required_tier: "light".to_string(),
            dependencies: vec!["does_not_exist".to_string()],
            status: TaskStatus::Pending,
            result_evidence: String::new(),
        });
        assert!(!should_continue_after_zero_progress(&dag));
        dag.fail_task("b", "err".to_string());
        assert!(should_continue_after_zero_progress(&dag));
    }
}

#[cfg(test)]
mod run_dag_tests {
    use super::{run_dag, RunOutcome};
    use nexus_dag_orchestrator::executor::DagExecutor;
    use nexus_dag_orchestrator::graph::{DagManager, TaskNode, TaskStatus};
    use std::time::Duration;

    fn node(id: &str, deps: Vec<&str>, status: TaskStatus) -> TaskNode {
        TaskNode {
            id: id.to_string(),
            description: "t".to_string(),
            required_tier: "light".to_string(),
            dependencies: deps.into_iter().map(String::from).collect(),
            status,
            result_evidence: String::new(),
        }
    }

    fn run(n: TaskNode) -> RunOutcome {
        let mut dag = DagManager::new();
        dag.add_task(n);
        let mut ex = DagExecutor::new(dag);
        run_dag(&mut ex, Duration::ZERO)
    }

    #[test]
    fn pending_task_failure_halts_as_failed() {
        // no minion at the test path, so dispatch fails
        assert_eq!(run(node("a", vec![], TaskStatus::Pending)), RunOutcome::Failed);
    }

    #[test]
    fn run_dag_reports_failed() {
        assert_eq!(run(node("a", vec![], TaskStatus::Failed)), RunOutcome::Failed);
    }

    #[test]
    fn run_dag_reports_stalled_on_missing_dep() {
        assert_eq!(run(node("a", vec!["missing"], TaskStatus::Pending)), RunOutcome::Stalled);
    }

    #[test]
    fn run_dag_reports_complete() {
        assert_eq!(run(node("a", vec![], TaskStatus::Completed)), RunOutcome::Complete);
    }
}

#[cfg(test)]
mod summarize_tests {
    use super::summarize_evidence;

    #[test]
    fn summary_keeps_both_ends() {
        let s = format!("START{}END", "x".repeat(5000));
        let out = summarize_evidence(&s);
        assert!(out.starts_with("START"));
        assert!(out.ends_with("END"));
        assert!(out.chars().count() < 900);
    }

    #[test]
    fn short_evidence_is_unchanged() {
        assert_eq!(summarize_evidence("short"), "short");
    }
}
