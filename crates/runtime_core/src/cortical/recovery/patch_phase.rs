#[derive(Debug, PartialEq)]
pub(crate) enum PatchCommandPhase {
    /// Nothing grounded to patch yet: let the pinned command strategy reproduce.
    Reproduce,
    /// Patch the file named by the latest traceback.
    Patch { path: String, function: Option<String> },
    /// A patch is in place: (re-)run the required command.
    Verify,
}

fn relativize_to_cwd(p: &str) -> String {
    std::env::current_dir()
        .ok()
        .and_then(|cwd| {
            std::path::Path::new(p).strip_prefix(&cwd).ok().map(|r| r.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| p.to_string())
}

fn is_workspace_diagnostic_path(path: &str) -> bool {
    let p = path.trim();
    if p.is_empty()
        || p.starts_with('<')
        || p.contains("site-packages")
        || p.contains("dist-packages")
        || p.contains("/.cargo/")
        || p.starts_with("/rustc/")
        || p.starts_with("/usr/lib")
        || p.starts_with("/usr/local/lib")
        || p.starts_with("target/")
        || p.contains("/target/")
    {
        return false;
    }
    let lower = p.to_ascii_lowercase();
    [
        ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".c", ".cc", ".cpp", ".h", ".hpp",
        ".toml", ".json", ".yaml", ".yml", ".svelte", ".vue",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn strip_trailing_line_col(loc: &str) -> Option<&str> {
    let trimmed = loc.trim().trim_end_matches(':');
    let (prefix, last) = trimmed.rsplit_once(':')?;
    if !last.chars().all(|c| c.is_ascii_digit()) || last.is_empty() {
        return None;
    }
    if let Some((path_part, mid)) = prefix.rsplit_once(':') {
        if !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit()) {
            return Some(path_part);
        }
    }
    Some(prefix)
}

pub(crate) fn patch_phase_forced_for_path(evidence: &str, path: &str) -> bool {
    crate::evidence_ledger::EvidenceLedger::from_evidence(evidence).events().iter().any(|ev| {
        let crate::evidence_ledger::EvidenceEvent::Signal {
            signal: crate::evidence_ledger::ControlSignal::PatchPhaseForced,
            raw,
        } = ev
        else {
            return false;
        };
        let token = raw.trim().split_whitespace().nth(1).unwrap_or("");
        let Some((kind, target_rest)) = token.split_once(':') else {
            return false;
        };
        let target_path = if kind == "patch_function" {
            target_rest.rsplit_once(':').map(|(p, _)| p).unwrap_or(target_rest)
        } else {
            target_rest
        };
        !target_path.is_empty() && crate::evidence_paths::paths_equivalent(target_path, path)
    })
}

fn is_conditional_remediation_mission(mission: &str) -> bool {
    let node_scope = mission.split("ROOT DIRECTIVE CONTEXT:").next().unwrap_or(mission);
    let lower = node_scope.to_ascii_lowercase();
    let has_fix_verb = ["fix", "correct", "remediate", "repair", "resolve"]
        .iter()
        .any(|verb| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| w == *verb)
        });
    let has_failure_noun = [
        "error",
        "errors",
        "failure",
        "failures",
        "issue",
        "issues",
        "bug",
        "bugs",
        "warning",
        "warnings",
    ]
    .iter()
    .any(|noun| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|w| w == *noun)
    });
    has_fix_verb && has_failure_noun
}

/// Innermost non-stdlib frame of the latest Python traceback or Rust compiler/test diagnostic:
/// - Python: `File "<path>", line N, in <function>`
/// - Rust diagnostic: `--> <path>:<line>:<col>`
/// - Rust panic: `panicked at <path>:<line>:<col>:`
pub(crate) fn grounded_patch_target(evidence: &str) -> Option<(String, Option<String>)> {
    for line in evidence.lines().rev() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("File \"") {
            let Some((path, tail)) = rest.split_once('"') else {
                continue;
            };
            if !is_workspace_diagnostic_path(path) {
                continue;
            }
            let function = tail
                .rsplit_once(", in ")
                .map(|(_, n)| n.trim())
                .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
                .map(|n| n.to_string());
            return Some((relativize_to_cwd(path), function));
        }
        if let Some(loc) = trimmed.strip_prefix("--> ") {
            if let Some(path) = strip_trailing_line_col(loc) {
                if is_workspace_diagnostic_path(path) {
                    return Some((relativize_to_cwd(path), None));
                }
            }
        }
        if let Some((_, after)) = trimmed.split_once("panicked at ") {
            if let Some(path) = strip_trailing_line_col(after) {
                if is_workspace_diagnostic_path(path) {
                    return Some((relativize_to_cwd(path), None));
                }
            }
        }
    }
    None
}

