// crates/runtime_core/src/cortical/terminal_gate.rs

use crate::cognition::epistemic_session::EpistemicSession;
use crate::completion_engine::SubgoalContract;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionArchetype {
    AuditOnly,
    AuditToReportFile,
    CodeAndTests,
    PatchAndVerify,
}

pub fn classify_archetype(c: &SubgoalContract) -> MissionArchetype {
    let all_reports = !c.required_artifact_paths.is_empty()
        && c.required_artifact_paths
            .iter()
            .all(|a| crate::cortical::halt_claims::is_report_artifact(&a.path));
    if all_reports {
        MissionArchetype::AuditToReportFile
    } else if c.read_only || (!c.is_mutation_task && c.required_artifact_paths.is_empty()) {
        MissionArchetype::AuditOnly
    } else if c.is_mutation_task && c.required_artifact_paths.is_empty() {
        MissionArchetype::PatchAndVerify
    } else {
        MissionArchetype::CodeAndTests
    }
}

fn mutation_line_matches_path(line: &str, target: &str) -> bool {
    let t = line.trim_start();
    let cand = if let Some(r) = t.strip_prefix(crate::evidence_markers::tag::WRITE_OK) {
        let r = r.trim();
        r.strip_prefix("Successfully synthesized and wrote report to ").unwrap_or(r).trim()
    } else if let Some(r) = t.strip_prefix(crate::evidence_markers::tag::DIFF_PATCH_OK) {
        let r = r.trim();
        r.strip_prefix("Applied changes to ").unwrap_or(r).trim()
    } else if let Some(r) = t.strip_prefix(crate::evidence_markers::tag::REPLACE_LINES_OK) {
        let r = r.trim();
        r.rfind(" in ").map_or("", |i| r[i + 4..].trim())
    } else if let Some(r) = t.strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
        let r = r.trim();
        r.split_once(':').map_or("", |(p, _)| p.trim())
    } else {
        return false;
    };
    crate::evidence_paths::paths_equivalent(cand, target)
}

pub fn post_mutation_contracts_satisfied(contract: &SubgoalContract, evidence: &str) -> bool {
    let ol = contract
        .objective
        .split("\nROOT DIRECTIVE CONTEXT:")
        .next()
        .unwrap_or(&contract.objective)
        .split("\nLINEAGE CONTEXT:")
        .next()
        .unwrap_or(&contract.objective)
        .to_ascii_lowercase();
    let needs_rb =
        ol.contains("read back") || ol.contains("read both back") || ol.contains("re-read");
    if !needs_rb {
        return true;
    }
    let ev_clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    for cond in &contract.conditions {
        let path = match cond {
            crate::completion_engine::CompletionCondition::WritePathAcquired { path }
            | crate::completion_engine::CompletionCondition::PatchPathAcquired { path, .. } => {
                path.trim()
            }
            _ => continue,
        };
        if crate::cortical::halt_claims::is_report_artifact(path) {
            continue;
        }
        let mut after_mut: Option<usize> = None;
        let mut pos = 0usize;
        for line in ev_clean.split_inclusive('\n') {
            if mutation_line_matches_path(line, path) {
                after_mut = Some(pos + line.len());
            }
            pos += line.len();
        }
        if let Some(end_pos) = after_mut {
            let tail = &ev_clean[end_pos..];
            if !crate::evidence_paths::read_path_satisfied(tail, path) {
                return false;
            }
        }
    }
    true
}

pub fn has_pending_verify_read(evidence: &str) -> bool {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let mut pending: Vec<String> = Vec::new();
    for line in clean.lines() {
        let t = line.trim();
        if let Some(p) = t.strip_prefix(crate::evidence_markers::tag::VERIFY_READ_PENDING) {
            let p = p.trim().to_string();
            if !p.is_empty()
                && !pending.iter().any(|q| crate::evidence_paths::paths_equivalent(q, &p))
            {
                pending.push(p);
            }
        } else if let Some(p) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
            let p = p.trim();
            pending.retain(|q| !crate::evidence_paths::paths_equivalent(q, p));
        }
    }
    !pending.is_empty()
}

