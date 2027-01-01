// ---------------------------------------------------------------------------
// CONTRACT-FIRST RECON: outstanding path-bound reads outrank belief.
//
// Strategy selection ranks hypotheses by belief, so a post-search expansion
// (`read_file:<search hit>`) or an already-satisfied search strategy can keep the
// node pinned while the contract's mandatory reads stay unread; the strategist
// then cannot act (reading anything else is a STRATEGY VIOLATION) and can only
// halt. While a `ReadPathAcquired` condition is unmet, pin the read for it.
// ---------------------------------------------------------------------------

fn next_unread_module_dir_child(path_rs: &str, evidence: &str) -> Option<String> {
    let dir = std::path::Path::new(path_rs.trim()).with_extension("");
    let mut entries: Vec<String> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            p.is_file().then(|| p.to_string_lossy().into_owned())
        })
        .filter(|p| p.ends_with(".rs"))
        .collect();
    entries.sort_by(|a, b| {
        let a_mod = a.ends_with("/mod.rs");
        let b_mod = b.ends_with("/mod.rs");
        b_mod.cmp(&a_mod).then_with(|| a.cmp(b))
    });
    entries.into_iter().find(|cand| {
        !crate::evidence_paths::read_path_satisfied(evidence, cand)
            && evidence.matches(&format!("[RECON_REQUESTED] read_file:{} (strategy", cand)).count()
                < 3
    })
}

fn forced_attempts_since_last_read(evidence: &str, marker: &str) -> usize {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let lines: Vec<&str> = clean.lines().collect();
    let last_read = lines
        .iter()
        .rposition(|l| {
            let t = l.trim_start();
            t.starts_with(crate::evidence_markers::tag::READ_OK)
                || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        })
        .map(|i| i + 1)
        .unwrap_or(0);
    lines.iter().skip(last_read).filter(|l| l.contains(marker)).count()
}

fn next_unmet_read_with_verb(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
) -> Option<(&'static str, String)> {
    use crate::completion_engine::CompletionCondition as CC;
    conditions.iter().find_map(|c| {
        let (path, is_full) = match c {
            CC::ReadPathAcquired { path }
                if !crate::cortical::contract_advance::condition_is_met(c, evidence) =>
            {
                (path, false)
            }
            CC::ReadFullPathAcquired { path }
                if !crate::cortical::contract_advance::condition_is_met(c, evidence) =>
            {
                (path, true)
            }
            _ => return None,
        };
        let pending_new_deliverable = conditions.iter().any(|other| match other {
            CC::WritePathAcquired { path: w } => {
                crate::evidence_paths::paths_equivalent(path, w)
                    && !crate::evidence_markers::write_path_satisfied(evidence, w)
                    && !std::path::Path::new(path).exists()
            }
            _ => false,
        });
        if pending_new_deliverable {
            return None;
        }
        let target = if !is_full && crate::evidence_paths::is_module_dir_in_evidence(evidence, path) {
            next_unread_module_dir_child(path, evidence)?
        } else {
            path.clone()
        };
        let verb = if is_full && crate::coverage::CoverageLedger::file_has_gap(evidence, &target) {
            "read_file_chunk"
        } else {
            "read_file"
        };
        let strat = format!("{}:{}", verb, target);
        let marker = format!("[RECON_REQUESTED] {} (strategy", strat);
        let stalled = if verb == "read_file_chunk" {
            forced_attempts_since_last_read(evidence, &marker) >= 3
        } else {
            evidence.matches(&marker).count() >= 3
        };
        (!stalled).then_some((verb, target))
    })
}

#[cfg(test)]
pub(crate) fn next_unmet_read(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
) -> Option<String> {
    next_unmet_read_with_verb(conditions, evidence).map(|(_, target)| target)
}

fn next_unmet_read_strategy(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
) -> Option<String> {
    next_unmet_read_with_verb(conditions, evidence).map(|(verb, target)| format!("{verb}:{target}"))
}

