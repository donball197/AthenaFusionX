// crates/runtime_core/src/cortical/critic_filter.rs

use crate::agent_protocol::AgentAction;
use crate::cognition::epistemic_session::EpistemicSession;
use crate::cortical_loop::CorticalLoop;

pub(crate) enum AntiLoopOutcome {
    Proceed(Vec<AgentAction>),
    NeedsStrategize,
    StuckNodeFailed { belief: f32 },
}

struct AntiLoopBatchState {
    filtered_actions: Vec<AgentAction>,
    vetoed_keys: Vec<String>,
    satisfied_keys: Vec<String>,
    condition_satisfied_seen: bool,
    refused_cmds: Vec<String>,
}

impl AntiLoopBatchState {
    fn new(capacity: usize) -> Self {
        Self {
            filtered_actions: Vec::with_capacity(capacity),
            vetoed_keys: Vec::new(),
            satisfied_keys: Vec::new(),
            condition_satisfied_seen: false,
            refused_cmds: Vec::new(),
        }
    }
}

fn resolved_hint_already_pending(evidence: &str) -> bool {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    for line in clean.lines().rev() {
        let tag = line
            .trim_start()
            .strip_prefix('[')
            .and_then(|r| r.split(']').next());
        if tag == Some("ANTI_LOOP_RESOLVED_HINT") {
            return true;
        }
        if tag.is_some_and(|m| m.ends_with("_OK")) {
            return false;
        }
    }
    false
}

impl CorticalLoop {
    /// Filters duplicate actions, applies retention bypass during compile remediation,
    /// enforces anti-loop belief penalties, and trips the stuck-node budget.
    pub(crate) fn filter_anti_loop(
        &mut self,
        session: &mut EpistemicSession,
        actions: Vec<AgentAction>,
    ) -> AntiLoopOutcome {
        let mut state = AntiLoopBatchState::new(actions.len());
        for action in actions {
            self.evaluate_action_for_batch(session, action, &mut state);
        }

        if state.filtered_actions.is_empty() {
            if let Some(halt) = self.try_convert_refusal_to_halt(session, &state.refused_cmds) {
                return halt;
            }
            if state.condition_satisfied_seen && state.vetoed_keys.is_empty() {
                if !resolved_hint_already_pending(&session.local_evidence) {
                    session.local_evidence.push_str(&format!(
                        "\n[ANTI_LOOP_RESOLVED_HINT] Action(s) already satisfied their contract condition: {}; do NOT repeat them — proceed to any remaining unmet criterion or halt.\n",
                        state.satisfied_keys.join(", ")
                    ));
                    self.log(
                        "[ANTI-LOOP RESOLVED] All proposed actions already satisfy their required command condition; returning to Strategize for any remaining verification or remediation."
                            .to_string(),
                    );
                    return AntiLoopOutcome::NeedsStrategize;
                }
                return self.handle_empty_filtered_batch(session, &state.satisfied_keys);
            }
            return self.handle_empty_filtered_batch(session, &state.vetoed_keys);
        }

        if !state.vetoed_keys.is_empty() {
            let loop_obs = format!(
                "[LOOP_VETO] Dropped already-attempted action(s) from batch: {}. \
                 Proceeding with remaining valid action(s).",
                state.vetoed_keys.join(", ")
            );
            session.local_evidence.push_str(&loop_obs);
            session.local_evidence.push('\n');
        }

        AntiLoopOutcome::Proceed(state.filtered_actions)
    }