pub(crate) fn patch_command_phase(evidence: &str, patch_done: bool) -> PatchCommandPhase {
    let events = crate::evidence_ledger::parse(evidence);
    let last_patch = events.iter().rposition(|ev| {
        matches!(
            ev,
            crate::evidence_ledger::EvidenceEvent::PatchOk {
                kind: crate::evidence_ledger::PatchKind::PatchFunction
                    | crate::evidence_ledger::PatchKind::DiffPatch
                    | crate::evidence_ledger::PatchKind::ReplaceLines,
                ..
            }
        )
    });
    let last_fail = events.iter().rposition(|ev| {
        matches!(
            ev,
            crate::evidence_ledger::EvidenceEvent::Signal {
                signal: crate::evidence_ledger::ControlSignal::ActionFailed,
                ..
            }
        )
    });
    let failed_after_patch = match (last_patch, last_fail) {
        (Some(p), Some(f)) => f > p,
        _ => false,
    };
    let target = grounded_patch_target(evidence);
    if !patch_done {
        return match target {
            Some((path, function)) => PatchCommandPhase::Patch { path, function },
            None => PatchCommandPhase::Reproduce,
        };
    }
    if failed_after_patch {
        if let Some((path, function)) = target {
            return PatchCommandPhase::Patch { path, function };
        }
    }
    PatchCommandPhase::Verify
}

impl crate::cortical_loop::CorticalLoop {
    pub(crate) fn apply_patch_command_phase(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        active_strategy: &mut String,
        mission: &str,
        write_phase_ready: bool,
    ) {
        use crate::completion_engine::CompletionCondition as CC;

        if write_phase_ready
            || session.contract.read_only
            || session.compile_remediation.is_active()
        {
            return;
        }
        let m = mission.to_lowercase();
        if m.contains("read-only") || m.contains("do not modify") || m.contains("don't modify") {
            return;
        }
        let explicit_patch_contract = session
            .contract
            .conditions
            .iter()
            .any(|c| matches!(c, CC::PatchMarkerAcquired | CC::PatchPathAcquired { .. }));
        let conditional_remediation =
            !explicit_patch_contract && is_conditional_remediation_mission(mission);
        if !explicit_patch_contract && !conditional_remediation {
            return;
        }
        let Some(command) = session.contract.conditions.iter().find_map(|c| match c {
            CC::CommandExecutionVerified { command } => Some(command.clone()),
            _ => None,
        }) else {
            return;
        };
        let command_cond = CC::CommandExecutionVerified { command: command.clone() };
        if crate::cortical::contract_advance::condition_is_met(
            &command_cond,
            &session.local_evidence,
        ) {
            return;
        }
        let patch_done = crate::cortical::contract_advance::condition_is_met(
            &CC::PatchMarkerAcquired,
            &session.local_evidence,
        );

        let strategies: Vec<String> = match patch_command_phase(&session.local_evidence, patch_done)
        {
            PatchCommandPhase::Reproduce => return,
            PatchCommandPhase::Patch { path, function } => {
                let forced =
                    crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                        .events()
                        .iter()
                        .filter(|ev| {
                            matches!(
                                ev,
                                crate::evidence_ledger::EvidenceEvent::Signal {
                                    signal: crate::evidence_ledger::ControlSignal::PatchPhaseForced,
                                    ..
                                }
                            )
                        })
                        .count();
                if forced >= 8 {
                    return;
                }
                let mut v: Vec<String> = Vec::new();
                // patch_function is AST-based and works for every language the AST
                // tool handles (Python included); fall back to a line-range patch
                // only when the traceback names no function.
                if let Some(f) = &function {
                    v.push(format!("patch_function:{}:{}", path, f));
                }
                v.push(format!("replace_lines:{}", path));
                v.push(format!("diff_patch:{}", path));
                session.local_evidence.push_str(&format!(
                    "[PATCH_PHASE_FORCED] {} (target grounded in the latest traceback)\n",
                    v[0]
                ));
                v
            }
            PatchCommandPhase::Verify => vec![format!("execute_command:{}", command)],
        };

        let mut injected = 0usize;
        for strat in &strategies {
            if let Some(id) = session.graph.find_by_content(strat) {
                if injected == 0 {
                    session.graph.promote_hypothesis(id, 0.58);
                    session.best_hypothesis_id = Some(id);
                    *active_strategy = strat.clone();
                    injected += 1;
                }
                continue;
            }
            let belief = if injected == 0 { 0.58 } else { 0.54 };
            let hid = session.graph.add_node(
                crate::cognition_graph::NodeKind::Hypothesis,
                strat,
                belief,
                100,
            );
            if injected == 0 {
                session.best_hypothesis_id = Some(hid);
                *active_strategy = strat.clone();
            }
            injected += 1;
        }
        if injected > 0 {
            self.log(format!(
                "\x1b[1;36m>> [CORTEX PATCH/VERIFY PHASE]\x1b[0m Forcing `{}`.",
                active_strategy
            ));
        }
    }
}