/// Authoritative terminal completion gate across cognitive states.
pub struct TerminalGate {
    pub archetype: MissionArchetype,
    pub contract_satisfied: bool,
    pub pre_halt_contract_satisfied: bool,
    pub compile_remediation_resolved: bool,
    pub is_command_only: bool,
    pub requires_semantic_verification: bool,
    pub has_unread_gap: bool,
    pub has_pending_verify_read: bool,
}

impl TerminalGate {
    pub fn evaluate(session: &EpistemicSession, belief: f32) -> Self {
        use crate::completion_engine as ce;
        let archetype = classify_archetype(&session.contract);
        let post_mut_ok =
            post_mutation_contracts_satisfied(&session.contract, &session.local_evidence);
        let contract_satisfied =
            ce::SubgoalCompletionEngine::evaluate(
                &session.contract,
                &session.local_evidence,
                belief,
            ) && post_mut_ok;
        let pre_halt_conditions: Vec<ce::CompletionCondition> = session
            .contract
            .conditions
            .iter()
            .filter(|c| !matches!(c, ce::CompletionCondition::HaltDelivered))
            .cloned()
            .collect();
        let pre_halt_contract_satisfied = !pre_halt_conditions.is_empty()
            && crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
                &session.local_evidence,
                belief,
                &pre_halt_conditions,
            )
            && post_mut_ok;
        let compile_remediation_resolved = !session.compile_remediation.is_active();
        let is_command_only = session.contract.conditions.len() == 1
            && matches!(
                session.contract.conditions.first(),
                Some(ce::CompletionCondition::CommandExecutionVerified { .. })
            );
        let requires_semantic_verification =
            ce::requires_semantic_verification(&session.contract.objective);
        let has_unread_gap = session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_some();
        let needs_doc_readback = session.contract.required_artifact_paths.iter().any(|a| {
            let p = a.path.as_str();
            if !(p.ends_with(".md") || p.ends_with(".txt"))
                || !crate::evidence_markers::has_artifact_write(&session.local_evidence, p)
            {
                return false;
            }
            let mut last_mut = 0usize;
            let mut off = 0usize;
            for line in session.local_evidence.split_inclusive('\n') {
                let t = line.trim_start();
                if crate::evidence_markers::starts_with_any(
                    t,
                    &crate::evidence_markers::MUTATION_TAGS,
                ) && line.contains(p)
                {
                    last_mut = off;
                }
                off += line.len();
            }
            !crate::evidence_markers::has_read_ok_for_path(&session.local_evidence[last_mut..], p)
        });
        let has_pending_verify_read =
            has_pending_verify_read(&session.local_evidence) || needs_doc_readback;

        Self {
            archetype,
            contract_satisfied,
            pre_halt_contract_satisfied,
            compile_remediation_resolved,
            is_command_only,
            requires_semantic_verification,
            has_unread_gap,
            has_pending_verify_read,
        }
    }

    pub fn is_autonomous_completion_satisfied(&self) -> bool {
        self.contract_satisfied
            && self.compile_remediation_resolved
            && !self.requires_semantic_verification
            && !self.has_unread_gap
            && !self.has_pending_verify_read
    }

    pub fn is_command_halt_satisfied(&self) -> bool {
        self.contract_satisfied && self.is_command_only && !self.requires_semantic_verification
    }

    pub fn is_evidence_halt_ready(session: &EpistemicSession) -> bool {
        let g = Self::evaluate(session, 1.0);
        g.contract_satisfied && !g.requires_semantic_verification
    }

    pub fn should_bypass_halt_critic(&self, session: &EpistemicSession) -> Option<&'static str> {
        if !session.contract.read_only
            && !self.requires_semantic_verification
            && (self.contract_satisfied || self.pre_halt_contract_satisfied)
            && crate::outcome_verifier::conformance_passed_and_current(&session.local_evidence)
        {
            return Some(concat!(
                "\x1b[1;36m>> [CRITIC BYPASS] Contract satisfied and ",
                "conformance/pytest passed; LLM critic skipped.\x1b[0m"
            ));
        }
        if !session.contract.is_mutation_task
            && session.contract.required_artifact_paths.is_empty()
            && self.contract_satisfied
        {
            return Some(concat!(
                "\x1b[1;36m>> [CRITIC BYPASS] Non-mutation node contract ",
                "satisfied; LLM critic skipped.\x1b[0m"
            ));
        }
        if self.archetype == MissionArchetype::AuditToReportFile
            && self.contract_satisfied
            && self.compile_remediation_resolved
            && !self.has_unread_gap
        {
            return Some(concat!(
                "\x1b[1;36m>> [CRITIC BYPASS] AuditToReportFile contract ",
                "satisfied after grounded write; critic skipped.\x1b[0m"
            ));
        }
        None
    }
}