    fn evaluate_action_for_batch(
        &self,
        session: &mut EpistemicSession,
        action: AgentAction,
        state: &mut AntiLoopBatchState,
    ) {
        let action_key = attempt_key(session, &action);
        let attempt_count = session.global_action_attempt_count(&action_key);

        if is_refused_read_only_repeat(session, &action) {
            self.log(format!(
                "\x1b[1;31m>> [ANTI-LOOP] Action [{}] was already refused by the read-only gate; vetoing re-proposal.\x1b[0m",
                action_key
            ));
            state.refused_cmds.push(match &action {
                AgentAction::ExecuteCommand { command, .. } => command.clone(),
                _ => action_key.clone(),
            });
            state.vetoed_keys.push(action_key);
            return;
        }

        if let AgentAction::DiffPatch { path, search, replace, .. } = &action {
            if patch_already_applied(path, search, replace, &session.local_evidence) {
                self.log(format!(">> [ANTI-LOOP] Patch already applied to {}; dropped.", path));
                session.local_evidence.push_str(&format!(
                    "\n{} diff_patch already applied to {}; do not repeat it.\n",
                    crate::evidence_markers::tag::ANTI_LOOP,
                    path
                ));
                state.vetoed_keys.push(action_key);
                return;
            }
        }

        let bypass_antiloop_for_retention = session.compile_remediation.is_active()
            && matches!(
                action,
                AgentAction::PatchFunction { _thought_process: None, .. }
                    | AgentAction::ReadFunction { _thought_process: None, .. }
                    | AgentAction::ReadFileChunk { _thought_process: None, .. }
                    | AgentAction::ReadFile { _thought_process: None, .. }
            );

        let write_target_absent = is_retryable_absent_write(&action, attempt_count)
            || is_retryable_rejected_halt(&action, attempt_count as usize, &session.local_evidence);

        if attempt_count >= 1 && !bypass_antiloop_for_retention && !write_target_absent {
            self.handle_duplicate_action(session, action, action_key, attempt_count, state);
        } else {
            if attempt_count >= 1 {
                self.log(format!(
                    "\x1b[1;33m>> [ANTI-LOOP] Permitting repeated action [{}] (retention bypass or absent write target).\x1b[0m",
                    action_key
                ));
            }
            state.filtered_actions.push(action);
        }
    }

    fn handle_duplicate_action(
        &self,
        session: &EpistemicSession,
        action: AgentAction,
        action_key: String,
        attempt_count: u32,
        state: &mut AntiLoopBatchState,
    ) {
        match crate::anti_loop::classify_duplicate(
            &action,
            &session.contract,
            &session.local_evidence,
        ) {
            crate::anti_loop::FilterOutcome::ConditionSatisfied => {
                self.log(
                    "\x1b[1;32m>> [ANTI-LOOP RESOLVED] Required command already executed; condition satisfied. Skipping redispatch.\x1b[0m"
                        .to_string(),
                );
                state.condition_satisfied_seen = true;
                state.satisfied_keys.push(action_key);
            }
            crate::anti_loop::FilterOutcome::AllowRetry => {
                if attempt_count >= 3
                    && matches!(
                        &action,
                        AgentAction::ExecuteCommand { .. }
                            | AgentAction::WriteFile { .. }
                            | AgentAction::ReadFunction { .. }
                            | AgentAction::ReadFile { .. }
                            | AgentAction::ReadFileChunk { .. }
                    )
                {
                    self.log(format!(
                        "\x1b[1;31m>> [ANTI-LOOP] Command [{}] already attempted {} times without satisfying its contract; vetoing further retries.\x1b[0m",
                        action_key, attempt_count
                    ));
                    state.vetoed_keys.push(action_key);
                    return;
                }
                self.log(
                    "\x1b[1;33m>> [ANTI-LOOP] Duplicate required by contract with no marker; permitting retry.\x1b[0m"
                        .to_string(),
                );
                state.filtered_actions.push(action);
            }
            crate::anti_loop::FilterOutcome::FilterAndDecay => {
                self.log(format!(
                    "\x1b[1;31m>> [ANTI-LOOP] Duplicate action [{}] filtered from batch.\x1b[0m",
                    action_key
                ));
                state.vetoed_keys.push(action_key);
            }
        }
    }