impl crate::cortical_loop::CorticalLoop {
    pub(crate) fn apply_contract_first_recon(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        active_strategy: &mut String,
        write_phase_ready: bool,
    ) {
        if should_defer_contract_first_recon(session, active_strategy, write_phase_ready) {
            return;
        }

        let Some(strat) = next_unmet_read_strategy(&session.contract.conditions, &session.local_evidence)
        else {
            self.force_contract_first_non_read_recon(session, active_strategy);
            return;
        };

        let marker = format!("[RECON_REQUESTED] {} (strategy", strat);
        let forced = if strat.starts_with("read_file_chunk:") {
            forced_attempts_since_last_read(&session.local_evidence, &marker)
        } else {
            session.local_evidence.matches(&marker).count()
        };
        if forced >= 3 {
            self.log(format!(
                "\x1b[1;31m>> [CORTEX RECON STUCK]\x1b[0m Mandatory read `{}` issued 3x without completion; escalating.",
                strat
            ));
            return;
        }
        session.local_evidence.push_str(&format!(
            "[RECON_REQUESTED] {} (strategy forced; NOT read evidence)\n[CONTRACT_FIRST_FORCED] {}\n",
            strat, strat
        ));

        upsert_forced_recon_hypothesis(session, &strat, active_strategy);
        self.log(format!(
            "\x1b[1;36m>> [CORTEX CONTRACT-FIRST RECON]\x1b[0m Mandatory read outstanding; forcing `{}`.",
            active_strategy
        ));
    }

    fn force_contract_first_non_read_recon(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        active_strategy: &mut String,
    ) {
        let stripped_markers =
            crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
        if let Some(strat) = find_unmet_search_checked_strategy(session, &stripped_markers) {
            self.apply_forced_recon_hypothesis(
                session,
                active_strategy,
                strat,
                "Mandatory search outstanding; forcing",
            );
            return;
        }
        if let Some(strat) = find_unmet_search_term_strategy(session, &stripped_markers) {
            self.apply_forced_recon_hypothesis(
                session,
                active_strategy,
                strat,
                "Mandatory search outstanding; forcing",
            );
            return;
        }
        if let Some(strat) = find_unmet_search_marker_strategy(
            &session.contract.conditions,
            &session.local_evidence,
            &stripped_markers,
        ) {
            self.apply_forced_recon_hypothesis(
                session,
                active_strategy,
                strat,
                "Mandatory search outstanding; forcing",
            );
            return;
        }
        if should_skip_contract_first_cmd(&session.contract, active_strategy, &stripped_markers) {
            return;
        }
        if let Some(strat) = find_unmet_command_strategy(session, &stripped_markers) {
            self.apply_forced_recon_hypothesis(
                session,
                active_strategy,
                strat,
                "Mandatory command outstanding; forcing",
            );
        }
    }

    fn apply_forced_recon_hypothesis(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        active_strategy: &mut String,
        strat: String,
        reason: &str,
    ) {
        if *active_strategy != strat {
            self.log(format!(">> [CORTEX CONTRACT-FIRST RECON] {} `{}`.", reason, strat));
            session.local_evidence.push_str(&format!("\n[CONTRACT_FIRST_FORCED] {}\n", strat));
            upsert_forced_recon_hypothesis(session, &strat, active_strategy);
        }
    }
}

fn should_defer_contract_first_recon(
    session: &crate::cognition::epistemic_session::EpistemicSession,
    active_strategy: &str,
    write_phase_ready: bool,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;

    // Patch/verify contracts have their own phase logic; the write phase and
    // compile remediation own the strategy when they are active.
    if write_phase_ready
        || session.compile_remediation.is_active()
        || session
            .contract
            .conditions
            .iter()
            .any(|c| matches!(c, CC::PatchMarkerAcquired | CC::PatchPathAcquired { .. }))
    {
        return true;
    }
    // An unread range in the file being read outranks this: the coverage
    // mandate finishes that file first, then this resumes.
    if session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap()).is_some()
    {
        return true;
    }
    has_in_flight_mandated_action(session, active_strategy)
}

fn has_in_flight_mandated_action(
    session: &crate::cognition::epistemic_session::EpistemicSession,
    active_strategy: &str,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;

    // FIX BUG-02: do not yank an in-flight read or search whose target is still unmet.
    if let Some(in_flight) = active_strategy.strip_prefix("search_code:") {
        let in_flight_norm = in_flight.trim();
        let same_target = |t: &str| {
            let t = t.trim();
            t == in_flight_norm || (!t.contains(':') && format!(".:{}", t) == in_flight_norm)
        };
        let mandated_unmet = session.contract.conditions.iter().any(|c| match c {
            CC::SearchCheckedAcquired { target } => {
                same_target(target)
                    && !crate::evidence_markers::search_checked_satisfied(
                        &session.local_evidence,
                        target,
                    )
            }
            CC::SearchTermAcquired { term } => {
                same_target(term)
                    && !crate::evidence_markers::search_term_satisfied(
                        &session.local_evidence,
                        term,
                    )
            }
            _ => false,
        });
        if mandated_unmet {
            return true;
        }
    }
    if let Some(in_flight) = active_strategy
        .strip_prefix("read_file:")
        .or_else(|| active_strategy.strip_prefix("read_file_chunk:"))
    {
        let mandated_unmet = session.contract.conditions.iter().any(|c| {
            matches!(
                c,
                CC::ReadPathAcquired { path } | CC::ReadFullPathAcquired { path }
                    if crate::evidence_paths::paths_equivalent(path, in_flight)
            ) && !crate::cortical::contract_advance::condition_is_met(c, &session.local_evidence)
        });
        if mandated_unmet {
            return true;
        }
    }
    false
}

