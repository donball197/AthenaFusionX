mod conditions;
mod provenance;

#[cfg(test)]
mod tests;

pub(crate) use conditions::write_path_contract_met;
pub use provenance::{
    conformance_passed_and_current, verify_lineage_provenance, verify_lineage_provenance_legacy,
};

use crate::completion_engine::CompletionCondition;
use conditions::contract_condition_met;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutcomeAssessment {
    pub success_probability: f32,
    pub deviation_score: f32,
    pub confidence_delta: f32,
    pub lessons: Vec<String>,
}

pub struct OutcomeVerifier;

impl OutcomeVerifier {
    pub fn evaluate(expected: &str, observed: &str) -> OutcomeAssessment {
        let success = if expected == observed { 1.0 } else { 0.5 };
        OutcomeAssessment {
            success_probability: success,
            deviation_score: 1.0 - success,
            confidence_delta: success - 0.5,
            lessons: vec![format!("Expected: {} Observed: {}", expected, observed)],
        }
    }

    /// ⚡ STRICT TYPED CONTRACT VERIFICATION
    /// Replaces the blind-scan string matching with actual condition enforcement.
    fn evaluate_contract(
        local_evidence: &str,
        belief_score: f32,
        conditions: &[CompletionCondition],
    ) -> Result<(), String> {
        // FAIL CLOSED: an empty contract authorizes nothing. Universal
        // quantification over zero conditions is vacuously true and would let
        // an unrecognized mission authorize itself.
        if conditions.is_empty() {
            return Err("empty completion contract is never satisfied".to_string());
        }

        // Former "telemetry overrides all else" branch removed. External
        // proof, when implemented, must be an ADDITIONAL contract condition
        // rather than a substitution for the declared conditions.

        // Untargeted/generic markers must come from this node's own execution,
        // never from inherited DAG lineage blocks.
        let own_evidence = crate::evidence_markers::own_evidence(local_evidence);

        // EVIDENCE SCOPE: marker-bound conditions require evidence from
        // THIS node's own execution (own_evidence). Path-bound conditions
        // may also accept inherited lineage evidence. Guarded by
        // incident_regressions::incident_2.

        // 2. Strictly verify that EVERY condition in the contract is met
        for cond in conditions {
            if !contract_condition_met(cond, local_evidence, &own_evidence, belief_score) {
                return Err(format!("Contract condition {:?} not met in evidence.", cond));
            }
        }

        Ok(())
    }

    /// Single boolean completion-authorization boundary.
    pub fn mission_completion_authorized(
        local_evidence: &str,
        belief_score: f32,
        conditions: &[CompletionCondition],
    ) -> bool {
        Self::evaluate_contract(local_evidence, belief_score, conditions).is_ok()
    }

    /// Diagnostic helper: names each contract condition that is NOT yet
    /// satisfied. Backs actionable HALT-rejection logging.
    pub fn unmet_conditions(
        local_evidence: &str,
        belief_score: f32,
        conditions: &[CompletionCondition],
    ) -> Vec<String> {
        conditions
            .iter()
            .filter(|cond| {
                !Self::mission_completion_authorized(
                    local_evidence,
                    belief_score,
                    std::slice::from_ref(*cond),
                )
            })
            .map(|cond| format!("{:?}", cond))
            .collect()
    }

    /// Physical evidence authorizes completion; belief only ranks hypotheses.
    /// Returns true when every non-MinBeliefScore condition is met.
    ///
    /// Opt-in strict mode: set `NEXUS_ENFORCE_MIN_BELIEF=1` to also require
    /// any declared `MinBeliefScore` (closes the physical-completion bypass).
    pub fn physical_contract_satisfied(
        local_evidence: &str,
        belief_score: f32,
        conditions: &[CompletionCondition],
    ) -> bool {
        let unmet = Self::unmet_conditions(local_evidence, belief_score, conditions);
        if unmet.is_empty() {
            return true;
        }
        let only_belief = unmet.iter().all(|s| s.contains("MinBeliefScore"));
        if only_belief && std::env::var("NEXUS_ENFORCE_MIN_BELIEF").as_deref() != Ok("1") {
            return true;
        }
        false
    }
}