    fn try_convert_refusal_to_halt(
        &self,
        session: &mut EpistemicSession,
        refused_cmds: &[String],
    ) -> Option<AntiLoopOutcome> {
        if refused_cmds.is_empty()
            || crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .contains(crate::evidence_markers::tag::REFUSAL_HALT_EMITTED)
        {
            return None;
        }
        let cmds: Vec<String> = refused_cmds.iter().map(|c| c.replace('`', "")).collect();
        let report = format!(
            "Read-only gate refusal finding: the read-only command gate refused the required command before execution, so no command output was collected and this audit criterion is not met. Refused command: {}. The read-only gate permits only allowlisted inspection commands and safe flags (rejecting non-allowlisted binaries/scripts, unsupported cargo subcommands, mutating flags, command substitution, and redirection).",
            cmds.join(" ; ")
        );
        session.local_evidence.push_str("[REFUSAL_HALT_EMITTED]\n");
        self.log(
            "\x1b[1;36m>> [ANTI-LOOP] Converting read-only refusal into a halt finding.\x1b[0m"
                .to_string(),
        );
        Some(AntiLoopOutcome::Proceed(vec![AgentAction::Halt {
            _thought_process: None,
            reasoning: report,
        }]))
    }

    fn handle_empty_filtered_batch(
        &self,
        session: &mut EpistemicSession,
        vetoed_keys: &[String],
    ) -> AntiLoopOutcome {
        self.decay_belief_for_vetoed_batch(session, vetoed_keys);

        let loop_obs = format_loop_veto_observation(vetoed_keys);
        session.local_evidence.push_str(&loop_obs);
        session.local_evidence.push('\n');

        const LOOP_VETO_BUDGET: usize = 6;
        const MIRROR_DELEGATION_TRIGGER: usize = 3;
        let stuck_count = consecutive_loop_vetoes(&session.local_evidence);

        if stuck_count >= 2 {
            if let Some(reread) = self.try_force_conformance_reread(session) {
                return reread;
            }
        }

        if let Some(mirror_outcome) =
            self.try_trigger_mirror_delegation(session, stuck_count, MIRROR_DELEGATION_TRIGGER)
        {
            return mirror_outcome;
        }

        if stuck_count >= LOOP_VETO_BUDGET {
            return self.handle_stuck_node_budget(session, stuck_count);
        }

        self.log(
            "[ANTI-LOOP RECOVERY] All actions in batch were duplicates; \
             hypothesis belief decayed to force pivot. Re-entering Strategize."
                .to_string(),
        );

        AntiLoopOutcome::NeedsStrategize
    }

