// crates/runtime_core/src/cortical/critic_filter.rs

use crate::agent_protocol::AgentAction;
use crate::cognition::epistemic_session::EpistemicSession;
use crate::cortical_loop::CorticalLoop;

pub(crate) enum AntiLoopOutcome {
    Proceed(Vec<AgentAction>),
    NeedsStrategize,
    StuckNodeFailed { belief: f32 },
}

impl CorticalLoop {
    /// Filters duplicate actions, applies retention bypass during compile remediation,
    /// enforces anti-loop belief penalties, and trips the stuck-node budget.
    pub(crate) fn filter_anti_loop(
        &mut self,
        session: &mut EpistemicSession,
        actions: Vec<AgentAction>,
    ) -> AntiLoopOutcome {
        let mut filtered_actions: Vec<AgentAction> = Vec::with_capacity(actions.len());
        let mut vetoed_keys: Vec<String> = Vec::new();
        let mut condition_satisfied_seen = false;
        let mut refused_cmds: Vec<String> = Vec::new();

        for action in actions {
            let action_key = attempt_key(session, &action);
            let attempt_count = session.global_action_attempt_count(&action_key);

            // REFUSED-ACTION VETO: the read-only gate refuses before an action
            // ever counts as attempted, so classify_duplicate never sees it and
            // the same refused proposal was re-admitted every turn (60-turn
            // spin). Once a refusal marker exists, veto repeats of any action
            // the gate would refuse again.
            if session.contract.read_only
                && crate::cortical::read_only_gate::violates_read_only(&action)
                && !crate::cortical::read_only_gate::is_required_report_write(
                    &action,
                    &session.contract.required_artifact_paths,
                )
                && crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                    .contains(crate::evidence_markers::tag::READ_ONLY_VIOLATION)
            {
                self.log(format!(
                    "\x1b[1;31m>> [ANTI-LOOP] Action [{}] was already refused by the read-only gate; vetoing re-proposal.\x1b[0m",
                    action_key
                ));
                refused_cmds.push(match &action {
                    AgentAction::ExecuteCommand { command, .. } => command.clone(),
                    _ => action_key.clone(),
                });
                vetoed_keys.push(action_key);
                continue;
            }

            // STRICT ANTI-LOOP:
            // An identical action that has already crossed the execution
            // boundary is not new evidence. Drop it from the batch, but
            // let never-attempted sibling actions in the same proposal
            // proceed -- one stale action must not starve the rest.
            //
            // EXCEPTION — active compile remediation:
            // While a retention episode is open, the on-disk source is
            // known to have changed since the previously-recorded attempt.
            if let AgentAction::DiffPatch { path, search, replace, .. } = &action {
                if patch_already_applied(path, search, replace, &session.local_evidence) {
                    self.log(format!(">> [ANTI-LOOP] Patch already applied to {}; dropped.", path));
                    session.local_evidence.push_str(&format!(
                        "\n{} diff_patch already applied to {}; do not repeat it.\n",
                        crate::evidence_markers::tag::ANTI_LOOP,
                        path
                    ));
                    vetoed_keys.push(action_key);
                    continue;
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

            // A repeated WriteFile is not a duplicate if its previous effect is
            // gone (reverted, or never landed): the target is physically absent.
            // Capped so an identical write that keeps failing still trips the veto.
            let write_target_absent = is_retryable_absent_write(&action, attempt_count)
                || is_retryable_rejected_halt(
                    &action,
                    attempt_count as usize,
                    &session.local_evidence,
                );

            if attempt_count >= 1 && !bypass_antiloop_for_retention && !write_target_absent {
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
                        condition_satisfied_seen = true;
                    }
                    crate::anti_loop::FilterOutcome::AllowRetry => {
                        // RETRY CAP: AllowRetry exists for transient failures. A
                        // deterministic failure (e.g. permission denied) would be
                        // retried until the turn budget is gone, so stop
                        // re-admitting the same command after 3 attempts.
                        if attempt_count >= 3
                            && matches!(
                                &action,
                                AgentAction::ExecuteCommand { .. } | AgentAction::WriteFile { .. }
                            )
                        {
                            self.log(format!(
                                "\x1b[1;31m>> [ANTI-LOOP] Command [{}] already attempted {} times without satisfying its contract; vetoing further retries.\x1b[0m",
                                action_key, attempt_count
                            ));
                            vetoed_keys.push(action_key);
                            continue;
                        }
                        self.log(
                            "\x1b[1;33m>> [ANTI-LOOP] Duplicate required by contract with no marker; permitting retry.\x1b[0m"
                                .to_string(),
                        );
                        filtered_actions.push(action);
                    }
                    crate::anti_loop::FilterOutcome::FilterAndDecay => {
                        self.log(format!(
                            "\x1b[1;31m>> [ANTI-LOOP] Duplicate action [{}] filtered from batch.\x1b[0m",
                            action_key
                        ));
                        vetoed_keys.push(action_key);
                    }
                }
            } else {
                if attempt_count >= 1 {
                    self.log(format!(
                        "\x1b[1;33m>> [ANTI-LOOP] Permitting repeated action [{}] (retention bypass or absent write target).\x1b[0m",
                        action_key
                    ));
                }
                filtered_actions.push(action);
            }
        }

        // REFUSAL -> HALT: when every proposed action was refused by the
        // read-only gate, report the refusal as a halt finding (once per node)
        // instead of spinning until belief decays.
        if filtered_actions.is_empty()
            && !refused_cmds.is_empty()
            && !crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .contains(crate::evidence_markers::tag::REFUSAL_HALT_EMITTED)
        {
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
            return AntiLoopOutcome::Proceed(vec![AgentAction::Halt {
                _thought_process: None,
                reasoning: report,
            }]);
        }

        if filtered_actions.is_empty() && condition_satisfied_seen && vetoed_keys.is_empty() {
            self.log(
                "[ANTI-LOOP RESOLVED] All proposed actions already satisfy their required command condition; returning to Strategize for any remaining verification or remediation."
                    .to_string(),
            );
            return AntiLoopOutcome::NeedsStrategize;
        }

        if filtered_actions.is_empty() {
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

            let write_repeat = vetoed_keys.iter().any(|k| k.starts_with("write_file:"));
            let loop_obs = if patch_fn_repeat {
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
                     You MUST rewrite `content` with substantially new, expanded findings from evidence — NEVER repeat the prior text.",
                    vetoed_keys.join(", ")
                )
            } else {
                format!(
                    "[LOOP_VETO] All proposed actions already attempted: {}. \
                     Must choose different action(s).",
                    vetoed_keys.join(", ")
                )
            };
            session.local_evidence.push_str(&loop_obs);
            session.local_evidence.push('\n');

            const LOOP_VETO_BUDGET: usize = 6;
            const MIRROR_DELEGATION_TRIGGER: usize = 3;
            let stuck_count = consecutive_loop_vetoes(&session.local_evidence);

            if stuck_count >= MIRROR_DELEGATION_TRIGGER
                && std::env::var("NEXUS_MIRROR_DELEGATION").as_deref() == Ok("1")
                && !crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                    .contains(crate::evidence_markers::tag::MIRROR_DELEGATION_REQUESTED)
            {
                if let Some(target_art) = session.contract.required_artifact_paths.first() {
                    self.log(format!(
                        "\x1b[1;36m>> [MIRROR] {} consecutive loop vetoes; requesting mirror delegation for `{}`.\x1b[0m",
                        stuck_count, target_art.path
                    ));
                    session
                        .local_evidence
                        .push_str(&format!("[MIRROR_DELEGATION_REQUESTED] {}\n", target_art.path));
                    return AntiLoopOutcome::NeedsStrategize;
                }
            }

            if stuck_count >= LOOP_VETO_BUDGET {
                let recon_done =
                    crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                        &session.contract,
                        &session.local_evidence,
                        1.0,
                    );
                let already_injected =
                    crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                        .contains(crate::evidence_markers::tag::STUCK_HALT_INJECTED);
                if recon_done
                    && !already_injected
                    && !session.contract.is_mutation_task
                    && session.contract.required_artifact_paths.is_empty()
                {
                    self.log(
                        "\x1b[1;33m>> [STUCK NODE] Recon complete; injecting evidence-derived halt instead of failing.\x1b[0m"
                            .to_string(),
                    );
                    session.local_evidence.push_str(
                        "[STUCK_HALT_INJECTED] Injecting evidence-derived halt after repeated duplicate proposals.\n",
                    );
                    return AntiLoopOutcome::Proceed(vec![AgentAction::Halt {
                        _thought_process: None,
                        reasoning: crate::cortical_loop::strategize::auto_halt_report_gate_pass(
                            &session.local_evidence,
                        ),
                    }]);
                }
                // STUCK-FORCED-REREAD: if stuck during conformance repair,
                // inject a forced re-read of the failing file instead of
                // failing the node. The strategist's file-state model is
                // stale after patches; a re-read breaks the spiral.
                {
                    let reread_count = crate::cortical::util::strip_read_bodies_for_markers(
                        &session.local_evidence,
                    )
                    .matches("[STUCK_FORCED_REREAD]")
                    .count();
                    if reread_count < 2
                        && session
                            .local_evidence
                            .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                    {
                        let failing_path = session
                            .local_evidence
                            .lines()
                            .rev()
                            .find(|l| {
                                l.starts_with(
                                    crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED,
                                )
                            })
                            .and_then(|l| {
                                l.find('`').and_then(|i| {
                                    l[i + 1..].find('`').map(|j| l[i + 1..i + 1 + j].to_string())
                                })
                            })
                            .filter(|path| {
                                let last_read =
                                    session.local_evidence.rfind(&format!("[READ_OK] {}", path));
                                let last_mut = [
                                    session.local_evidence.rfind(&format!("[WRITE_OK] {}", path)),
                                    session
                                        .local_evidence
                                        .rfind(&format!("[REPLACE_LINES_OK] {}", path)),
                                    session
                                        .local_evidence
                                        .rfind(&format!("[DIFF_PATCH_OK] {}", path)),
                                    session.local_evidence.rfind(&format!(
                                        "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}`",
                                        path
                                    )),
                                ]
                                .into_iter()
                                .flatten()
                                .max();
                                last_mut.is_some_and(|m| last_read.is_none_or(|r| m > r))
                            });
                        if let Some(path) = failing_path {
                            self.log(format!(
                                "\x1b[1;33m>> [STUCK FORCED REREAD] Stuck during conformance repair; forcing re-read of `{}`.\x1b[0m",
                                path
                            ));
                            session.local_evidence.push_str(&format!(
                                "[STUCK_FORCED_REREAD] Stuck during conformance repair. The next action MUST be read_file:{} to see the current file state. Do NOT propose any diff_patch until you have re-read the file.\n",
                                path
                            ));
                            return AntiLoopOutcome::NeedsStrategize;
                        }
                    }
                }
                self.log(format!(
                    "\x1b[1;31m>> [STUCK NODE] {} all-duplicate proposal batches with no new evidence. Failing node early.\x1b[0m",
                    stuck_count
                ));
                session.local_evidence.push_str(
                    "[STUCK_NODE] Repeated duplicate proposals with no new evidence; contract still unmet.\n",
                );
                return AntiLoopOutcome::StuckNodeFailed {
                    belief: session.graph.best_hypothesis_belief(),
                };
            }