fn is_missing_input_error_line(line: &str) -> bool {
    (line.starts_with("error: couldn't read ") && line.contains("No such file or directory"))
        || line.contains(": No such file or directory")
}

fn normalize_quote_delims(s: &str) -> String {
    s.replace('`', "'")
}

/// True if the report names something else as the first error line.
fn wrong_first_error_claim(report: &str, actual: &str) -> bool {
    let lower = report.to_ascii_lowercase(); // same byte offsets
    let actual_norm = normalize_quote_delims(actual);
    ["error line is `", "error line: `"].iter().any(|p| {
        lower.match_indices(p).any(|(i, _)| {
            let rest = &report[i + p.len()..];
            !(rest.starts_with(actual) || normalize_quote_delims(rest).starts_with(&actual_norm))
        })
    })
}

/// Veto text when the objective asks for the first compiler error line and no
/// report on disk quotes it.
pub fn missing_first_error_line(
    objective: &str,
    evidence: &str,
    reports: &[String],
) -> Option<String> {
    if !objective.to_ascii_lowercase().contains("first error line") {
        return None;
    }
    let line = evidence
        .rmatch_indices("STDERR:")
        .filter_map(|(idx, _)| {
            let stderr = &evidence[idx + "STDERR:".len()..];
            stderr
                .lines()
                .map(str::trim)
                .take_while(|l| {
                    !l.starts_with(crate::evidence_markers::tag::CMD_OK)
                        && !l.starts_with(crate::evidence_markers::tag::CMD_ERR)
                        && !l.starts_with(crate::evidence_markers::tag::WRITE_OK)
                        && !l.starts_with(crate::evidence_markers::tag::HALT)
                })
                .find(|l| l.starts_with("error[") || l.starts_with("error:"))
        })
        .find(|l| !is_missing_input_error_line(l))?;
    let line_norm = normalize_quote_delims(line);
    let quoted =
        reports.iter().any(|r| r.contains(line) || normalize_quote_delims(r).contains(&line_norm));
    let wrong = reports.iter().any(|r| wrong_first_error_claim(r, line));
    if reports.is_empty() || (quoted && !wrong) {
        return None;
    }
    Some(format!("report must quote the first compiler error line verbatim: {line}"))
}

#[cfg(test)]
mod ef_terminal_gate_tests {
    use super::missing_first_error_line;