    fn decay_belief_for_vetoed_batch(
        &self,
        session: &mut EpistemicSession,
        vetoed_keys: &[String],
    ) {
        let patch_fn_repeat = vetoed_keys.iter().any(|k| k.starts_with("patch_function:"));
        let edit_repeat = patch_fn_repeat
            || vetoed_keys
                .iter()
                .any(|k| k.starts_with("replace_lines:") || k.starts_with("diff_patch:"));
        let in_conformance_repair =
            crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED);
        let decay_amount = if in_conformance_repair {
            if edit_repeat {
                0.10
            } else {
                0.08
            }
        } else {
            0.20
        };
        if let Some(h_id) = session.best_hypothesis_id {
            Self::decay_hypothesis_belief(session, h_id, decay_amount);
            if let Some(node) = session.graph.nodes.get(&h_id) {
                self.log(format!(
                    "\x1b[1;31m>> [ANTI-LOOP] Repeated stale proposal -- decaying hypothesis belief to {:.2}\x1b[0m",
                    node.belief_score
                ));
            }
        }
    }

    fn try_trigger_mirror_delegation(
        &self,
        session: &mut EpistemicSession,
        stuck_count: usize,
        trigger: usize,
    ) -> Option<AntiLoopOutcome> {
        if stuck_count < trigger
            || std::env::var("NEXUS_MIRROR_DELEGATION").as_deref() != Ok("1")
            || crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .contains(crate::evidence_markers::tag::MIRROR_DELEGATION_REQUESTED)
        {
            return None;
        }
        let target_art = session.contract.required_artifact_paths.first()?;
        self.log(format!(
            "\x1b[1;36m>> [MIRROR] {} consecutive loop vetoes; requesting mirror delegation for `{}`.\x1b[0m",
            stuck_count, target_art.path
        ));
        session
            .local_evidence
            .push_str(&format!("[MIRROR_DELEGATION_REQUESTED] {}\n", target_art.path));
        Some(AntiLoopOutcome::NeedsStrategize)
    }

    fn handle_stuck_node_budget(
        &self,
        session: &mut EpistemicSession,
        stuck_count: usize,
    ) -> AntiLoopOutcome {
        if let Some(halt) = self.try_inject_stuck_halt(session) {
            return halt;
        }
        if let Some(reread) = self.try_force_conformance_reread(session) {
            return reread;
        }

        // Soft escape for the a4 class of failure:
        // repeated DiffPatch rejects where the file already contains the
        // desired end state. Do not kill the node; let the next strategize
        // turn see the idempotent success (or force a halt evaluation).
        let evidence = crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
        if evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_REJECTED)
            && (evidence.contains(crate::evidence_markers::tag::CURRENT_FILE_STATE)
                || evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK))
            && stuck_count >= 3
        {
            self.log(
                "\x1b[1;33m>> [STUCK NODE] DiffPatch rejects appear satisfied by current file state;                  forcing strategize instead of failing node.\x1b[0m"
                    .to_string(),
            );
            session.local_evidence.push_str(
                "[STUCK_NODE_SOFT] DiffPatch already matches desired end state; continuing.\n",
            );
            return AntiLoopOutcome::NeedsStrategize;
        }

        self.log(format!(
            "\x1b[1;31m>> [STUCK NODE] {} all-duplicate proposal batches with no new evidence. Failing node early.\x1b[0m",
            stuck_count
        ));
        session.local_evidence.push_str(
            "[STUCK_NODE] Repeated duplicate proposals with no new evidence; contract still unmet.\n",
        );
        AntiLoopOutcome::StuckNodeFailed { belief: session.graph.best_hypothesis_belief() }
    }

    fn try_inject_stuck_halt(&self, session: &mut EpistemicSession) -> Option<AntiLoopOutcome> {
        let recon_done = crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
            &session.contract,
            &session.local_evidence,
            1.0,
        );
        let already_injected =
            crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .contains(crate::evidence_markers::tag::STUCK_HALT_INJECTED);
        let has_unmet_command = session.contract.conditions.iter().any(|c| {
            matches!(
                c,
                crate::completion_engine::CompletionCondition::CommandMarkerAcquired
                    | crate::completion_engine::CompletionCondition::CommandExecutionVerified { .. }
            ) && !crate::cortical::contract_advance::condition_is_met(c, &session.local_evidence)
        });
        if !recon_done
            || already_injected
            || has_unmet_command
            || session.contract.is_mutation_task
            || !session.contract.required_artifact_paths.is_empty()
        {
            return None;
        }
        self.log(
            "\x1b[1;33m>> [STUCK NODE] Recon complete; injecting evidence-derived halt instead of failing.\x1b[0m"
                .to_string(),
        );
        session.local_evidence.push_str(
            "[STUCK_HALT_INJECTED] Injecting evidence-derived halt after repeated duplicate proposals.\n",
        );
        Some(AntiLoopOutcome::Proceed(vec![AgentAction::Halt {
            _thought_process: None,
            reasoning: crate::cortical_loop::strategize::auto_halt_report_gate_pass(
                &session.local_evidence,
            ),
        }]))
    }

    fn try_force_conformance_reread(
        &self,
        session: &mut EpistemicSession,
    ) -> Option<AntiLoopOutcome> {
        let reread_count =
            crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .matches("[STUCK_FORCED_REREAD]")
                .count();
        if reread_count >= 2
            || !session
                .local_evidence
                .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        {
            return None;
        }
        let path = find_stale_conformance_read_path(&session.local_evidence)?;
        self.log(format!(
            "\x1b[1;33m>> [STUCK FORCED REREAD] Stuck during conformance repair; forcing re-read of `{}`.\x1b[0m",
            path
        ));
        session.local_evidence.push_str(&format!(
            "[STUCK_FORCED_REREAD] Stuck during conformance repair. The next action MUST be read_file:{} to see the current file state. Do NOT propose any diff_patch until you have re-read the file.\n",
            path
        ));
        Some(AntiLoopOutcome::NeedsStrategize)
    }
}

fn is_refused_read_only_repeat(session: &EpistemicSession, action: &AgentAction) -> bool {
    session.contract.read_only
        && crate::cortical::read_only_gate::violates_read_only(action)
        && !crate::cortical::read_only_gate::is_required_report_write(
            action,
            &session.contract.required_artifact_paths,
        )
        && crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
            .contains(crate::evidence_markers::tag::READ_ONLY_VIOLATION)
}

