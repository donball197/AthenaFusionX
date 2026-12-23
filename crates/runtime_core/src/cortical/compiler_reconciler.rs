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
        // Only verify (and, on exhaustion, revert) paths that a write/patch
        // marker actually names as an exact path token.
        let haystack = format!(
            "{}\n{}",
            crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence),
            latest_evidence.as_str()
        );
        fn norm(s: &str) -> &str {
            s.trim().trim_start_matches("./")
        }
        let line_names_path = |line: &str, mp_norm: &str| -> bool {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::ATOMIC_PATCH_OK) {
                if let (Some(lb), Some(rb)) = (rest.find('['), rest.rfind(']')) {
                    if lb < rb {
                        return rest[lb + 1..rb]
                            .split(',')
                            .any(|item| norm(item.trim().trim_matches('"')) == mp_norm);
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
            extracted.map(|ep| norm(ep) == mp_norm).unwrap_or(false)
        };
        let mutated_paths: Vec<String> = mutation_paths
            .iter()
            .filter(|mp| {
                let mp_norm = norm(mp);
                !mp_norm.is_empty() && haystack.lines().any(|l| line_names_path(l, mp_norm))
            })
            .cloned()
            .collect();
        if mutated_paths.is_empty() {
            self.log(
                "\x1b[36m>> [COMPILER CRITIC] No write/patch markers name these paths; skipping compile verification.\x1b[0m"
                    .to_string(),
            );
            return Ok(CompilerVerificationOutcome::Passed);
        }
        self.log(
            "\x1b[36m>> [COMPILER CRITIC] Resolving mutated Rust package(s) via cargo metadata...\x1b[0m"
                .to_string(),
        );

        let target = match CompilerGate::resolve_target(&mutated_paths).await {
            Ok(target) => target,
            Err(error) => {
                let message = format!("[COMPILER_FAULT] {}", error);
                self.log(format!("\x1b[1;31m>> [COMPILER CRITIC] {}\x1b[0m", message));
                session.local_evidence.truncate(evidence_checkpoint);
                session.local_evidence.push_str(&message);
                session.local_evidence.push('\n');
                return Ok(CompilerVerificationOutcome::NeedsStrategize);
            }
        };

        let packages = match &target {
            RustVerificationTarget::WorkspacePackages { packages, .. } => packages.clone(),
            RustVerificationTarget::StandaloneFiles { files } => {
                files.iter().map(|f| f.display().to_string()).collect()
            }
            RustVerificationTarget::NoVerificationNeeded => Vec::new(),
        };

        self.log(format!(
            "\x1b[36m>> [COMPILER CRITIC] Verification target(s): {}\x1b[0m",
            if packages.is_empty() { "none".to_string() } else { packages.join(", ") }
        ));

        match &target {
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

        let compile_result = CompilerGate::verify_target(&target).await;

        match compile_result {
            CompilerGateResult::Success { success_marker, targets_checked: _ } => {
                session.compile_remediation.reset();

                let mut success_evidence = String::new();
                success_evidence.push('\n');
                success_evidence.push_str(&success_marker);

                latest_evidence.push_str(&success_evidence);
                session.local_evidence.push_str(&success_evidence);

                self.log(
                    "\x1b[32m>> [COMPILER CRITIC] Physical compiler verification OK. Proceeding to LLM Evaluator.\x1b[0m"
                        .to_string(),
                );
                Ok(CompilerVerificationOutcome::Passed)
            }

            CompilerGateResult::CompilationFailed {
                error_preview: err_preview,
                failed_targets,
            } => {
                self.log(format!(
                    ">> [COMPILER CRITIC] failed_targets={:?} (ef guard)",
                    failed_targets
                ));
                if crate::cortical::contract_advance::
                    is_expected_failure_remediation(
                        &session.contract.conditions,
                        &session.contract.objective,
                        &failed_targets,
                    )
                    || crate::cortical::contract_advance::is_expected_failure_remediation(
                        &session.contract.conditions,
                        &session.mission,
                        &failed_targets,
                    )
                {
                    self.log(
                        "\x1b[1;33m>> [COMPILER CRITIC] Expected-failure contract; skipping remediation.\x1b[0m"
                            .to_string(),
                    );
                    let mut ev = String::from(
                        "[EXPECTED_COMPILE_ERROR]\n");
                    ev.push_str(&err_preview);
                    ev.push('\n');
                    session.local_evidence.push_str(&ev);
                    latest_evidence.push_str(&ev);
                    return Ok(CompilerVerificationOutcome::Passed);
                }
                let decision = session.compile_remediation.classify(false);

                match &decision {
                    CompileDecision::RetainForRetry { iteration } => {
                        session.active_mutation_paths = mutated_paths.clone();
                        self.log(format!(
                            "\x1b[1;33m>> [COMPILER CRITIC] Physical compile verification FAILED (iteration {}/{}). Retaining mutation; feeding diagnostic to strategist.\x1b[0m",
                            iteration,
                            COMPILE_RETRY_BUDGET
                        ));

                        if let Some(evidence) =
                            format_compile_failure_evidence(&decision, &packages, &err_preview)
                        {
                            session.local_evidence.push_str(&evidence);
                        }

                        Ok(CompilerVerificationOutcome::NeedsStrategize)
                    }

                    CompileDecision::BudgetExhausted { total_iterations } => {
                        self.log(format!(
                            "\x1b[1;31m>> [COMPILER CRITIC] Compile-fail retry budget exhausted after {} iterations. Reverting mutations.\x1b[0m",
                            total_iterations
                        ));

                        let mut revert_all_succeeded = true;
                        for path in &mutated_paths {
                            let res = crate::revert::revert_mutation_path(path);
                            let ok = res.is_ok();
                            if !ok {
                                revert_all_succeeded = false;
                            }
                            let label =
                                if ok { "compiler_revert:ok" } else { "compiler_revert:failed" };
                            let detail = match &res {
                                Ok(()) => format!("reverted {path}"),
                                Err(e) => format!("revert failed for {path}: {e}"),
                            };
                            if let crate::journal::PersistState::Failed(err) =
                                crate::journal::try_append_global_state(
                                    crate::journal::audit_event_record(
                                        "compiler_reconciler",
                                        label,
                                        "compiler_gate",
                                        path,
                                        0.0,
                                        &detail,
                                    ),
                                )
                            {
                                eprintln!("[JOURNAL_PERSIST_FAILED] {}: {}", label, err);
                            }
                        }

                        session.local_evidence.truncate(evidence_checkpoint);

                        if let Some(evidence) =
                            format_compile_failure_evidence(&decision, &packages, &err_preview)
                        {
                            session.local_evidence.push_str(&evidence);
                        }
                        session.local_evidence.push('\n');

                        if revert_all_succeeded {
                            session.compile_remediation.reset();
                            session.active_mutation_paths.clear();
                        } else {
                            session.local_evidence.push_str(
                                "[COMPILE_REVERT_FAILED] One or more `git checkout` reverts did not succeed. Source may still be broken. The remediation episode remains open.\n",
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

                        Ok(CompilerVerificationOutcome::NeedsStrategize)
                    }

                    CompileDecision::Success => {
                        self.log(
                            "\x1b[1;31m>> [COMPILER CRITIC] Internal inconsistency: Success decision on failed compile. Treating as exhaustion.\x1b[0m"
                                .to_string(),
                        );

                        let mut revert_all_succeeded = true;
                        for path in &mutated_paths {
                            let res = crate::revert::revert_mutation_path(path);
                            let ok = res.is_ok();
                            if !ok {
                                revert_all_succeeded = false;
                            }
                            let label =
                                if ok { "compiler_revert:ok" } else { "compiler_revert:failed" };
                            let detail = match &res {
                                Ok(()) => format!("reverted {path}"),
                                Err(e) => format!("revert failed for {path}: {e}"),
                            };
                            if let crate::journal::PersistState::Failed(err) =
                                crate::journal::try_append_global_state(
                                    crate::journal::audit_event_record(
                                        "compiler_reconciler",
                                        label,
                                        "compiler_gate",
                                        path,
                                        0.0,
                                        &detail,
                                    ),
                                )
                            {
                                eprintln!("[JOURNAL_PERSIST_FAILED] {}: {}", label, err);
                            }
                        }

                        session.local_evidence.truncate(evidence_checkpoint);
                        session.local_evidence.push_str(&format!(
                            "[COMPILE_FAIL] Physical compiler verification failed (internal inconsistency path; reverted={}).\n{}\n",
                            revert_all_succeeded, err_preview
                        ));

                        if revert_all_succeeded {
                            session.compile_remediation.reset();
                            session.active_mutation_paths.clear();
                        } else {
                            session.local_evidence.push_str(
                                "[COMPILE_REVERT_FAILED] Internal inconsistency path: revert did not complete. Episode remains open.\n",
                            );
                        }

                        Ok(CompilerVerificationOutcome::NeedsStrategize)
                    }
                }
            }

            CompilerGateResult::ExecutionFault { error_message } => {
                let message = format!("[COMPILER_FAULT] {}", error_message);

                self.log(format!("\x1b[1;31m>> [COMPILER CRITIC] {}\x1b[0m", message));

                session.local_evidence.truncate(evidence_checkpoint);

                let decision = session.compile_remediation.classify(false);

                match &decision {
                    CompileDecision::RetainForRetry { iteration } => {
                        session.active_mutation_paths = mutated_paths.clone();

                        session.local_evidence.push_str(&format!(
                            "[COMPILER_FAULT_RETRY] iteration {}/{}\n",
                            iteration, COMPILE_RETRY_BUDGET
                        ));
                        session.local_evidence.push_str(&message);
                        session.local_evidence.push('\n');

                        Ok(CompilerVerificationOutcome::NeedsStrategize)
                    }

                    CompileDecision::BudgetExhausted { total_iterations } => {
                        session.local_evidence.push_str(&format!(
                            "[COMPILER_FAULT_BUDGET_EXHAUSTED] {} failed compiler-verification attempts; mutations were NOT reverted because the compiler did not run.\n",
                            total_iterations
                        ));
                        session.local_evidence.push_str(&message);
                        session.local_evidence.push('\n');

                        session.compile_remediation.reset();
                        session.active_mutation_paths.clear();

                        Ok(CompilerVerificationOutcome::NeedsStrategize)
                    }

                    CompileDecision::Success => {
                        session.local_evidence.push_str(&message);
                        session.local_evidence.push('\n');
                        Ok(CompilerVerificationOutcome::NeedsStrategize)
                    }
                }
            }
        }
    }
}