            self.log(
                "[ANTI-LOOP RECOVERY] All actions in batch were duplicates; \
                 hypothesis belief decayed to force pivot. Re-entering Strategize."
                    .to_string(),
            );

            return AntiLoopOutcome::NeedsStrategize;
        }

        if !vetoed_keys.is_empty() {
            let loop_obs = format!(
                "[LOOP_VETO] Dropped already-attempted action(s) from batch: {}. \
                 Proceeding with remaining valid action(s).",
                vetoed_keys.join(", ")
            );
            session.local_evidence.push_str(&loop_obs);
            session.local_evidence.push('\n');
        }

        AntiLoopOutcome::Proceed(filtered_actions)
    }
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
    if is_state_sensitive(action) {
        format!("{}@m{}", base, mutation_epoch(evidence))
    } else {
        base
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
    let Some(rej) = evidence.rfind(crate::evidence_markers::tag::HALT_REJECTED) else {
        return false;
    };
    // Skip the rejection line itself so its text cannot count as new evidence.
    let after = evidence[rej..].split_once('\n').map(|(_, rest)| rest).unwrap_or("");
    [
        crate::evidence_markers::tag::CMD_OK,
        crate::evidence_markers::tag::WRITE_OK,
        crate::evidence_markers::tag::READ_OK,
        crate::evidence_markers::tag::READ_CHUNK_OK,
        crate::evidence_markers::tag::READ_FUNCTION_OK,
        crate::evidence_markers::tag::SEARCH_CODE_OK,
        crate::evidence_markers::tag::SEARCH_CHECKED_OK,
        crate::evidence_markers::tag::TEST_OK,
    ]
    .iter()
    .any(|m| after.contains(m))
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
}
