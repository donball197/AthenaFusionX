use super::provenance::verify_lineage_provenance;
use super::provenance::has_non_noop_cmd_ok;
use crate::completion_engine::CompletionCondition;

pub(crate) fn write_path_contract_met(local_evidence: &str, path: &str) -> bool {
    let expected = path.trim();
    // Two emission shapes exist in the executor:
    //   [WRITE_OK] <path>                                  (WriteFile)
    //   [WRITE_OK] Successfully synthesized and wrote report to <path>  (SynthesizeReport)
    // Accept both. The SynthesizeReport form is a full sentence, not a bare
    // path, so exact-equality against the remainder of the line would reject a
    // write that physically succeeded.
    if !crate::evidence_markers::write_path_satisfied(local_evidence, expected) {
        return false;
    }
    // CONFORMANCE_GATE: a [WRITE_OK] is superseded when a
    // WRITE_CONFORMANCE_FAILED appears after it in the evidence stream. Prevents
    // DAG completion while the artifact is still failing its verification (e.g.
    // pytest reports N failed after a write).
    //
    // Line-anchored scan: only lines that literally START with the marker are
    // counted, so forged markers inside read bodies or conformance output are
    // ignored. We do NOT use strip_read_bodies_for_markers here because it treats
    // WRITE_CONFORMANCE_FAILED output as a body and strips the subsequent [WRITE_OK] line.
    use crate::evidence_markers::tag;
    let names = |line: &str| {
        line.split_whitespace().any(|w| {
            let w = w
                .trim_matches(|c: char| matches!(c, '`' | ':' | ',' | '"' | '\''))
                .trim_end_matches('.');
            let w = w.split(':').next().unwrap_or(w);
            w == expected || w.ends_with(&format!("/{expected}"))
        })
    };
    // A failure belongs to the write just before it.
    let (mut mine, mut seen_ok, mut stale) = (false, false, false);
    for line in local_evidence.split('\n') {
        if line.starts_with(tag::CONFORMANCE_PASSED) {
            if mine || names(line) {
                stale = false;
            }
        } else if [
            tag::WRITE_OK,
            tag::WRITE_NOOP,
            tag::DIFF_PATCH_OK,
            tag::REPLACE_LINES_OK,
            tag::PATCH_FUNCTION_OK,
        ]
        .iter()
        .any(|m| line.starts_with(m))
        {
            seen_ok = true;
            mine = names(line);
            if mine {
                stale = false;
            }
        } else if (line.starts_with(tag::WRITE_CONFORMANCE_FAILED)
            || line.starts_with(">> [WRITE CONFORMANCE]"))
            && (mine || !seen_ok || names(line))
        {
            stale = true;
        }
    }
    if stale {
        tracing::warn!(
            "[CONFORMANCE_GATE] {} superseded by WRITE_CONFORMANCE_FAILED; blocking completion",
            expected
        );
    }
    !stale
}

pub(super) fn command_marker_contract_met(local_evidence: &str) -> bool {
    // A bare "[CMD_OK]" substring is not proof: mission text, quoted source, and
    // tool output can all contain the literal marker (see the spoof warning in
    // orchestrator_v2's verifier.rs). Authorize only a real execution record: a
    // line-anchored [CMD_OK] whose record carries a Status of exit status: 0 --
    // the format the executor emits. Delegates to the shared binder in
    // evidence_paths.
    //
    // Two corrections layered on top of that scan:
    //
    // 1. Strip inherited evidence: everything before the last
    //    [DAG LINEAGE COMPLETE sha256:...] marker belongs to an ancestor node. A
    //    node that follows a command node must not be trivially complete from
    //    inherited [CMD_OK] blocks; the node's own command must run.
    //
    // 2. Reset on halt rejection: if [HALT_REJECTED] appears after the last own
    //    [CMD_OK], the node has already attempted a halt and been rejected at
    //    mission level. The contract is no longer satisfied until the node
    //    produces new command evidence. This is what stops the auto-halt from
    //    overriding a freshly-recovered ExecuteCommand action.
    let ledger = crate::evidence_ledger::EvidenceLedger::from_evidence_scoped(
        local_evidence,
        crate::evidence_ledger::ParseScope::OwnOnly,
    );
    let last_cmd = ledger
        .events()
        .iter()
        .rposition(|ev| matches!(ev, crate::evidence_ledger::EvidenceEvent::CmdOk { .. }));
    let last_reject = ledger.events().iter().rposition(|ev| {
        matches!(
            ev,
            crate::evidence_ledger::EvidenceEvent::HaltRejected { kind, .. }
                if *kind != crate::evidence_ledger::HaltRejectKind::AutoReject
        )
    });
    let reject_after_ok = matches!((last_reject, last_cmd), (Some(r), Some(o)) if r > o)
        || (last_reject.is_some() && last_cmd.is_none());
    let own = crate::evidence_markers::own_evidence(local_evidence);
    !reject_after_ok
        && crate::evidence_paths::cmd_ok_binds_command(&own)
        && has_non_noop_cmd_ok(&own)
}