fn count_contract_first_forced(stripped_markers: &str, strat: &str) -> usize {
    stripped_markers
        .lines()
        .filter(|l| {
            l.starts_with(crate::evidence_markers::tag::CONTRACT_FIRST_FORCED) && l.contains(strat)
        })
        .count()
}

fn find_unmet_search_checked_strategy(
    session: &crate::cognition::epistemic_session::EpistemicSession,
    stripped_markers: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as CC;

    session.contract.conditions.iter().find_map(|c| {
        let CC::SearchCheckedAcquired { target } = c else {
            return None;
        };
        if crate::evidence_markers::search_checked_satisfied(&session.local_evidence, target) {
            return None;
        }
        let strat = if target.contains(':') {
            format!("search_code:{}", target)
        } else {
            format!("search_code:.:{}", target)
        };
        (count_contract_first_forced(stripped_markers, &strat) < 3).then_some(strat)
    })
}

fn find_unmet_search_term_strategy(
    session: &crate::cognition::epistemic_session::EpistemicSession,
    stripped_markers: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as CC;

    session.contract.conditions.iter().find_map(|c| {
        let CC::SearchTermAcquired { term } = c else {
            return None;
        };
        if crate::evidence_markers::search_term_satisfied(&session.local_evidence, term) {
            return None;
        }
        let strat = if term.contains(':') {
            format!("search_code:{}", term)
        } else {
            format!("search_code:.:{}", term)
        };
        (count_contract_first_forced(stripped_markers, &strat) < 3).then_some(strat)
    })
}

/// A bare `SearchMarkerAcquired` names no term, so force a default search.
const DEFAULT_SEARCH: &str =
    "search_code:crates/runtime_core/src:mission_completion_authorized";

fn find_unmet_search_marker_strategy(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
    stripped_markers: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as CC;

    let searched = crate::evidence_markers::own_evidence(evidence)
        .lines()
        .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK));
    if searched || !conditions.contains(&CC::SearchMarkerAcquired) {
        return None;
    }
    (count_contract_first_forced(stripped_markers, DEFAULT_SEARCH) < 3)
        .then(|| DEFAULT_SEARCH.to_string())
}

fn find_unmet_command_strategy(
    session: &crate::cognition::epistemic_session::EpistemicSession,
    stripped_markers: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as CC;

    session.contract.conditions.iter().find_map(|c| {
        let cmd = match c {
            CC::CommandExecutionVerified { command }
            | CC::MathematicalExecutionVerified { command } => command,
            _ => return None,
        };
        if crate::cortical::contract_advance::condition_is_met(c, &session.local_evidence) {
            return None;
        }
        // Do not force verification commands targeting an unwritten deliverable before creation.
        let targets_unwritten = session.contract.required_artifact_paths.iter().any(|a| {
            !crate::evidence_markers::has_artifact_write(&session.local_evidence, &a.path)
                && (cmd.contains(&a.path)
                    || std::path::Path::new(&a.path)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .is_some_and(|fname| cmd.contains(fname)))
        });
        if targets_unwritten {
            return None;
        }
        let strat = format!("execute_command:{}", cmd);
        (count_contract_first_forced(stripped_markers, &strat) < 3).then_some(strat)
    })
}

fn upsert_forced_recon_hypothesis(
    session: &mut crate::cognition::epistemic_session::EpistemicSession,
    strat: &str,
    active_strategy: &mut String,
) {
    if let Some(id) = session.graph.find_by_content(strat) {
        session.graph.promote_hypothesis(id, 0.58);
        session.best_hypothesis_id = Some(id);
    } else {
        let hid =
            session.graph.add_node(crate::cognition_graph::NodeKind::Hypothesis, strat, 0.58, 100);
        session.best_hypothesis_id = Some(hid);
    }
    *active_strategy = strat.to_string();
}

