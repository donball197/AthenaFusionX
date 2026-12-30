use super::parser::{parse_critic_veto, parse_line};
use super::records::strip_read_bodies_for_markers;
use super::types::{ControlSignal, EvidenceEvent, HaltRejectKind, ParseScope, PatchKind};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Facts {
    pub has_any_read: bool,
    pub has_any_recon: bool,
    pub has_any_mutation: bool,

    /// Last `[WRITE_OK]` / `[DIFF_PATCH_OK]` / `[REPLACE_LINES_OK]` /
    /// `[PATCH_FUNCTION_OK]` event index.
    pub last_standard_mutation: Option<usize>,
    /// Last mutating event index including `[ATOMIC_PATCH_OK]`.
    pub last_any_mutation: Option<usize>,
    pub last_target_write_ok: Option<usize>,

    pub last_critic_veto: Option<usize>,
    pub last_critic_veto_halt_only: bool,
    pub last_critic_veto_demands_halt: bool,

    /// Any `[HALT_REJECTED*]` or `[AUTO_HALT_REJECT]`.
    pub last_halt_reject: Option<usize>,
    pub last_halt_reject_kind: Option<HaltRejectKind>,
    pub last_mission_verify_reject: Option<usize>,
    pub mission_verify_failed_after_last_write: bool,

    /// Last rejection considered by `artifact_vetoed_after_last_write`:
    /// `[CRITIC_VETO]` (when not halt-reasoning-only), `[HALT_REJECTED]`,
    /// or `[HALT_REJECTED_SUMMARY_MISMATCH]`.
    pub last_artifact_reject: Option<usize>,
    pub rejected_after_last_write: bool,

    /// Number of `[WRITE_OK]` cycles to `target` separated by a veto,
    /// halt rejection (`[HALT_REJECTED*`), or `[WRITE_CONFORMANCE_FAILED]`.
    pub target_rewrite_cycles: usize,
    pub rewrite_available: bool,

    pub last_conformance_failed: Option<usize>,
    pub last_conformance_passed: Option<usize>,
    pub has_conformance_failed: bool,
    pub conformance_currently_failed: bool,

    pub strategy_violations_since_progress: usize,
    pub vetoes_since_progress: usize,
    pub conformance_fails_since_recovery: usize,
    pub coder_recovery_count: usize,

    pub last_loop_veto: Option<usize>,
    pub has_deterministic_halt: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct EvidenceLedger {
    events: Vec<EvidenceEvent>,
    last_write: HashMap<String, usize>,
    last_critic_veto: Option<usize>,
    last_halt_reject: Option<usize>,
}

impl EvidenceLedger {
    pub fn from_evidence(evidence: &str) -> Self {
        Self::from_events(parse(evidence))
    }

    pub fn from_evidence_scoped(evidence: &str, scope: ParseScope) -> Self {
        Self::from_events(parse_scoped(evidence, scope))
    }

    pub fn from_events(events: Vec<EvidenceEvent>) -> Self {
        let mut ledger = Self {
            events,
            last_write: HashMap::new(),
            last_critic_veto: None,
            last_halt_reject: None,
        };
        for (idx, ev) in ledger.events.iter().enumerate() {
            match ev {
                EvidenceEvent::WriteOk { path } if !path.is_empty() => {
                    ledger.last_write.insert(path.clone(), idx);
                }
                EvidenceEvent::CriticVeto { .. } => {
                    ledger.last_critic_veto = Some(idx);
                }
                EvidenceEvent::HaltRejected { .. } => {
                    ledger.last_halt_reject = Some(idx);
                }
                _ => {}
            }
        }
        ledger
    }

    pub fn events(&self) -> &[EvidenceEvent] {
        &self.events
    }

    pub fn last_write_for(&self, path: &str) -> Option<usize> {
        self.last_write.get(path).copied()
    }

    pub fn last_critic_veto(&self) -> Option<usize> {
        self.last_critic_veto
    }

    pub fn last_halt_reject(&self) -> Option<usize> {
        self.last_halt_reject
    }

    pub fn facts(&self, target: Option<&str>) -> Facts {
        derive_facts(&self.events, target)
    }

    pub fn conformance_passed_clean(&self) -> bool {
        let Some(pass_idx) = self
            .events
            .iter()
            .rposition(|ev| matches!(ev, EvidenceEvent::ConformancePassed { .. }))
        else {
            return false;
        };
        let fail_after = self
            .events
            .iter()
            .rposition(|ev| matches!(ev, EvidenceEvent::WriteConformanceFailed { .. }))
            .is_some_and(|f| f > pass_idx);
        let mutation_after = self
            .events
            .iter()
            .rposition(|ev| ev.is_standard_mutation())
            .is_some_and(|m| m > pass_idx);
        !fail_after && !mutation_after
    }

    pub fn ran_pytest(&self) -> bool {
        self.events.iter().any(|ev| {
            matches!(
                ev,
                EvidenceEvent::Signal {
                    signal: ControlSignal::PytestPassed | ControlSignal::PythonTestPassed,
                    ..
                }
            )
        })
    }

    pub fn halt_pre_gate_rejections(&self) -> usize {
        self.events
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::Report
                            | HaltRejectKind::Symbols
                            | HaltRejectKind::Mission
                            | HaltRejectKind::Other,
                        ..
                    }
                )
            })
            .count()
    }
}