fn format_loop_veto_observation(vetoed_keys: &[String]) -> String {
    let patch_fn_repeat = vetoed_keys.iter().any(|k| k.starts_with("patch_function:"));
    let edit_repeat = patch_fn_repeat
        || vetoed_keys
            .iter()
            .any(|k| k.starts_with("replace_lines:") || k.starts_with("diff_patch:"));
    let write_repeat = vetoed_keys.iter().any(|k| k.starts_with("write_file:"));
    if patch_fn_repeat {
        format!(
            "[LOOP_VETO] Identical patch_function body already attempted ({}). Do NOT repeat that body or keep editing that stalled symbol; write a genuinely different fix or patch the NEXT failing symbol.",
            vetoed_keys.join(", ")
        )
    } else if edit_repeat {
        format!(
            "[LOOP_VETO] Identical replace_lines/diff_patch already attempted ({}). Change the target line range, fix indentation, or use `diff_patch` -- NEVER repeat the prior edit.",
            vetoed_keys.join(", ")
        )
    } else if write_repeat {
        format!(
            "[LOOP_VETO] Identical write_file content already attempted ({}). \
             Do not resend it. If this is a report, add new findings from evidence. If the file is already written and read back, emit `halt`.",
            vetoed_keys.join(", ")
        )
    } else {
        format!(
            "[LOOP_VETO] All proposed actions already attempted: {}. \
             Must choose different action(s).",
            vetoed_keys.join(", ")
        )
    }
}

fn find_stale_conformance_read_path(evidence: &str) -> Option<String> {
    evidence
        .lines()
        .rev()
        .find(|l| l.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED))
        .and_then(|l| {
            l.find('`').and_then(|i| l[i + 1..].find('`').map(|j| l[i + 1..i + 1 + j].to_string()))
        })
        .filter(|path| {
            let last_read = evidence.rfind(&format!("[READ_OK] {}", path));
            let last_mut = [
                evidence.rfind(&format!("[WRITE_OK] {}", path)),
                evidence.rfind(&format!("[REPLACE_LINES_OK] {}", path)),
                evidence.rfind(&format!("[DIFF_PATCH_OK] {}", path)),
                evidence
                    .rfind(&format!("[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}`", path)),
            ]
            .into_iter()
            .flatten()
            .max();
            last_mut.is_some_and(|m| last_read.is_none_or(|r| m > r))
        })
}

/// Actions whose result depends on the current state of the workspace. The same
/// command / read / search is NOT a duplicate once a mutation has landed in
/// between (re-running a failing command after patching its target; re-reading a
/// file after editing it).
fn is_state_sensitive(action: &AgentAction) -> bool {
    matches!(
        action,
        AgentAction::ExecuteCommand { _thought_process: None, .. }
            | AgentAction::ReadFile { _thought_process: None, .. }
            | AgentAction::ReadFileChunk { _thought_process: None, .. }
            | AgentAction::ReadFunction { _thought_process: None, .. }
            | AgentAction::SearchCode { _thought_process: None, .. }
            | AgentAction::DiffPatch { .. }
    )
}

/// Number of physical mutation markers recorded so far in the session evidence.
pub(crate) fn mutation_epoch(evidence: &str) -> usize {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    clean
        .lines()
        .filter(|l| {
            l.trim_start()
                .strip_prefix('[')
                .and_then(|r| r.split(']').next())
                .map(|m| {
                    matches!(
                        m,
                        "WRITE_OK"
                            | "PATCH_FUNCTION_OK"
                            | "DIFF_PATCH_OK"
                            | "REPLACE_LINES_OK"
                            | "WRITE_CONFORMANCE_FAILED"
                    ) || m.starts_with("ATOMIC_PATCH")
                        || m.starts_with("SYNTHESIZE")
                })
                .unwrap_or(false)
        })
        .count()
}

