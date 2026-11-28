//! Pure verification function: check evidence against a completion contract.

use super::contract::{requirement_satisfied, CompletionContract, RiskTier};
use super::evidence::{EvidenceRecord, Freshness};

/// Verify that the evidence log satisfies the completion contract.
///
/// Returns `Ok(())` when all requirements are met, or `Err(Vec<String>)`
/// with one human-readable error per unsatisfied requirement.
pub fn verify(contract: &CompletionContract, evidence: &[EvidenceRecord]) -> Result<(), Vec<String>> {
    let mut errors: Vec<String> = Vec::new();

    // Check each required piece of evidence.
    for req in &contract.required {
        if !requirement_satisfied(req, evidence) {
            errors.push(format!(
                "Missing required evidence: {:?}",
                req
            ));
        }
    }

    // Risk-tier freshness enforcement.
    match contract.risk_tier {
        RiskTier::Critical if contract.require_fresh => {
            for e in evidence {
                if e.fresh == Freshness::Stale {
                    errors.push(format!(
                        "Stale evidence not allowed for Critical task: {}",
                        e.summary
                    ));
                }
            }
        }
        RiskTier::Elevated if contract.require_fresh => {
            let stale_count = evidence
                .iter()
                .filter(|e| e.fresh == Freshness::Stale)
                .count();
            if stale_count > 0 {
                // Warn but don't block — Elevated is softer than Critical.
                // These are informational, not hard failures.
            }
        }
        _ => {}
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::contract::{EvidenceRequirement, RiskTier};
    use crate::harness::evidence::{EvidenceKind, EvidenceRecord, Freshness};

    fn make_evidence(kind: EvidenceKind, marker: &str, fresh: Freshness) -> EvidenceRecord {
        EvidenceRecord::new(1, kind, None, marker, marker, fresh)
    }

    fn full_contract() -> CompletionContract {
        CompletionContract {
            required: vec![
                EvidenceRequirement::FileWritten { path: "test.py".into() },
                EvidenceRequirement::CommandPassed { pattern: "pytest".into() },
            ],
            risk_tier: RiskTier::Standard,
            require_fresh: false,
        }
    }

    #[test]
    fn verify_passes_with_all_evidence() {
        let evidence = vec![
            make_evidence(
                EvidenceKind::FileWritten { path: "test.py".into() },
                "[WRITE_OK] test.py",
                Freshness::Fresh,
            ),
            make_evidence(
                EvidenceKind::CommandPassed { pattern: "pytest test.py".into() },
                "[COMMAND_PASSED] pytest test.py",
                Freshness::Fresh,
            ),
        ];
        assert!(verify(&full_contract(), &evidence).is_ok());
    }

    #[test]
    fn verify_fails_with_missing_evidence() {
        let evidence = vec![make_evidence(
            EvidenceKind::FileWritten { path: "test.py".into() },
            "[WRITE_OK] test.py",
            Freshness::Fresh,
        )];
        let result = verify(&full_contract(), &evidence);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("pytest"));
    }

    #[test]
    fn verify_fails_with_empty_evidence() {
        let result = verify(&full_contract(), &[]);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn critical_contract_rejects_stale_evidence() {
        let contract = CompletionContract::critical(vec![
            EvidenceRequirement::FileWritten { path: "test.py".into() },
        ]);
        let evidence = vec![make_evidence(
            EvidenceKind::FileWritten { path: "test.py".into() },
            "[WRITE_OK] test.py",
            Freshness::Stale,
        )];
        let result = verify(&contract, &evidence);
        assert!(result.is_err());
    }

    #[test]
    fn critical_contract_accepts_fresh_evidence() {
        let contract = CompletionContract::critical(vec![
            EvidenceRequirement::FileWritten { path: "test.py".into() },
        ]);
        let evidence = vec![make_evidence(
            EvidenceKind::FileWritten { path: "test.py".into() },
            "[WRITE_OK] test.py",
            Freshness::Fresh,
        )];
        assert!(verify(&contract, &evidence).is_ok());
    }

    #[test]
    fn standard_contract_accepts_stale_evidence() {
        let evidence = vec![
            make_evidence(
                EvidenceKind::FileWritten { path: "test.py".into() },
                "[WRITE_OK] test.py",
                Freshness::Stale,
            ),
            make_evidence(
                EvidenceKind::CommandPassed { pattern: "pytest test.py".into() },
                "[COMMAND_PASSED] pytest test.py",
                Freshness::Stale,
            ),
        ];
        assert!(verify(&full_contract(), &evidence).is_ok());
    }

    #[test]
    fn legacy_markers_work_for_verification() {
        let evidence = vec![
            make_evidence(
                EvidenceKind::LegacyMarker { marker: "[WRITE_OK] test.py".into() },
                "[WRITE_OK] test.py",
                Freshness::Fresh,
            ),
            make_evidence(
                EvidenceKind::LegacyMarker { marker: "[COMMAND_PASSED] pytest".into() },
                "[COMMAND_PASSED] pytest",
                Freshness::Fresh,
            ),
        ];
        assert!(verify(&full_contract(), &evidence).is_ok());
    }
}