pub fn parse(evidence: &str) -> Vec<EvidenceEvent> {
    parse_scoped(evidence, ParseScope::All)
}

pub fn parse_scoped(evidence: &str, scope: ParseScope) -> Vec<EvidenceEvent> {
    let scoped = match scope {
        ParseScope::All => std::borrow::Cow::Borrowed(evidence),
        ParseScope::OwnOnly => crate::evidence_markers::own_evidence(evidence),
    };
    let cleaned = strip_read_bodies_for_markers(&scoped);
    cleaned.lines().map(str::trim_start).map(parse_line).collect()
}

pub fn derive_facts(events: &[EvidenceEvent], target: Option<&str>) -> Facts {
    let mut f = Facts::default();
    let target_norm = target.map(str::trim).filter(|s| !s.is_empty());
    let mut awaiting_target_write = true;

    for (idx, ev) in events.iter().enumerate() {
        apply_event_to_facts(&mut f, idx, ev, target_norm, &mut awaiting_target_write);
    }

    derive_post_scan_flags(&mut f, target_norm);
    derive_recent_counters(&mut f, events);
    f
}

fn apply_event_to_facts(
    f: &mut Facts,
    idx: usize,
    ev: &EvidenceEvent,
    target_norm: Option<&str>,
    awaiting_target_write: &mut bool,
) {
    match ev {
        EvidenceEvent::ReadOk { .. }
        | EvidenceEvent::ReadChunkOk { .. }
        | EvidenceEvent::ReadFunctionOk { .. } => {
            f.has_any_read = true;
            f.has_any_recon = true;
        }
        EvidenceEvent::SearchCodeOk { .. }
        | EvidenceEvent::SearchCheckedOk { .. }
        | EvidenceEvent::CmdOk { .. } => {
            f.has_any_recon = true;
        }
        EvidenceEvent::WriteOk { path } => {
            f.has_any_mutation = true;
            f.last_standard_mutation = Some(idx);
            f.last_any_mutation = Some(idx);
            if target_norm.is_some_and(|t| paths_match_for_gate(path, t)) {
                f.last_target_write_ok = Some(idx);
                if *awaiting_target_write {
                    f.target_rewrite_cycles += 1;
                    *awaiting_target_write = false;
                }
            }
        }
        EvidenceEvent::PatchOk { kind, .. } => match kind {
            PatchKind::DiffPatch | PatchKind::ReplaceLines | PatchKind::PatchFunction => {
                f.has_any_mutation = true;
                f.last_standard_mutation = Some(idx);
                f.last_any_mutation = Some(idx);
            }
            PatchKind::AtomicPatch | PatchKind::GenericPatch => {
                f.has_any_mutation = true;
                f.last_any_mutation = Some(idx);
            }
            PatchKind::PatchIdempotent => {}
        },
        EvidenceEvent::WriteConformanceFailed { .. } => {
            f.last_conformance_failed = Some(idx);
            *awaiting_target_write = true;
        }
        EvidenceEvent::ConformancePassed { .. } => {
            f.last_conformance_passed = Some(idx);
        }
        EvidenceEvent::CriticVeto { halt_reasoning_only, demands_halt, .. } => {
            f.last_critic_veto = Some(idx);
            f.last_critic_veto_halt_only = *halt_reasoning_only;
            f.last_critic_veto_demands_halt = *demands_halt;
            if !*halt_reasoning_only {
                f.last_artifact_reject = Some(idx);
            }
            *awaiting_target_write = true;
        }
        EvidenceEvent::HaltRejected { kind, detail } => {
            let lower = detail.to_ascii_lowercase();
            let halt_text_only = *kind == HaltRejectKind::SummaryMismatch
                && (lower.contains("rewrite the halt text")
                    || lower.contains("do not modify files")
                    || lower.contains("do not modify or rewrite files"));
            f.last_halt_reject = Some(idx);
            f.last_halt_reject_kind = Some(*kind);
            if *kind == HaltRejectKind::Mission {
                f.last_mission_verify_reject = Some(idx);
            }
            if !halt_text_only
                && matches!(
                    kind,
                    HaltRejectKind::Mission
                        | HaltRejectKind::SummaryMismatch
                        | HaltRejectKind::Other
                )
            {
                f.last_artifact_reject = Some(idx);
            }
            if !halt_text_only && *kind != HaltRejectKind::AutoReject {
                *awaiting_target_write = true;
            }
        }
        EvidenceEvent::LoopVeto { .. } => {
            f.last_loop_veto = Some(idx);
        }
        EvidenceEvent::Halt { deterministic_contract_satisfied, .. } => {
            if *deterministic_contract_satisfied {
                f.has_deterministic_halt = true;
            }
        }
        EvidenceEvent::Signal { signal: ControlSignal::CoderRecovery, .. } => {
            f.coder_recovery_count += 1;
        }
        _ => {}
    }
}