pub(super) fn source_code_evidence_present(own_evidence: &str) -> bool {
    let mut seen_paths = std::collections::HashSet::new();
    let cleaned = crate::evidence_ledger::strip_read_bodies_for_markers(own_evidence);
    for rec in crate::evidence_ledger::parse_records(&cleaned) {
        if !rec.header.starts_with('[') {
            continue;
        }
        match &rec.event {
            crate::evidence_ledger::EvidenceEvent::ReadOk { path }
            | crate::evidence_ledger::EvidenceEvent::ReadChunkOk { path }
            | crate::evidence_ledger::EvidenceEvent::SearchCodeOk { path, .. }
                if !path.is_empty() =>
            {
                seen_paths.insert(path.clone());
            }
            _ => {}
        }
    }
    !seen_paths.is_empty()
}

pub(super) fn contract_condition_met(
    cond: &CompletionCondition,
    local_evidence: &str,
    own_evidence: &str,
    belief_score: f32,
) -> bool {
    match cond {
        CompletionCondition::ReadMarkerAcquired => own_evidence.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with(crate::evidence_markers::tag::READ_OK)
                || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        }),
        CompletionCondition::ReadPathAcquired { path } => {
            let expected = path.trim();
            let typed_sc =
                crate::evidence_adapter::assess_read_path_typed(local_evidence, expected)
                    == nexus_evidence_requirements::assessment::Assessment::SC;
            typed_sc || crate::evidence_paths::read_path_satisfied(local_evidence, expected)
        }
        CompletionCondition::ReadFullPathAcquired { path } => {
            crate::coverage::CoverageLedger::file_fully_covered(own_evidence, path.trim())
        }
        CompletionCondition::SearchMarkerAcquired => own_evidence
            .lines()
            .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)),
        CompletionCondition::SearchTermAcquired { term } => {
            // Term matching lives in evidence_markers::search_term_satisfied --
            // shared with orchestrator_v2/verifier.rs so the two
            // verifiers cannot diverge again.
            crate::evidence_markers::search_term_satisfied(local_evidence, term)
        }
        CompletionCondition::SearchCheckedAcquired { target } => {
            crate::evidence_markers::search_checked_satisfied(local_evidence, target)
        }
        CompletionCondition::SearchMemoryMarkerAcquired => own_evidence
            .lines()
            .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::SEARCH_MEMORY_OK)),
        CompletionCondition::WriteMarkerAcquired => own_evidence
            .lines()
            .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::WRITE_OK)),
        CompletionCondition::WritePathAcquired { path } => {
            write_path_contract_met(local_evidence, path)
        }
        CompletionCondition::PatchMarkerAcquired => {
            crate::evidence_markers::has_patch_satisfied_marker(own_evidence)
        }
        CompletionCondition::PatchPathAcquired { kind, path, function_name } => {
            crate::evidence_markers::patch_path_satisfied(
                local_evidence,
                kind,
                path,
                function_name.as_deref(),
            )
        }
        CompletionCondition::CommandMarkerAcquired => command_marker_contract_met(local_evidence),
        CompletionCondition::ExpectedFailureEvidenced => {
            // SURGICAL PATCH 2: explicit Command provenance.
            let cmd_fail = crate::evidence_ledger::EvidenceLedger::from_evidence(own_evidence)
                .events()
                .iter()
                .any(|ev| {
                    matches!(
                        ev,
                        crate::evidence_ledger::EvidenceEvent::Signal {
                            signal: crate::evidence_ledger::ControlSignal::ActionFailed,
                            raw,
                        } if raw.contains("Command execution error")
                            || raw.contains("Command execution completed with status:")
                    )
                });
            cmd_fail && crate::orchestrator_v2::verifier::expected_failure_evidenced(own_evidence)
        }
        CompletionCondition::LineageEvidenceAcquired => verify_lineage_provenance(local_evidence),
        CompletionCondition::HaltDelivered => {
            own_evidence
                .lines()
                .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::HALT))
                && crate::halt_gate::halt_range_gate(own_evidence).is_none()
        }
        CompletionCondition::ReadFunctionMarkerAcquired { path, function_name } => {
            crate::evidence_markers::read_function_marker_satisfies(
                local_evidence,
                path,
                function_name,
            )
        }
        CompletionCondition::CommandExecutionVerified { command } => {
            crate::cmd_match::command_condition_met(command, own_evidence)
        }
        CompletionCondition::MathematicalExecutionVerified { command } => {
            crate::cmd_match::command_condition_met(command, own_evidence)
                || (crate::completion_engine::math_command_satisfied(own_evidence)
                    && crate::evidence_paths::cmd_ok_has_zero_exit(own_evidence))
        }
        CompletionCondition::SourceCodeEvidenceRequired => {
            source_code_evidence_present(own_evidence)
        }
        CompletionCondition::MinBeliefScore(min_score) => belief_score >= *min_score,
    }
}