/// Anti-loop attempt key: the canonical action key, plus the mutation epoch for
/// state-sensitive actions so a repeat after a real change is a new attempt.
pub(crate) fn attempt_key_for(action: &AgentAction, evidence: &str) -> String {
    let base = crate::cortical::action_identity::action_key(action);
    let key = if is_state_sensitive(action) {
        format!("{}@m{}", base, mutation_epoch(evidence))
    } else {
        base
    };
    let is_read = matches!(
        action,
        AgentAction::ReadFile { .. }
            | AgentAction::ReadFileChunk { .. }
            | AgentAction::ReadFunction { .. }
    );
    let rejections = evidence
        .lines()
        .filter(|l| {
            l.starts_with(crate::evidence_markers::tag::WRITE_TRUNCATION)
                && l.contains("rejected for a bad citation")
        })
        .count();
    if is_read && rejections > 0 {
        format!("{}@c{}", key, rejections)
    } else {
        key
    }
}

pub(crate) fn attempt_key(session: &EpistemicSession, action: &AgentAction) -> String {
    attempt_key_for(action, &session.local_evidence)
}

/// A repeated WriteFile is not a duplicate if its previous effect is gone
/// (reverted, or never landed): the target is physically absent. Capped so an
/// identical write that keeps failing still trips the veto.
fn is_retryable_absent_write(action: &AgentAction, attempt_count: u32) -> bool {
    attempt_count <= 2
        && matches!(
            action,
            AgentAction::WriteFile { _thought_process: None, path, .. }
                if !std::path::Path::new(path.trim()).exists()
        )
}

/// Number of all-duplicate LOOP_VETO lines since the last physical success
/// marker (`[..._OK]`). An interleaved success means the node made progress,
/// so the stuck budget measures consecutive stalls, not lifetime vetoes.
fn consecutive_loop_vetoes(evidence: &str) -> usize {
    let mut count = 0usize;
    for l in evidence.lines().rev() {
        if l.strip_prefix(crate::evidence_markers::tag::LOOP_VETO).is_some_and(|r| {
            r.starts_with(" All proposed actions already attempted") || r.starts_with(" Identical ")
        }) {
            count += 1;
        } else if l
            .trim_start()
            .strip_prefix('[')
            .and_then(|r| r.split(']').next())
            .map(|m| m.ends_with("_OK"))
            .unwrap_or(false)
        {
            break;
        }
    }
    count
}

/// True when this patch's effect is already on disk from an earlier success.
fn patch_already_applied(path: &str, search: &str, replace: &str, evidence: &str) -> bool {
    let logged = evidence.lines().any(|l| {
        l.strip_prefix(crate::evidence_markers::tag::DIFF_PATCH_OK)
            .and_then(|r| r.strip_prefix(" Applied changes to "))
            .is_some_and(|p| crate::evidence_paths::paths_equivalent(p.trim(), path))
    });
    logged
        && !replace.is_empty()
        && std::fs::read_to_string(path)
            .is_ok_and(|now| now.contains(replace) && !now.contains(search))
}