fn derive_post_scan_flags(f: &mut Facts, target_norm: Option<&str>) {
    let halt_only_veto_active = matches!(
        (f.last_standard_mutation, f.last_critic_veto),
        (Some(w), Some(v)) if v > w && f.last_critic_veto_halt_only
    );
    f.rejected_after_last_write = !halt_only_veto_active
        && matches!(
            (f.last_standard_mutation, f.last_artifact_reject),
            (Some(w), Some(r)) if r > w
        );
    f.mission_verify_failed_after_last_write =
        match (f.last_standard_mutation, f.last_mission_verify_reject) {
            (Some(w), Some(m)) => m > w,
            (None, Some(_)) => true,
            _ => false,
        };
    f.rewrite_available = target_norm.is_some() && f.target_rewrite_cycles < 3;
    f.has_conformance_failed = f.last_conformance_failed.is_some();
    f.conformance_currently_failed = match (f.last_conformance_failed, f.last_conformance_passed) {
        (Some(fail), Some(pass)) => fail > pass,
        (Some(_), None) => true,
        _ => false,
    };
}

fn derive_recent_counters(f: &mut Facts, events: &[EvidenceEvent]) {
    let last_progress_idx = events
        .iter()
        .rposition(|ev| {
            ev.is_standard_mutation()
                || matches!(
                    ev,
                    EvidenceEvent::CmdOk { .. }
                        | EvidenceEvent::WriteConformanceFailed { .. }
                        | EvidenceEvent::Signal {
                            signal: ControlSignal::CoderRecovery
                                | ControlSignal::ConformanceEditNote,
                            ..
                        }
                )
        })
        .unwrap_or(0);
    for ev in &events[last_progress_idx..] {
        match ev {
            EvidenceEvent::StrategyViolation { .. } => f.strategy_violations_since_progress += 1,
            EvidenceEvent::CriticVeto { .. }
            | EvidenceEvent::LoopVeto { .. }
            | EvidenceEvent::Signal {
                signal:
                    ControlSignal::CriticRepeatVeto
                    | ControlSignal::AntiLoop
                    | ControlSignal::ReplaceLinesRejected
                    | ControlSignal::DiffPatchRejected,
                ..
            } => f.vetoes_since_progress += 1,
            _ => {}
        }
    }

    let last_recovery_reset = events
        .iter()
        .rposition(|ev| {
            matches!(
                ev,
                EvidenceEvent::ConformancePassed { .. }
                    | EvidenceEvent::Signal {
                        signal: ControlSignal::CoderRecovery
                            | ControlSignal::ConformanceProgressStep,
                        ..
                    }
            )
        })
        .map(|idx| idx + 1)
        .unwrap_or(0);
    for ev in &events[last_recovery_reset..] {
        if matches!(
            ev,
            EvidenceEvent::WriteConformanceFailed { .. }
                | EvidenceEvent::Signal { signal: ControlSignal::PriorConformanceFailed, .. }
        ) {
            f.conformance_fails_since_recovery += 1;
        }
    }
}

fn paths_match_for_gate(recorded: &str, target: &str) -> bool {
    crate::evidence_paths::paths_equivalent(recorded, target)
}

pub(crate) fn critic_vetoed_non_halt_after_progress(evidence: &str) -> Option<bool> {
    let cleaned = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let mut last_prog: Option<usize> = None;
    let mut last_veto: Option<(usize, &str)> = None;
    for (i, line) in cleaned.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || t.starts_with(crate::evidence_markers::tag::CMD_OK)
            || t.starts_with(crate::evidence_markers::tag::RUN_TESTS_OK)
        {
            last_prog = Some(i);
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::CRITIC_VETO) {
            last_veto = Some((i, rest.trim()));
        }
    }
    let (vi, rest) = last_veto?;
    if last_prog.is_some_and(|pi| pi > vi) {
        return None;
    }
    if let EvidenceEvent::CriticVeto { halt_reasoning_only, .. } = parse_critic_veto(rest) {
        if halt_reasoning_only {
            return None;
        }
        let c = rest.split("[CRITIC_VETO_ACTION]").next().unwrap_or(rest).to_ascii_lowercase();
        let asks_cmd = c.contains("execute_command")
            || c.contains("run_tests")
            || c.contains("test binary")
            || c.contains("compiled binary")
            || c.contains("run the test")
            || c.contains("run the binary")
            || c.contains("not been run")
            || c.contains("not yet run")
            || c.contains("not been executed")
            || c.contains("never executed")
            || c.contains("rustc");
        return Some(asks_cmd);
    }
    None
}
