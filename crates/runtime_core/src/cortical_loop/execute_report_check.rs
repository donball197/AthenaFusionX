//! Post-execution PATH_NOT_FOUND belief updates and Phase 3 report verification.

use super::*;

impl CorticalLoop {
    pub(super) fn record_path_not_found_belief(
        session: &mut EpistemicSession,
        latest_evidence: &str,
    ) {
        // If an action failed with PATH_NOT_FOUND, prevent re-attempting that path.
        //
        // GUARD: this must not fire on evidence that IS a successful recon
        // result (e.g. SearchMemory/SearchCode/Read _OK] markers). Retrieved
        // document content can legitimately contain the literal string
        // "PATH_NOT_FOUND" as prose (e.g. an audit doc describing this
        // codebase's own error markers) without the action itself having
        // failed. Confirmed root cause of a false -0.90 Contradicts edge
        // permanently poisoning belief on a genuinely successful
        // SearchMemory hit (see BELIEF TRACE: edges=3->4, delta -0.85).
        let starts_with_success_marker = {
            let trimmed = latest_evidence.trim_start();
            trimmed.starts_with('[')
                && trimmed
                    .split(']')
                    .next()
                    .map(|m| m.trim_start_matches('[').ends_with("_OK"))
                    .unwrap_or(false)
        };

        if latest_evidence.contains("PATH_NOT_FOUND") && !starts_with_success_marker {
            if let Some(h_id) = session.best_hypothesis_id {
                let obj_lower = session.contract.objective.to_lowercase();
                let is_existence_check = obj_lower.contains("check for")
                    || obj_lower.contains("check whether")
                    || obj_lower.contains("legacy")
                    || obj_lower.contains("exists")
                    || obj_lower.contains("existence");

                if is_existence_check {
                    // Absence is the desired evidence for an existence-check objective.
                    let obs_id = session.graph.add_node(
                        NodeKind::Observation,
                        "[PATH_DOES_NOT_EXIST] Confirmed absence — this satisfies an existence-check objective. Do not retry the path; proceed with remaining required actions.",
                        1.0,
                        95,
                    );
                    // Prefer Supports if available; otherwise the observation alone is enough.
                    session.graph.add_edge(obs_id, h_id, EdgeRelation::Supports, 0.60);
                    session.graph.propagate_beliefs();
                } else {
                    let obs_id = session.graph.add_node(
                        NodeKind::Observation,
                        "[PATH_DOES_NOT_EXIST] The requested path does not exist on disk. Do NOT attempt to read it again. Proceed directly to synthesis with the data you already have.",
                        1.0,
                        95,
                    );
                    session.graph.add_edge(obs_id, h_id, EdgeRelation::Contradicts, 0.90);
                    session.graph.propagate_beliefs();
                }
            }
        }
    }

    pub(super) async fn report_write_consistency_gate(
        &self,
        session: &mut EpistemicSession,
        mutation_paths: &[String],
        pre_write_corpus: &str,
        latest_evidence: &str,
    ) -> Option<CortexState> {
        // PHASE 3: Content-consistency check for written report artifacts.
        // Runs even under `read_only = true` (required report writes are exempted
        // from READ-ONLY VIOLATION and must still be symbol-grounded).
        if latest_evidence.contains(crate::evidence_markers::tag::WRITE_OK)
            || latest_evidence.contains(crate::evidence_markers::tag::WRITE_NOOP)
        {
            // Prevents fabricated reports from satisfying WritePathAcquired.
            let allow_obj = !session.contract.conditions.iter().any(|c| {
                use crate::completion_engine::CompletionCondition as CC;
                matches!(
                    c,
                    CC::ReadMarkerAcquired
                        | CC::ReadPathAcquired { .. }
                        | CC::ReadFullPathAcquired { .. }
                        | CC::ReadFunctionMarkerAcquired { .. }
                        | CC::SearchMarkerAcquired
                        | CC::SearchTermAcquired { .. }
                        | CC::SearchCheckedAcquired { .. }
                        | CC::SourceCodeEvidenceRequired
                        | CC::CommandMarkerAcquired
                        | CC::CommandExecutionVerified { .. }
                )
            });
            let mut report_failures: Vec<(String, Vec<String>)> = Vec::new();
            for p in mutation_paths
                .iter()
                .filter(|p| crate::cortical::halt_claims::is_report_artifact(p))
            {
                if let Ok(content) = tokio::fs::read_to_string(p).await {
                    let bad = crate::cortical::halt_claims::write_report_unverified_symbols(
                        p,
                        &content,
                        pre_write_corpus,
                        &session.contract.objective,
                        allow_obj,
                    );
                    if !bad.is_empty() {
                        report_failures.push((p.clone(), bad));
                    }
                }
            }
            if !report_failures.is_empty() {
                for (p, bad) in &report_failures {
                    let msg = format!(
                        "[WRITE_CONFORMANCE_FAILED] Report `{}` cites symbol(s) never observed in READ_OK/evidence: {}. Read the defining source file(s) before citing those symbols, or remove unverified claims.",
                        p,
                        bad.join(", ")
                    );
                    self.log(format!("\x1b[1;31m>> [REPORT CONSISTENCY] {}\x1b[0m", msg));
                    let mut kept = String::new();
                    for line in session.local_evidence.lines() {
                        let drop = ((line.contains(crate::evidence_markers::tag::WRITE_OK)
                            || line.contains(crate::evidence_markers::tag::WRITE_NOOP))
                            && line.contains(p.as_str()))
                            || line.trim() == format!("[WRITE_ACCEPTED] {}", p);
                        if !drop {
                            kept.push_str(line);
                            kept.push('\n');
                        }
                    }
                    session.local_evidence = kept;
                    session.local_evidence.push_str(&msg);
                    session.local_evidence.push('\n');
                    for rec in session.typed_evidence.iter_mut() {
                        if rec.kind == crate::evidence_adapter::TypedEvidenceKind::Write
                            && rec
                                .evidence
                                .target
                                .as_ref()
                                .is_some_and(|t| crate::evidence_paths::paths_equivalent(&t.0, p))
                        {
                            rec.evidence.success = false;
                            rec.reliability = 0.0;
                        }
                    }
                }
                return Some(CortexState::Strategize);
            }

            // P0-b: every gate above passed. Mark each written path ACCEPTED.
            for p in mutation_paths.iter().filter(|p| !p.is_empty() && !p.contains(' ')) {
                let tag = format!("[WRITE_ACCEPTED] {}", p);
                if !session.local_evidence.lines().any(|l| l.trim() == tag) {
                    session.local_evidence.push_str(&tag);
                    session.local_evidence.push('\n');
                }
            }
        }
        None
    }
}
