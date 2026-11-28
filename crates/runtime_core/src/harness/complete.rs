//! Task completion gate: verify evidence before allowing completion.

use super::task::{Task, TaskStatus};
use super::verifier::verify;

/// Attempt to complete a task by verifying its evidence against its contract.
///
/// On success: sets `status = Completed` and returns `Ok(())`.
/// On failure: sets `status = Blocked` and returns `Err(Vec<String>)`
/// with one error per unmet requirement.
///
/// These errors should be fed back into the strategist prompt as
/// structured critique evidence so the next cognitive turn knows
/// exactly what is missing.
pub fn try_complete(task: &mut Task) -> Result<(), Vec<String>> {
    match verify(&task.contract, &task.evidence) {
        Ok(()) => {
            task.status = TaskStatus::Completed;
            Ok(())
        }
        Err(errors) => {
            task.status = TaskStatus::Blocked;
            Err(errors)
        }
    }
}

/// Force-fail a task (e.g. after a fatal error that cannot be recovered).
pub fn mark_failed(task: &mut Task, reason: &str) {
    task.status = TaskStatus::Failed;
    task.add_evidence(crate::harness::evidence::EvidenceRecord::new(
        0,
        crate::harness::evidence::EvidenceKind::CommandFailed {
            pattern: reason.to_string(),
        },
        Some(task.id.clone()),
        format!("Task failed: {reason}"),
        format!("[TASK_FAILED] {reason}"),
        crate::harness::evidence::Freshness::Fresh,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::contract::{CompletionContract, EvidenceRequirement};
    use crate::harness::evidence::{EvidenceKind, EvidenceRecord, Freshness};

    fn task_with_contract() -> Task {
        let contract = CompletionContract::standard(vec![
            EvidenceRequirement::FileWritten { path: "test.py".into() },
            EvidenceRequirement::CommandPassed { pattern: "pytest".into() },
        ]);
        Task::new("test_task", contract)
    }

    #[test]
    fn try_complete_fails_without_evidence() {
        let mut task = task_with_contract();
        let result = try_complete(&mut task);
        assert!(result.is_err());
        assert_eq!(task.status, TaskStatus::Blocked);
        let errors = result.unwrap_err();
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn try_complete_passes_with_all_evidence() {
        let mut task = task_with_contract();
        task.add_evidence(EvidenceRecord::new(
            1,
            EvidenceKind::FileWritten { path: "test.py".into() },
            None,
            "wrote test.py",
            "[WRITE_OK] test.py",
            Freshness::Fresh,
        ));
        task.add_evidence(EvidenceRecord::new(
            2,
            EvidenceKind::CommandPassed { pattern: "pytest test.py".into() },
            None,
            "pytest passed",
            "[COMMAND_PASSED] pytest test.py",
            Freshness::Fresh,
        ));
        let result = try_complete(&mut task);
        assert!(result.is_ok());
        assert_eq!(task.status, TaskStatus::Completed);
    }

    #[test]
    fn try_complete_partial_evidence_reports_what_is_missing() {
        let mut task = task_with_contract();
        task.add_evidence(EvidenceRecord::new(
            1,
            EvidenceKind::FileWritten { path: "test.py".into() },
            None,
            "wrote test.py",
            "[WRITE_OK] test.py",
            Freshness::Fresh,
        ));
        let result = try_complete(&mut task);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("pytest"), "should name the missing evidence");
    }

    #[test]
    fn mark_failed_sets_status_and_evidence() {
        let mut task = task_with_contract();
        mark_failed(&mut task, "fatal error in cortex");
        assert_eq!(task.status, TaskStatus::Failed);
        assert_eq!(task.evidence.len(), 1);
    }

    #[test]
    fn legacy_markers_allow_completion() {
        let contract = CompletionContract::standard(vec![
            EvidenceRequirement::FileWritten { path: "report.md".into() },
        ]);
        let mut task = Task::new("legacy", contract);
        task.add_evidence(EvidenceRecord::new(
            1,
            EvidenceKind::LegacyMarker {
                marker: "[WRITE_OK] report.md".into(),
            },
            None,
            "legacy write",
            "[WRITE_OK] report.md",
            Freshness::Fresh,
        ));
        assert!(try_complete(&mut task).is_ok());
    }
}
