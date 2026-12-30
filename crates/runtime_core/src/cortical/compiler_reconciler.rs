// crates/runtime_core/src/cortical/compiler_reconciler.rs

use crate::cognition::epistemic_session::EpistemicSession;
use crate::cognition_graph::{EdgeRelation, NodeKind};
use crate::compile_remediation::{
    format_compile_failure_evidence, CompileDecision, COMPILE_RETRY_BUDGET,
};
use crate::cortex::compiler_gate::{CompilerGate, CompilerGateResult, RustVerificationTarget};
use crate::cortical_loop::CorticalLoop;
use anyhow::Result;

pub(crate) enum CompilerVerificationOutcome {
    Passed,
    NeedsStrategize,
}

impl CorticalLoop {
    /// Resolves mutated package targets, invokes compiler verification,
    /// and manages retry / revert remediation state machines.
    pub(crate) async fn verify_and_reconcile_compiler(
        &mut self,
        session: &mut EpistemicSession,
        mutation_paths: &[String],
        evidence_checkpoint: usize,
        latest_evidence: &mut String,
    ) -> Result<CompilerVerificationOutcome> {
        // Read-only missions cannot mutate source: "mutation paths" here are
        // just .rs names scraped from find/ls/search commands.
        if session.contract.read_only {
            self.log(
                "\x1b[36m>> [COMPILER CRITIC] Read-only mission; skipping compile verification.\x1b[0m"
                    .to_string(),
            );
            return Ok(CompilerVerificationOutcome::Passed);
        }

        let mutated_paths = collect_mutated_compile_paths(session, mutation_paths, latest_evidence);
        if mutated_paths.is_empty() {
            self.log(
                "\x1b[36m>> [COMPILER CRITIC] No write/patch markers name these paths; skipping compile verification.\x1b[0m"
                    .to_string(),
            );
            return Ok(CompilerVerificationOutcome::Passed);
        }

        let Some((target, packages)) = self
            .resolve_and_log_compiler_target(session, &mutated_paths, evidence_checkpoint)
            .await
        else {
            return Ok(CompilerVerificationOutcome::NeedsStrategize);
        };

        let compile_result = CompilerGate::verify_target(&target).await;
        match compile_result {
            CompilerGateResult::Success { success_marker, targets_checked: _ } => {
                Ok(self.handle_compile_success(session, &success_marker, latest_evidence))
            }
            CompilerGateResult::CompilationFailed { error_preview, failed_targets } => Ok(self
                .handle_compile_failure(
                    session,
                    &mutated_paths,
                    packages,
                    &error_preview,
                    &failed_targets,
                    evidence_checkpoint,
                    latest_evidence,
                )),
            CompilerGateResult::ExecutionFault { error_message } => Ok(self
                .handle_compile_execution_fault(
                    session,
                    &mutated_paths,
                    &error_message,
                    evidence_checkpoint,
                )),
        }
    }

    async fn resolve_and_log_compiler_target(
        &self,
        session: &mut EpistemicSession,
        mutated_paths: &[String],
        evidence_checkpoint: usize,
    ) -> Option<(RustVerificationTarget, Vec<String>)> {
        self.log(
            "\x1b[36m>> [COMPILER CRITIC] Resolving mutated Rust package(s) via cargo metadata...\x1b[0m"
                .to_string(),
        );

        let target = match CompilerGate::resolve_target(mutated_paths).await {
            Ok(target) => target,
            Err(error) => {
                accumulate_active_mutation_paths(session, mutated_paths);
                let message = format!("[COMPILER_FAULT] {}", error);
                self.log(format!("\x1b[1;31m>> [COMPILER CRITIC] {}\x1b[0m", message));
                session.local_evidence.truncate(evidence_checkpoint);
                session.local_evidence.push_str(&message);
                session.local_evidence.push('\n');
                return None;
            }
        };

        let packages = target_package_labels(&target);
        self.log_compiler_target_mode(&target, &packages);
        Some((target, packages))
    }