    #[test]
    fn ignores_earlier_os_error_2_stderr_block() {
        let obj = "compile it with rustc and report the compiler's first error line verbatim";
        let ev = concat!(
            "[CMD_ERR] Command: rustc tmp/stress/a6/broken.rs
",
            "Status: exit status: 1
",
            "STDERR:
",
            "error: couldn't read `tmp/stress/a6/broken.rs`: No such file or directory (os error 2)
",
            "[CMD_ERR] Command: rustc tmp/stress/a6/broken.rs
",
            "Status: exit status: 1
",
            "STDERR:
",
            "error[E0308]: mismatched types
",
        );
        let good = vec!["First error: error[E0308]: mismatched types".to_string()];
        let stale = vec!["error: couldn't read `tmp/stress/a6/broken.rs`: No such file or directory (os error 2)".to_string()];
        assert!(missing_first_error_line(obj, ev, &good).is_none());
        assert!(missing_first_error_line(obj, ev, &stale).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_line_named_as_first_error_is_rejected() {
        let obj = "report the first error line";
        let ev = "STDERR:\nerror[E0308]: mismatched types\n";
        let bad =
            vec!["Got error[E0308]: mismatched types. The first error line is `fn main() {}`."
                .to_string()];
        assert!(missing_first_error_line(obj, ev, &bad).is_some());
    }

    #[test]
    fn report_must_quote_first_error_line() {
        let obj = "report the first error line";
        let ev = "STDERR:\nerror[E0308]: mismatched types\n --> a.rs:1:26\n";
        let bad = vec!["Code: error[E0308]".to_string()];
        let good = vec!["`error[E0308]: mismatched types`".to_string()];
        assert!(missing_first_error_line(obj, ev, &bad).is_some());
        assert!(missing_first_error_line(obj, ev, &good).is_none());
    }
    use crate::completion_engine::{ArtifactSpec, CompletionCondition};

    #[test]
    fn archetype_replay_audit_only() {
        let mut s = EpistemicSession::new("Read-only audit of src/lib.rs");
        s.contract.read_only = true;
        s.contract.is_mutation_task = false;
        s.contract.required_artifact_paths.clear();
        s.contract.conditions =
            vec![CompletionCondition::ReadPathAcquired { path: "src/lib.rs".into() }];
        s.local_evidence.push_str("[READ_OK] src/lib.rs\nfn ok() {}\n");
        let g = TerminalGate::evaluate(&s, 1.0);
        assert_eq!(g.archetype, MissionArchetype::AuditOnly);
        assert!(g.contract_satisfied);
        assert!(g.should_bypass_halt_critic(&s).is_some());
    }

    #[test]
    fn archetype_replay_audit_to_report_file() {
        let mut s = EpistemicSession::new("Audit runtime_core and write report.md");
        s.contract.read_only = false;
        s.contract.is_mutation_task = true;
        s.contract.required_artifact_paths =
            vec![ArtifactSpec { path: "report.md".into(), reason: "audit report".into() }];
        s.contract.conditions = vec![
            CompletionCondition::ReadPathAcquired { path: "crates/runtime_core/src/lib.rs".into() },
            CompletionCondition::WritePathAcquired { path: "report.md".into() },
        ];
        s.local_evidence.push_str(concat!(
            "[READ_OK] crates/runtime_core/src/lib.rs\npub mod x;\n",
            "[WRITE_OK] report.md\n",
        ));
        let g = TerminalGate::evaluate(&s, 1.0);
        assert_eq!(g.archetype, MissionArchetype::AuditToReportFile);
        assert!(g.contract_satisfied);
        assert!(g.should_bypass_halt_critic(&s).is_some());
    }

    #[test]
    fn archetype_replay_readonly_audit_to_report_file() {
        let mut s =
            EpistemicSession::new("Audit runtime_core and write mission_01_completion_audit.md");
        s.contract.read_only = true;
        s.contract.required_artifact_paths = vec![ArtifactSpec {
            path: "mission_01_completion_audit.md".into(),
            reason: "audit report".into(),
        }];
        s.contract.conditions = vec![
            CompletionCondition::ReadPathAcquired { path: "crates/runtime_core/src/lib.rs".into() },
            CompletionCondition::WritePathAcquired {
                path: "mission_01_completion_audit.md".into(),
            },
        ];
        s.local_evidence.push_str("[READ_OK] crates/runtime_core/src/lib.rs\npub mod x;\n[WRITE_OK] mission_01_completion_audit.md\n");
        let g = TerminalGate::evaluate(&s, 1.0);
        assert_eq!(g.archetype, MissionArchetype::AuditToReportFile);
        assert!(g.contract_satisfied);
        assert!(g.should_bypass_halt_critic(&s).is_some());
    }

    #[test]
    fn archetype_replay_code_and_tests() {
        let mut s = EpistemicSession::new("Write checks/sample_suite.py and run pytest");
        s.contract.read_only = false;
        s.contract.is_mutation_task = true;
        s.contract.required_artifact_paths = vec![ArtifactSpec {
            path: "checks/sample_suite.py".into(),
            reason: "unit test".into(),
        }];
        s.contract.conditions =
            vec![CompletionCondition::WritePathAcquired { path: "checks/sample_suite.py".into() }];
        s.local_evidence.push_str(concat!(
            "[WRITE_OK] checks/sample_suite.py\n",
            "[CONFORMANCE_PASSED] pytest ok\n",
        ));
        let g = TerminalGate::evaluate(&s, 1.0);
        assert_eq!(g.archetype, MissionArchetype::CodeAndTests);
        assert!(g.contract_satisfied);
        assert!(g.is_autonomous_completion_satisfied());
        assert!(g.should_bypass_halt_critic(&s).is_some());
    }

    #[test]
    fn archetype_replay_patch_and_verify() {
        let mut s = EpistemicSession::new("Run cargo check");
        s.contract.read_only = false;
        s.contract.is_mutation_task = true;
        s.contract.required_artifact_paths.clear();
        s.contract.conditions =
            vec![CompletionCondition::CommandExecutionVerified { command: "cargo check".into() }];
        s.local_evidence.push_str("[CMD_OK] Command: cargo check\nStatus: exit status: 0\n");
        let g = TerminalGate::evaluate(&s, 1.0);
        assert_eq!(g.archetype, MissionArchetype::PatchAndVerify);
        assert!(g.contract_satisfied);
        assert!(g.is_command_halt_satisfied());
    }

    #[test]
    fn verify_read_pending_blocks_autonomous_completion_until_read_ok() {
        let mut s = EpistemicSession::new("Run count.py and write result.txt");
        s.contract.read_only = false;
        s.contract.is_mutation_task = true;
        s.contract.required_artifact_paths =
            vec![ArtifactSpec { path: "result.txt".into(), reason: "output".into() }];
        s.contract.conditions = vec![
            CompletionCondition::WritePathAcquired { path: "result.txt".into() },
            CompletionCondition::CommandExecutionVerified { command: "python3 count.py".into() },
        ];
        s.local_evidence.push_str(concat!(
            "[WRITE_OK] result.txt\n",
            "[VERIFY_READ_PENDING] result.txt\n",
            "[CMD_OK] Command: python3 count.py\nStatus: exit status: 0\n",
        ));
        assert!(!TerminalGate::evaluate(&s, 1.0).is_autonomous_completion_satisfied());
        s.local_evidence.push_str("[READ_OK] result.txt\n3\n");
        assert!(TerminalGate::evaluate(&s, 1.0).is_autonomous_completion_satisfied());
    }

    #[test]
    fn code_and_tests_with_halt_delivered_bypasses_critic_before_halt() {
        let mut s = EpistemicSession::new("Write checks/sample_suite.py and run pytest");
        s.contract.read_only = false;
        s.contract.is_mutation_task = true;
        s.contract.required_artifact_paths = vec![ArtifactSpec {
            path: "checks/sample_suite.py".into(),
            reason: "unit test".into(),
        }];
        s.contract.conditions = vec![
            CompletionCondition::WritePathAcquired { path: "checks/sample_suite.py".into() },
            CompletionCondition::CommandExecutionVerified {
                command: "python -m pytest checks/sample_suite.py -v".into(),
            },
            CompletionCondition::HaltDelivered,
        ];
        s.local_evidence.push_str(concat!(
            "[WRITE_OK] checks/sample_suite.py\n",
            "[CMD_OK] Command: python -m pytest checks/sample_suite.py -v\nStatus: exit status: 0\n",
            "[CONFORMANCE_PASSED] pytest ok\n",
        ));
        let g = TerminalGate::evaluate(&s, 1.0);
        assert!(!g.contract_satisfied);
        assert!(g.pre_halt_contract_satisfied);
        assert!(g.should_bypass_halt_critic(&s).is_some());
    }

    #[test]
    fn halt_delivered_only_probe_does_not_bypass_as_pre_halt() {
        let mut s = EpistemicSession::new("Check status");
        s.contract.read_only = false;
        s.contract.is_mutation_task = true;
        s.contract.conditions = vec![CompletionCondition::HaltDelivered];
        s.local_evidence.push_str("[CONFORMANCE_PASSED] ok\n");
        let g = TerminalGate::evaluate(&s, 1.0);
        assert!(!g.contract_satisfied);
        assert!(!g.pre_halt_contract_satisfied);
        assert!(g.should_bypass_halt_critic(&s).is_none());
    }
}