#[cfg(test)]
mod patch_applied_tests {
    #[test]
    fn patch_applied() {
        let p = std::env::temp_dir().join(format!("pa_{}.toml", std::process::id()));
        std::fs::write(&p, "retries = 5\n").unwrap();
        let p = p.to_str().unwrap();
        let ev =
            format!("{} Applied changes to {p}\n", crate::evidence_markers::tag::DIFF_PATCH_OK);
        let f = super::patch_already_applied;
        assert!(f(p, "retries = 3", "retries = 5", &ev));
        assert!(!f(p, "retries = 3", "retries = 5", ""));
        assert!(!f(p, "retries = 5", "retries = 7", &ev));
        std::fs::remove_file(p).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VETO: &str =
        "[LOOP_VETO] All proposed actions already attempted: k. Must choose different action(s).";

    #[test]
    fn empty_evidence_is_zero() {
        assert_eq!(consecutive_loop_vetoes(""), 0);
    }

    #[test]
    fn counts_trailing_vetoes() {
        let ev = format!("{VETO}\n{VETO}\n{VETO}\n");
        assert_eq!(consecutive_loop_vetoes(&ev), 3);
    }

    #[test]
    fn success_marker_resets_the_budget() {
        let ev = format!("{VETO}\n{VETO}\n[WRITE_OK] path=a.rs\n{VETO}\n");
        assert_eq!(consecutive_loop_vetoes(&ev), 1);
    }

    #[test]
    fn six_vetoes_interleaved_with_progress_do_not_trip_the_budget() {
        let mut ev = String::new();
        for _ in 0..6 {
            ev.push_str(VETO);
            ev.push('\n');
            ev.push_str("[READ_OK] path=a.rs\n");
        }
        assert!(consecutive_loop_vetoes(&ev) < 6);
    }

    #[test]
    fn six_consecutive_vetoes_do_trip_the_budget() {
        let mut ev = String::from("[COMPILE_OK] fine\n");
        for _ in 0..6 {
            ev.push_str(VETO);
            ev.push('\n');
        }
        assert_eq!(consecutive_loop_vetoes(&ev), 6);
    }

    #[test]
    fn non_success_markers_do_not_reset() {
        let ev =
            format!("{VETO}\n[CRITIC_VETO] x\n[STRATEGY_VIOLATION] y\n[HALT_REJECTED] z\n{VETO}\n");
        assert_eq!(consecutive_loop_vetoes(&ev), 2);
    }

    fn write_action(path: &str) -> AgentAction {
        serde_json::from_value(
            serde_json::json!({"type": "write_file", "path": path, "content": "x"}),
        )
        .expect("write_file JSON must deserialize as AgentAction")
    }

    #[test]
    fn absent_write_target_is_retryable_up_to_the_cap() {
        let a = write_action("/nonexistent_antiloop_dir/nope.rs");
        assert!(is_retryable_absent_write(&a, 1));
        assert!(is_retryable_absent_write(&a, 2));
        assert!(!is_retryable_absent_write(&a, 3));
    }

    #[test]
    fn existing_write_target_is_a_real_duplicate() {
        let p = std::env::temp_dir().join("antiloop_existing_target_test.txt");
        std::fs::write(&p, "x").unwrap();
        let a = write_action(&p.to_string_lossy());
        assert!(!is_retryable_absent_write(&a, 1));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn non_write_actions_never_bypass() {
        let a: AgentAction = serde_json::from_value(
            serde_json::json!({"type": "read_file", "path": "/nonexistent_antiloop_dir/x.rs"}),
        )
        .expect("read_file JSON must deserialize as AgentAction");
        assert!(!is_retryable_absent_write(&a, 1));
    }
}

#[cfg(test)]
mod attempt_key_tests {
    use super::*;

    fn cmd(c: &str) -> AgentAction {
        serde_json::from_value(serde_json::json!({"type": "execute_command", "command": c}))
            .expect("execute_command JSON must deserialize as AgentAction")
    }

    #[test]
    fn same_command_gets_a_new_key_after_a_mutation() {
        let a = cmd("python3 -c 'print(1)'");
        let before = "[ACTION FAILED] exit 1\n";
        let after = "[ACTION FAILED] exit 1\n[PATCH_FUNCTION_OK] m.py:divide\n";
        assert_eq!(attempt_key_for(&a, before), attempt_key_for(&a, before));
        assert_ne!(attempt_key_for(&a, before), attempt_key_for(&a, after));
    }

    #[test]
    fn write_actions_ignore_the_epoch() {
        let w: AgentAction = serde_json::from_value(
            serde_json::json!({"type": "write_file", "path": "a.txt", "content": "x"}),
        )
        .expect("write_file JSON must deserialize as AgentAction");
        assert_eq!(attempt_key_for(&w, ""), attempt_key_for(&w, "[WRITE_OK] a.txt\n"));
    }

    #[test]
    fn epoch_counts_only_mutation_markers() {
        let ev = "[CMD_OK] x\n[WRITE_OK] a\n[READ_OK] b\n[PATCH_FUNCTION_OK] c\n[WRITE_NOOP] d\n";
        assert_eq!(mutation_epoch(ev), 2);
        assert_eq!(mutation_epoch(""), 0);
    }
}

/// A repeated HALT is not a duplicate when its earlier rejection was for a
/// cause the mission has since addressed: a `[HALT_REJECTED]` marker exists and
/// new physical evidence landed after it. Capped so an unsatisfiable mission
/// still trips the stuck-node veto.
fn is_retryable_rejected_halt(
    action: &crate::agent_protocol::AgentAction,
    attempt_count: usize,
    evidence: &str,
) -> bool {
    if !matches!(action, crate::agent_protocol::AgentAction::Halt { .. }) || attempt_count > 3 {
        return false;
    }
    let cleaned = crate::evidence_ledger::strip_read_bodies_for_markers(evidence);
    let records = crate::evidence_ledger::parse_records(&cleaned);
    let Some(reject_idx) = records.iter().rposition(|record| {
        matches!(&record.event, crate::evidence_ledger::EvidenceEvent::HaltRejected { .. })
    }) else {
        return false;
    };
    records.iter().skip(reject_idx + 1).any(|record| {
        use crate::evidence_ledger::{ControlSignal, EvidenceEvent};
        matches!(
            &record.event,
            EvidenceEvent::CmdOk { .. }
                | EvidenceEvent::WriteOk { .. }
                | EvidenceEvent::ReadOk { .. }
                | EvidenceEvent::ReadChunkOk { .. }
                | EvidenceEvent::ReadFunctionOk { .. }
                | EvidenceEvent::SearchCodeOk { .. }
                | EvidenceEvent::SearchCheckedOk { .. }
                | EvidenceEvent::Signal { signal: ControlSignal::TestOk, .. }
        )
    })
}

#[cfg(test)]
mod halt_retry_tests {
    use super::is_retryable_rejected_halt;
    use crate::agent_protocol::AgentAction;

    fn halt() -> AgentAction {
        AgentAction::Halt { _thought_process: None, reasoning: "done".to_string() }
    }

    const REJ: &str =
        "[HALT_REJECTED] Deterministic completion contract not satisfied. Unmet: [\"CommandMarkerAcquired\"]\n";

    #[test]
    fn no_rejection_means_not_retryable() {
        assert!(!is_retryable_rejected_halt(&halt(), 1, "[WRITE_OK] a.md\n"));
    }

    #[test]
    fn rejection_without_new_evidence_is_not_retryable() {
        let ev = format!("[WRITE_OK] a.md\n{REJ}\n[NODE PHASE] fix it\n");
        assert!(!is_retryable_rejected_halt(&halt(), 1, &ev));
    }

    #[test]
    fn new_evidence_after_rejection_allows_retry() {
        let ev = format!("{REJ}[CMD_OK] Command: cargo metadata --no-deps\n");
        assert!(is_retryable_rejected_halt(&halt(), 1, &ev));
    }

    #[test]
    fn evidence_before_the_rejection_does_not_count() {
        let ev = format!("[CMD_OK] Command: ls\n{REJ}");
        assert!(!is_retryable_rejected_halt(&halt(), 1, &ev));
    }

    #[test]
    fn search_checked_evidence_after_rejection_allows_retry() {
        let ev = format!("{REJ}[SEARCH_CHECKED_OK] Path: bins | Query: 'unimplemented!'");
        assert!(is_retryable_rejected_halt(&halt(), 1, &ev));
    }

    #[test]
    fn read_chunk_evidence_after_rejection_allows_retry() {
        let ev = format!(
            "{REJ}[READ_CHUNK_OK] File: src/lib.rs | Lines 1-50 of 100\nCONTENT:\nfn main() {{}}"
        );
        assert!(is_retryable_rejected_halt(&halt(), 1, &ev));
    }

    #[test]
    fn retry_is_capped() {
        let ev = format!("{REJ}[CMD_OK] Command: ls\n");
        assert!(is_retryable_rejected_halt(&halt(), 3, &ev));
        assert!(!is_retryable_rejected_halt(&halt(), 4, &ev));
    }

    #[test]
    fn resolved_hint_pending_resets_after_new_ok_evidence() {
        let pending = "[CMD_OK] ls\n[ANTI_LOOP_RESOLVED_HINT] Action(s) already satisfied\n";
        assert!(super::resolved_hint_already_pending(pending));
        let cleared = format!("{pending}[READ_OK] foo.rs\n");
        assert!(!super::resolved_hint_already_pending(&cleared));
    }
}