    fn log_compiler_target_mode(&self, target: &RustVerificationTarget, packages: &[String]) {
        self.log(format!(
            "\x1b[36m>> [COMPILER CRITIC] Verification target(s): {}\x1b[0m",
            if packages.is_empty() { "none".to_string() } else { packages.join(", ") }
        ));

        match target {
            RustVerificationTarget::WorkspacePackages { workspace_manifest, .. } => {
                self.log(format!(
                    "\x1b[36m>> [COMPILER CRITIC] Running package-scoped cargo check through CompilerGate using {}...\x1b[0m",
                    workspace_manifest.display()
                ));
            }
            RustVerificationTarget::StandaloneFiles { files } => {
                let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
                self.log(format!(
                    "\x1b[36m>> [COMPILER CRITIC] Running standalone rustc verification through CompilerGate for [{}]...\x1b[0m",
                    names.join(", ")
                ));
            }
            RustVerificationTarget::NoVerificationNeeded => {
                self.log(
                    "\x1b[36m>> [COMPILER CRITIC] No physical compiler verification required.\x1b[0m"
                        .to_string(),
                );
            }
        }
    }

    fn handle_compile_success(
        &self,
        session: &mut EpistemicSession,
        success_marker: &str,
        latest_evidence: &mut String,
    ) -> CompilerVerificationOutcome {
        session.compile_remediation.reset();
        session.active_mutation_paths.clear();

        let mut success_evidence = String::new();
        success_evidence.push('\n');
        success_evidence.push_str(success_marker);

        latest_evidence.push_str(&success_evidence);
        session.local_evidence.push_str(&success_evidence);

        self.log(
            "\x1b[32m>> [COMPILER CRITIC] Physical compiler verification OK. Proceeding to LLM Evaluator.\x1b[0m"
                .to_string(),
        );
        CompilerVerificationOutcome::Passed
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_compile_failure(
        &self,
        session: &mut EpistemicSession,
        mutated_paths: &[String],
        packages: Vec<String>,
        err_preview: &str,
        failed_targets: &[String],
        evidence_checkpoint: usize,
        latest_evidence: &mut String,
    ) -> CompilerVerificationOutcome {
        self.log(format!(">> [COMPILER CRITIC] failed_targets={:?} (ef guard)", failed_targets));
        if crate::cortical::contract_advance::is_expected_failure_remediation(
            &session.contract.conditions,
            &session.contract.objective,
            failed_targets,
        ) || crate::cortical::contract_advance::is_expected_failure_remediation(
            &session.contract.conditions,
            &session.mission,
            failed_targets,
        ) {
            self.log(
                "\x1b[1;33m>> [COMPILER CRITIC] Expected-failure contract; skipping remediation.\x1b[0m"
                    .to_string(),
            );
            let mut ev = String::from("[EXPECTED_COMPILE_ERROR]\n");
            ev.push_str(err_preview);
            ev.push('\n');
            session.local_evidence.push_str(&ev);
            latest_evidence.push_str(&ev);
            return CompilerVerificationOutcome::Passed;
        }

        let decision = session.compile_remediation.classify(false);
        match &decision {
            CompileDecision::RetainForRetry { iteration } => {
                accumulate_active_mutation_paths(session, mutated_paths);
                prune_inactive_rs_snapshots(session);
                self.log(format!(
                    "\x1b[1;33m>> [COMPILER CRITIC] Physical compile verification FAILED (iteration {}/{}). Retaining mutation; feeding diagnostic to strategist.\x1b[0m",
                    iteration, COMPILE_RETRY_BUDGET
                ));
                if let Some(evidence) =
                    format_compile_failure_evidence(&decision, &packages, err_preview)
                {
                    session.local_evidence.push_str(&evidence);
                }
                CompilerVerificationOutcome::NeedsStrategize
            }
            CompileDecision::BudgetExhausted { total_iterations } => self
                .handle_compile_budget_exhausted(
                    session,
                    mutated_paths,
                    &decision,
                    &packages,
                    err_preview,
                    *total_iterations,
                    evidence_checkpoint,
                ),
            CompileDecision::Success => self.handle_compile_inconsistent_success(
                session,
                mutated_paths,
                err_preview,
                evidence_checkpoint,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_compile_budget_exhausted(
        &self,
        session: &mut EpistemicSession,
        mutated_paths: &[String],
        decision: &CompileDecision,
        packages: &[String],
        err_preview: &str,
        total_iterations: u32,
        evidence_checkpoint: usize,
    ) -> CompilerVerificationOutcome {
        self.log(format!(
            "\x1b[1;31m>> [COMPILER CRITIC] Compile-fail retry budget exhausted after {} iterations. Reverting mutations.\x1b[0m",
            total_iterations
        ));

        accumulate_active_mutation_paths(session, mutated_paths);
        let revert_all_succeeded = revert_and_audit_paths(session, &session.active_mutation_paths);
        session.local_evidence.truncate(evidence_checkpoint);

        if let Some(evidence) = format_compile_failure_evidence(decision, packages, err_preview) {
            session.local_evidence.push_str(&evidence);
        }
        session.local_evidence.push('\n');

        if revert_all_succeeded {
            session.compile_remediation.reset();
            session.mutation_snapshots.clear();
            session.active_mutation_paths.clear();
        } else {
            prune_inactive_rs_snapshots(session);
            session.local_evidence.push_str(
                "[COMPILE_REVERT_FAILED] One or more snapshot reverts did not succeed. Source may still be broken. The remediation episode remains open.\n",
            );
        }

        if let Some(h_id) = session.best_hypothesis_id {
            let obs_id = session.graph.add_node(
                NodeKind::Observation,
                if revert_all_succeeded {
                    "[COMPILE_FAIL] Patch failed physical compiler verification. Reverted."
                } else {
                    "[COMPILE_REVERT_FAILED] Patch failed; revert did not complete."
                },
                1.0,
                90,
            );
            session.graph.add_edge(obs_id, h_id, EdgeRelation::Contradicts, 0.99);
            session.graph.propagate_beliefs();
        }

        CompilerVerificationOutcome::NeedsStrategize
    }

    fn handle_compile_inconsistent_success(
        &self,
        session: &mut EpistemicSession,
        mutated_paths: &[String],
        err_preview: &str,
        evidence_checkpoint: usize,
    ) -> CompilerVerificationOutcome {
        self.log(
            "\x1b[1;31m>> [COMPILER CRITIC] Internal inconsistency: Success decision on failed compile. Treating as exhaustion.\x1b[0m"
                .to_string(),
        );

        accumulate_active_mutation_paths(session, mutated_paths);
        let revert_all_succeeded = revert_and_audit_paths(session, &session.active_mutation_paths);
        session.local_evidence.truncate(evidence_checkpoint);
        session.local_evidence.push_str(&format!(
            "[COMPILE_FAIL] Physical compiler verification failed (internal inconsistency path; reverted={}).\n{}\n",
            revert_all_succeeded, err_preview
        ));

        if revert_all_succeeded {
            session.compile_remediation.reset();
            session.mutation_snapshots.clear();
            session.active_mutation_paths.clear();
        } else {
            prune_inactive_rs_snapshots(session);
            session.local_evidence.push_str(
                "[COMPILE_REVERT_FAILED] Internal inconsistency path: revert did not complete. Episode remains open.\n",
            );
        }

        CompilerVerificationOutcome::NeedsStrategize
    }

    fn handle_compile_execution_fault(
        &self,
        session: &mut EpistemicSession,
        mutated_paths: &[String],
        error_message: &str,
        evidence_checkpoint: usize,
    ) -> CompilerVerificationOutcome {
        let message = format!("[COMPILER_FAULT] {}", error_message);
        self.log(format!("\x1b[1;31m>> [COMPILER CRITIC] {}\x1b[0m", message));

        session.local_evidence.truncate(evidence_checkpoint);
        let decision = session.compile_remediation.classify(false);

        match &decision {
            CompileDecision::RetainForRetry { iteration } => {
                accumulate_active_mutation_paths(session, mutated_paths);
                prune_inactive_rs_snapshots(session);
                session.local_evidence.push_str(&format!(
                    "[COMPILER_FAULT_RETRY] iteration {}/{}\n",
                    iteration, COMPILE_RETRY_BUDGET
                ));
                session.local_evidence.push_str(&message);
                session.local_evidence.push('\n');
            }
            CompileDecision::BudgetExhausted { total_iterations } => {
                accumulate_active_mutation_paths(session, mutated_paths);
                prune_inactive_rs_snapshots(session);
                session.local_evidence.push_str(&format!(
                    "[COMPILER_FAULT_BUDGET_EXHAUSTED] {} failed compiler-verification attempts; mutations were NOT reverted because the compiler did not run.\n",
                    total_iterations
                ));
                session.local_evidence.push_str(&message);
                session.local_evidence.push('\n');
                session.compile_remediation.reset();
            }
            CompileDecision::Success => {
                accumulate_active_mutation_paths(session, mutated_paths);
                prune_inactive_rs_snapshots(session);
                session.local_evidence.push_str(&message);
                session.local_evidence.push('\n');
            }
        }

        CompilerVerificationOutcome::NeedsStrategize
    }
}

fn collect_mutated_compile_paths(
    session: &EpistemicSession,
    mutation_paths: &[String],
    latest_evidence: &str,
) -> Vec<String> {
    let haystack = format!(
        "{}\n{}",
        crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence),
        latest_evidence
    );
    mutation_paths
        .iter()
        .filter(|mp| {
            let mp_norm = norm_path(mp);
            !mp_norm.is_empty() && haystack.lines().any(|l| line_names_mutation_path(l, mp_norm))
        })
        .cloned()
        .collect()
}

fn norm_path(s: &str) -> &str {
    s.trim().trim_start_matches("./")
}

fn line_names_mutation_path(line: &str, mp_norm: &str) -> bool {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::ATOMIC_PATCH_OK) {
        if let (Some(lb), Some(rb)) = (rest.find('['), rest.rfind(']')) {
            if lb < rb {
                return rest[lb + 1..rb]
                    .split(',')
                    .any(|item| norm_path(item.trim().trim_matches('"')) == mp_norm);
            }
        }
        return false;
    }
    let extracted = if let Some(rest) = t
        .strip_prefix(crate::evidence_markers::tag::WRITE_OK)
        .or_else(|| t.strip_prefix(crate::evidence_markers::tag::WRITE_NOOP))
        .or_else(|| t.strip_prefix(crate::evidence_markers::tag::REPLACE_LINES_OK))
    {
        rest.split_whitespace().next()
    } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::DIFF_PATCH_OK) {
        let r = rest.trim();
        r.strip_prefix("Applied changes to ").unwrap_or(r).split_whitespace().next()
    } else if let Some(rest) = t
        .strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
        .or_else(|| t.strip_prefix(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK))
    {
        rest.trim().rsplit_once(':').map(|(pp, _)| pp.trim())
    } else {
        None
    };
    extracted.map(|ep| norm_path(ep) == mp_norm).unwrap_or(false)
}

fn target_package_labels(target: &RustVerificationTarget) -> Vec<String> {
    match target {
        RustVerificationTarget::WorkspacePackages { packages, .. } => packages.clone(),
        RustVerificationTarget::StandaloneFiles { files } => {
            files.iter().map(|f| f.display().to_string()).collect()
        }
        RustVerificationTarget::NoVerificationNeeded => Vec::new(),
    }
}

fn accumulate_active_mutation_paths(session: &mut EpistemicSession, paths: &[String]) {
    for path in paths {
        let norm = norm_path(path).to_string();
        if !norm.is_empty() && !session.active_mutation_paths.contains(&norm) {
            session.active_mutation_paths.push(norm);
        }
    }
}

fn prune_inactive_rs_snapshots(session: &mut EpistemicSession) {
    session.mutation_snapshots.retain(|path, _| {
        !path.ends_with(".rs") || session.active_mutation_paths.contains(path)
    });
}

fn revert_and_audit_paths(session: &EpistemicSession, paths: &[String]) -> bool {
    let mut revert_all_succeeded = true;
    for path in paths {
        let res = match session.mutation_snapshots.get(path) {
            Some(Ok(snap)) => {
                let report = snap.restore_and_verify_no_journal();
                if report.verified {
                    Ok(())
                } else {
                    Err(report.detail)
                }
            }
            Some(Err(e)) => Err(format!("no snapshot: {e}")),
            None => Err("no snapshot recorded".to_string()),
        };
        let ok = res.is_ok();
        if !ok {
            revert_all_succeeded = false;
        }
        let label = if ok { "compiler_revert:ok" } else { "compiler_revert:failed" };
        let detail = match &res {
            Ok(()) => format!("reverted {path}"),
            Err(e) => format!("revert failed for {path}: {e}"),
        };
        if let crate::journal::PersistState::Failed(err) =
            crate::journal::try_append_global_state(crate::journal::audit_event_record(
                "compiler_reconciler",
                label,
                "compiler_gate",
                path,
                0.0,
                &detail,
            ))
        {
            eprintln!("[JOURNAL_PERSIST_FAILED] {}: {}", label, err);
        }
    }
    revert_all_succeeded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::revert::MutationSnapshot;
    use std::path::PathBuf;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!(".reconciler-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn multi_file_retry_accumulates_and_reverts_all_via_snapshots() {
        let dir = Scratch::new();
        let a = dir.0.join("a.rs");
        let b = dir.0.join("b.rs");
        std::fs::write(&a, "fn a() -> i32 { 1 }\n").unwrap();
        std::fs::write(&b, "fn b() -> i32 { 2 }\n").unwrap();

        let mut session = EpistemicSession::new("test");
        session
            .mutation_snapshots
            .insert("a.rs".to_string(), MutationSnapshot::capture_in(&dir.0, "a.rs"));
        std::fs::write(&a, "fn a() -> { broken }\n").unwrap();
        accumulate_active_mutation_paths(&mut session, &["a.rs".to_string()]);

        session
            .mutation_snapshots
            .insert("b.rs".to_string(), MutationSnapshot::capture_in(&dir.0, "b.rs"));
        std::fs::write(&b, "fn b() -> { broken }\n").unwrap();
        accumulate_active_mutation_paths(&mut session, &["b.rs".to_string()]);
        accumulate_active_mutation_paths(&mut session, &["a.rs".to_string()]);
        prune_inactive_rs_snapshots(&mut session);

        assert_eq!(session.active_mutation_paths, vec!["a.rs".to_string(), "b.rs".to_string()]);
        assert!(revert_and_audit_paths(&session, &session.active_mutation_paths));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "fn a() -> i32 { 1 }\n");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "fn b() -> i32 { 2 }\n");
    }

    #[test]
    fn compiler_fault_exhaustion_retains_state_for_rollback_active_mutations() {
        let dir = Scratch::new();
        let a = dir.0.join("a.rs");
        let b = dir.0.join("b.rs");
        std::fs::write(&a, "orig a\n").unwrap();
        std::fs::write(&b, "orig b\n").unwrap();

        let mut session = EpistemicSession::new("test");
        session
            .mutation_snapshots
            .insert("a.rs".to_string(), MutationSnapshot::capture_in(&dir.0, "a.rs"));
        std::fs::write(&a, "broken a\n").unwrap();
        accumulate_active_mutation_paths(&mut session, &["a.rs".to_string()]);

        session
            .mutation_snapshots
            .insert("b.rs".to_string(), MutationSnapshot::capture_in(&dir.0, "b.rs"));
        std::fs::write(&b, "broken b\n").unwrap();
        accumulate_active_mutation_paths(&mut session, &["b.rs".to_string()]);

        for _ in 0..=COMPILE_RETRY_BUDGET {
            let _ = session.compile_remediation.classify(false);
        }
        // Mirrors handle_compile_execution_fault(BudgetExhausted): reset remediation
        // without dropping active_mutation_paths or mutation_snapshots.
        session.compile_remediation.reset();
        prune_inactive_rs_snapshots(&mut session);

        // Matches ignite.rs rollback guard:
        assert!(session.compile_remediation.is_active() || !session.active_mutation_paths.is_empty());
        assert!(CorticalLoop::rollback_active_mutations(&mut session));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "orig a\n");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "orig b\n");
        assert!(session.active_mutation_paths.is_empty());
        assert!(session.mutation_snapshots.is_empty());
    }

    #[test]
    fn prune_inactive_rs_snapshots_preserves_active_rs_and_non_rs() {
        let dir = Scratch::new();
        let a = dir.0.join("a.rs");
        let stale = dir.0.join("stale.rs");
        let cargo = dir.0.join("Cargo.toml");
        std::fs::write(&a, "a\n").unwrap();
        std::fs::write(&stale, "s\n").unwrap();
        std::fs::write(&cargo, "[package]\n").unwrap();

        let mut session = EpistemicSession::new("test");
        session
            .mutation_snapshots
            .insert("a.rs".to_string(), MutationSnapshot::capture_in(&dir.0, "a.rs"));
        session
            .mutation_snapshots
            .insert("stale.rs".to_string(), MutationSnapshot::capture_in(&dir.0, "stale.rs"));
        session
            .mutation_snapshots
            .insert("Cargo.toml".to_string(), MutationSnapshot::capture_in(&dir.0, "Cargo.toml"));
        session.active_mutation_paths.push("a.rs".to_string());

        prune_inactive_rs_snapshots(&mut session);

        assert!(session.mutation_snapshots.contains_key("a.rs"));
        assert!(!session.mutation_snapshots.contains_key("stale.rs"));
        assert!(session.mutation_snapshots.contains_key("Cargo.toml"));
    }
}