#[cfg(test)]
mod patch_command_phase_tests {
    use super::{grounded_patch_target, patch_command_phase, PatchCommandPhase};

    const TRACE: &str = "[ACTION FAILED] OS rejected action: Command failed with status: exit status: 1\nSTDERR:\nTraceback (most recent call last):\n  File \"<string>\", line 1, in <module>\n    import math_ops; print(math_ops.divide(10, 0))\n  File \"/elsewhere/math_ops.py\", line 2, in divide\n    return a / b\nZeroDivisionError: division by zero\n";

    fn divide_target() -> Option<(String, Option<String>)> {
        Some(("/elsewhere/math_ops.py".to_string(), Some("divide".to_string())))
    }

    #[test]
    fn innermost_workspace_frame_is_the_target() {
        assert_eq!(grounded_patch_target(TRACE), divide_target());
    }

    #[test]
    fn stdlib_frames_are_skipped() {
        let ev = format!(
            "{}  File \"/usr/lib/python3.13/json/__init__.py\", line 9, in dumps\n    x\n",
            TRACE
        );
        assert_eq!(grounded_patch_target(&ev), divide_target());
    }

    #[test]
    fn module_level_frame_has_no_function() {
        let ev = "Traceback:\n  File \"/elsewhere/x.py\", line 3, in <module>\n    boom()\n";
        assert_eq!(grounded_patch_target(ev), Some(("/elsewhere/x.py".to_string(), None)));
    }

    #[test]
    fn path_under_cwd_is_relativized() {
        let abs = std::env::current_dir().unwrap().join("math_ops.py");
        let ev = format!("  File \"{}\", line 2, in divide\n", abs.display());
        assert_eq!(
            grounded_patch_target(&ev),
            Some(("math_ops.py".to_string(), Some("divide".to_string())))
        );
    }

    #[test]
    fn no_traceback_means_no_target() {
        assert_eq!(grounded_patch_target("[CMD_OK] ls\nStatus: exit status: 0\n"), None);
    }

    #[test]
    fn phases_follow_patch_and_failure_order() {
        // nothing grounded yet: reproduce first
        assert_eq!(patch_command_phase("", false), PatchCommandPhase::Reproduce);
        // failing run, no patch yet
        assert!(matches!(patch_command_phase(TRACE, false), PatchCommandPhase::Patch { .. }));
        // patch landed, nothing failed since
        let patched = format!("{}[REPLACE_LINES_OK] math_ops.py\n", TRACE);
        assert_eq!(patch_command_phase(&patched, true), PatchCommandPhase::Verify);
        // patch landed, the re-run failed again with a fresh traceback
        let refailed = format!("{}{}", patched, TRACE);
        assert!(matches!(patch_command_phase(&refailed, true), PatchCommandPhase::Patch { .. }));
    }

    #[test]
    fn rust_compiler_and_panic_diagnostics_ground_workspace_target() {
        let rustc_err = "[CMD_ERR] Command: cargo test\nSTDERR:\nerror[E0502]: cannot borrow\n   --> crates/runtime_core/src/planner/deliverables.rs:605:27\n";
        assert_eq!(
            grounded_patch_target(rustc_err),
            Some(("crates/runtime_core/src/planner/deliverables.rs".to_string(), None))
        );

        let panic_err = "thread 'tests::boom' panicked at crates/runtime_core/src/foo.rs:42:9:\nassertion failed\n";
        assert_eq!(
            grounded_patch_target(panic_err),
            Some(("crates/runtime_core/src/foo.rs".to_string(), None))
        );

        let stdlib_only = "   --> /rustc/abc/library/core/src/option.rs:10:1\n   --> /root/.cargo/registry/src/pkg/lib.rs:5:1\n";
        assert_eq!(grounded_patch_target(stdlib_only), None);
    }

    #[test]
    fn conditional_remediation_detects_fix_errors_without_leaking_root_context() {
        assert!(super::is_conditional_remediation_mission(
            "OBJECTIVE: Run cargo test -p nexus_runtime_core --lib and correct all errors found"
        ));
        assert!(!super::is_conditional_remediation_mission(
            "OBJECTIVE: Run cargo test -p nexus_runtime_core --lib\nROOT DIRECTIVE CONTEXT:\nFix any errors."
        ));
    }

    #[test]
    fn patch_phase_forced_matches_target_path_only() {
        let ev = "[PATCH_PHASE_FORCED] replace_lines:tmp/stress/a6/broken.rs (target grounded in the latest traceback)\n";
        assert!(super::patch_phase_forced_for_path(ev, "./tmp/stress/a6/broken.rs"));
        assert!(!super::patch_phase_forced_for_path(ev, "tmp/stress/a6/other.rs"));

        let ev_fn = "[PATCH_PHASE_FORCED] patch_function:src/lib.rs:compute (target grounded)\n";
        assert!(super::patch_phase_forced_for_path(ev_fn, "src/lib.rs"));
    }
}
