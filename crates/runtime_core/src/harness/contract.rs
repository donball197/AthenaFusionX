//! Completion contracts: typed declarations of what evidence is required
//! before a task can be marked complete.

use serde::{Deserialize, Serialize};

use super::evidence::{EvidenceKind, EvidenceRecord};

/// A single piece of evidence that must be present for completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvidenceRequirement {
    /// A file must have been written.
    FileWritten { path: String },
    /// A file must have been read.
    FileRead { path: String },
    /// A command matching `pattern` must have succeeded.
    CommandPassed { pattern: String },
    /// A command matching `pattern` must have been executed (any outcome).
    CommandExecuted { pattern: String },
    /// Python conformance must have passed for a file.
    ConformancePassed { path: String },
    /// Any one of the inner requirements must be satisfied.
    AnyOf(Vec<EvidenceRequirement>),
    /// All inner requirements must be satisfied.
    AllOf(Vec<EvidenceRequirement>),
}

/// Risk classification for the task — determines verification strictness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskTier {
    /// Normal task: evidence from current or fresh sources is acceptable.
    Standard,
    /// Elevated risk: prefer fresh evidence; stale is flagged but accepted.
    Elevated,
    /// Critical: only fresh evidence from the current turn is acceptable.
    Critical,
}

/// The contract that must be satisfied before a task can be marked complete.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionContract {
    /// Evidence requirements that must all be satisfied.
    pub required: Vec<EvidenceRequirement>,
    /// Risk classification.
    pub risk_tier: RiskTier,
    /// If true, reject stale evidence for `Standard` and above.
    pub require_fresh: bool,
}

impl CompletionContract {
    /// Convenience constructor for a standard contract.
    pub fn standard(required: Vec<EvidenceRequirement>) -> Self {
        Self {
            required,
            risk_tier: RiskTier::Standard,
            require_fresh: false,
        }
    }

    /// Convenience constructor for a critical contract.
    pub fn critical(required: Vec<EvidenceRequirement>) -> Self {
        Self {
            required,
            risk_tier: RiskTier::Critical,
            require_fresh: true,
        }
    }
}

/// Check if a single requirement is satisfied by the evidence log.
pub fn requirement_satisfied(req: &EvidenceRequirement, evidence: &[EvidenceRecord]) -> bool {
    match req {
        EvidenceRequirement::FileWritten { path } => evidence.iter().any(|e| {
            matches!(&e.kind, EvidenceKind::FileWritten { path: p } if p == path)
                || (matches!(&e.kind, EvidenceKind::LegacyMarker { .. })
                    && e.raw_marker.contains("[WRITE_OK]")
                    && e.raw_marker.contains(path.as_str()))
        }),
        EvidenceRequirement::FileRead { path } => evidence.iter().any(|e| {
            matches!(&e.kind, EvidenceKind::FileRead { path: p } if p == path)
                || (matches!(&e.kind, EvidenceKind::LegacyMarker { .. })
                    && e.raw_marker.contains("[READ_OK]")
                    && e.raw_marker.contains(path.as_str()))
        }),
        EvidenceRequirement::CommandPassed { pattern } => evidence.iter().any(|e| {
            matches!(&e.kind, EvidenceKind::CommandPassed { pattern: p } if p.contains(pattern.as_str()))
                || (matches!(&e.kind, EvidenceKind::LegacyMarker { .. })
                    && e.raw_marker.contains("[COMMAND_PASSED]")
                    && e.raw_marker.contains(pattern.as_str()))
        }),
        EvidenceRequirement::CommandExecuted { pattern } => evidence.iter().any(|e| {
            matches!(&e.kind, EvidenceKind::CommandExecuted { command: c } if c.contains(pattern.as_str()))
                || (matches!(&e.kind, EvidenceKind::LegacyMarker { .. })
                    && e.raw_marker.contains(pattern.as_str()))
        }),
        EvidenceRequirement::ConformancePassed { path } => evidence.iter().any(|e| {
            matches!(&e.kind, EvidenceKind::ConformancePassed { path: p } if p == path)
        }),
        EvidenceRequirement::AnyOf(reqs) => {
            reqs.iter().any(|r| requirement_satisfied(r, evidence))
        }
        EvidenceRequirement::AllOf(reqs) => {
            reqs.iter().all(|r| requirement_satisfied(r, evidence))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::evidence::{EvidenceRecord, Freshness};

    fn file_written_evidence(path: &str) -> EvidenceRecord {
        EvidenceRecord::new(
            1,
            EvidenceKind::FileWritten { path: path.to_string() },
            None,
            format!("wrote {path}"),
            format!("[WRITE_OK] {path}"),
            Freshness::Fresh,
        )
    }

    fn legacy_evidence(marker: &str) -> EvidenceRecord {
        EvidenceRecord::new(
            1,
            EvidenceKind::LegacyMarker { marker: marker.to_string() },
            None,
            marker,
            marker,
            Freshness::Current,
        )
    }

    #[test]
    fn file_written_satisfied() {
        let ev = vec![file_written_evidence("test.py")];
        let req = EvidenceRequirement::FileWritten { path: "test.py".into() };
        assert!(requirement_satisfied(&req, &ev));
    }

    #[test]
    fn file_written_not_satisfied() {
        let ev = vec![file_written_evidence("other.py")];
        let req = EvidenceRequirement::FileWritten { path: "test.py".into() };
        assert!(!requirement_satisfied(&req, &ev));
    }

    #[test]
    fn legacy_write_marker_satisfies_file_written() {
        let ev = vec![legacy_evidence("[WRITE_OK] test.py")];
        let req = EvidenceRequirement::FileWritten { path: "test.py".into() };
        assert!(requirement_satisfied(&req, &ev));
    }

    #[test]
    fn legacy_read_marker_satisfies_file_read() {
        let ev = vec![legacy_evidence("[READ_OK] src/main.rs")];
        let req = EvidenceRequirement::FileRead { path: "src/main.rs".into() };
        assert!(requirement_satisfied(&req, &ev));
    }

    #[test]
    fn any_of_satisfied_by_one() {
        let ev = vec![file_written_evidence("a.py")];
        let req = EvidenceRequirement::AnyOf(vec![
            EvidenceRequirement::FileWritten { path: "a.py".into() },
            EvidenceRequirement::FileWritten { path: "b.py".into() },
        ]);
        assert!(requirement_satisfied(&req, &ev));
    }

    #[test]
    fn all_of_requires_all() {
        let ev = vec![file_written_evidence("a.py")];
        let req = EvidenceRequirement::AllOf(vec![
            EvidenceRequirement::FileWritten { path: "a.py".into() },
            EvidenceRequirement::FileWritten { path: "b.py".into() },
        ]);
        assert!(!requirement_satisfied(&req, &ev));
    }

    #[test]
    fn standard_contract_constructor() {
        let c = CompletionContract::standard(vec![]);
        assert_eq!(c.risk_tier, RiskTier::Standard);
        assert!(!c.require_fresh);
    }

    #[test]
    fn critical_contract_constructor() {
        let c = CompletionContract::critical(vec![]);
        assert_eq!(c.risk_tier, RiskTier::Critical);
        assert!(c.require_fresh);
    }
}