fn is_mutation_or_halt_strategy(strategy: &str) -> bool {
    let s = strategy.trim();
    s == "halt"
        || s.starts_with("halt:")
        || s.starts_with("write_file:")
        || s.starts_with("edit_or_write:")
        || s.starts_with("surgical_edit")
        || s.starts_with("patch_function:")
        || s.starts_with("replace_lines:")
        || s.starts_with("diff_patch:")
        || s.starts_with("repair ")
}

fn cmd_failed_since_last_mutation(stripped_markers: &str) -> bool {
    let last_mut = crate::evidence_markers::WRITE_OR_PATCH_TAGS
        .iter()
        .filter_map(|m| stripped_markers.rfind(m))
        .max();
    last_mut.is_some_and(|pos| {
        let tail = &stripped_markers[pos..];
        tail.contains(crate::evidence_markers::tag::CMD_ERR)
            || tail.contains(crate::evidence_markers::tag::ACTION_FAILED)
    })
}

fn should_skip_contract_first_cmd(
    contract: &crate::completion_engine::SubgoalContract,
    active_strategy: &str,
    stripped_markers: &str,
) -> bool {
    if is_mutation_or_halt_strategy(active_strategy) {
        return true;
    }
    (!contract.required_artifact_paths.is_empty() || contract.is_mutation_task)
        && cmd_failed_since_last_mutation(stripped_markers)
}

#[cfg(test)]
mod contract_first_recon_tests {
    use super::next_unmet_read;
    use crate::completion_engine::CompletionCondition as CC;

    fn reads() -> Vec<CC> {
        vec![
            CC::ReadPathAcquired { path: "Cargo.toml".to_string() },
            CC::ReadPathAcquired { path: "crates/runtime_core/Cargo.toml".to_string() },
            CC::MinBeliefScore(0.65),
        ]
    }

    const FIRST: &str = "[READ_OK] Cargo.toml\nFULL FILE CONTENT:\n[workspace]\n";
    const SECOND: &str =
        "[READ_OK] crates/runtime_core/Cargo.toml\nFULL FILE CONTENT:\n[package]\n";

    #[test]
    fn first_unmet_read_is_returned_in_contract_order() {
        assert_eq!(next_unmet_read(&reads(), ""), Some("Cargo.toml".to_string()));
    }

    #[test]
    fn satisfied_reads_are_skipped() {
        assert_eq!(
            next_unmet_read(&reads(), FIRST),
            Some("crates/runtime_core/Cargo.toml".to_string())
        );
    }

    #[test]
    fn nothing_is_returned_once_every_read_is_evidenced() {
        let both = format!("{}{}", FIRST, SECOND);
        assert_eq!(next_unmet_read(&reads(), &both), None);
    }
}

#[cfg(test)]
mod contract_first_cmd_guard_tests {
    use super::should_skip_contract_first_cmd;
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};

    fn py_contract() -> SubgoalContract {
        SubgoalContract {
            node_id: "n1".into(),
            objective: "Create a.py and test_a.py".into(),
            conditions: vec![
                CC::WritePathAcquired { path: "a.py".into() },
                CC::CommandExecutionVerified { command: "python3 test_a.py".into() },
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec { path: "a.py".into(), reason: "d".into() }],
        }
    }

    #[test]
    fn surgical_edit_not_overridden_by_contract_first_cmd() {
        let c = py_contract();
        let ev = "[WRITE_OK] a.py\n[ACTION FAILED] exit status: 1\n";
        assert!(should_skip_contract_first_cmd(&c, "surgical_edit:a.py", ev));
        assert!(should_skip_contract_first_cmd(&c, "execute_command:x", ev));
    }

    #[test]
    fn fresh_write_without_failure_allows_contract_cmd_forcing() {
        let c = py_contract();
        let ev = "[WRITE_OK] a.py\n";
        assert!(!should_skip_contract_first_cmd(&c, "read_file:a.py", ev));
    }
}

#[cfg(test)]
mod search_marker_forcing_tests {
    use super::{find_unmet_search_marker_strategy as find, DEFAULT_SEARCH};
    use crate::completion_engine::CompletionCondition as CC;

    #[test]
    fn forces_a_search_only_while_unmet() {
        let c = vec![CC::SearchMarkerAcquired];
        assert_eq!(find(&c, "", "").as_deref(), Some(DEFAULT_SEARCH));
        assert!(find(&c, "[SEARCH_CODE_OK] Path: . | Query: x\n", "").is_none());
        assert!(find(&[], "", "").is_none());
    }
}
