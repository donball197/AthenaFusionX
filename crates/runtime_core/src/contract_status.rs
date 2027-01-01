use crate::evidence_markers::{has_mutation_marker, has_recon_marker};

#[derive(Debug, Clone, PartialEq)]
pub enum ContractStatus {
    Satisfied,
    RejectedMutation,
    PartialEvidence,
    NoEvidence,
}

pub struct ContractEvaluator;

impl ContractEvaluator {
    pub fn evaluate(
        contract: &crate::completion_engine::SubgoalContract,
        local_evidence: &str,
        current_belief: f32,
    ) -> ContractStatus {
        let missing: Vec<&str> = contract
            .required_artifact_paths
            .iter()
            .map(|a| a.path.as_str())
            .filter(|p| !crate::evidence_markers::has_artifact_write(local_evidence, p))
            .collect();

        // REGRESSION FIX (missing-artifact early return): missing artifacts
        // must NOT unconditionally classify NoEvidence. They guarantee
        // contract_satisfied == false below, so the flow reaches the final
        // block and correctly returns PartialEvidence when mutation or recon
        // markers are present.
        let has_mutation = has_mutation_marker(local_evidence);
        let has_recon = has_recon_marker(local_evidence);

        // IMPORTANT: An artifact write proves only that the mutation/write action
        // succeeded. It does NOT prove that the enclosing objective is satisfied.
        // Compound objectives must continue through their full evidence contract.
        if contract.is_mutation_task && !has_mutation {
            return if has_recon {
                ContractStatus::PartialEvidence
            } else {
                ContractStatus::NoEvidence
            };
        }

        // The typed completion contract is the sole authority for
        // mission satisfaction. Mutation/write markers and belief are
        // evidence, not proof of the enclosing objective.
        // Missing artifacts can never satisfy the contract, but must not
        // short-circuit the classification.
        let contract_satisfied = missing.is_empty()
            && crate::completion_engine::SubgoalCompletionEngine::evaluate(
                contract,
                local_evidence,
                current_belief,
            );

        if contract_satisfied {
            ContractStatus::Satisfied
        } else if has_mutation || has_recon {
            ContractStatus::PartialEvidence
        } else {
            ContractStatus::NoEvidence
        }
    }
}

/// BUG-19: deterministic contract-progress predicate used by the
/// critic gate. True iff at least one proposed action would satisfy
/// a currently-UNMET completion condition. No LLM involvement — the
/// question "does this proposal advance the contract?" has a
/// deterministic answer, and the LLM critic answered it
/// non-deterministically (task 2: identical 1-of-6 proposals were
/// approved on turns 13/24/28 and vetoed on 19/45/56).
pub(crate) fn proposal_advances_contract(
    proposal: &[crate::agent_protocol::AgentAction],
    contract: &crate::completion_engine::SubgoalContract,
    local_evidence: &str,
) -> bool {
    proposal.iter().any(|action| {
        contract.conditions.iter().any(|cond| {
            !crate::cortical::contract_advance::condition_is_met(cond, local_evidence)
                && action_would_satisfy_with_evidence(action, cond, local_evidence)
        })
    })
}

#[cfg(test)]
fn action_would_satisfy(
    action: &crate::agent_protocol::AgentAction,
    cond: &crate::completion_engine::CompletionCondition,
) -> bool {
    action_would_satisfy_with_evidence(action, cond, "")
}

fn action_would_satisfy_with_evidence(
    action: &crate::agent_protocol::AgentAction,
    cond: &crate::completion_engine::CompletionCondition,
    local_evidence: &str,
) -> bool {
    use crate::agent_protocol::AgentAction as A;
    use crate::completion_engine::CompletionCondition as C;
    match (action, cond) {
        // A SearchCode emits `[SEARCH_CODE_OK] Path: <p> | Query: '<q>'`,
        // which search_checked_satisfied() accepts as proof that
        // SearchCheckedAcquired{target:"<leaf>:<term>"} was checked.
        (A::SearchCode { .. }, C::SearchCheckedAcquired { target })
        | (A::ExecuteCommand { .. }, C::SearchCheckedAcquired { target }) => {
            crate::cortical::contract_advance::search_action_matches_target(action, target)
        }
        (A::SearchCode { .. }, C::SearchMarkerAcquired) => true,
        (A::SearchCode { .. }, C::SearchTermAcquired { term }) => {
            crate::cortical::contract_advance::search_action_matches_target(action, term)
        }
        (A::SearchMemory { .. }, C::SearchMemoryMarkerAcquired) => true,
        (A::ReadFile { .. }, C::ReadMarkerAcquired)
        | (A::ReadFileChunk { .. }, C::ReadMarkerAcquired)
        | (A::ReadFunction { .. }, C::ReadMarkerAcquired) => true,
        // Path-bound reads emit [READ_OK] / [READ_CHUNK_OK] / [READ_FUNCTION_OK].
        (A::ReadFile { path, .. }, C::ReadPathAcquired { path: want })
        | (A::ReadFileChunk { path, .. }, C::ReadPathAcquired { path: want })
        | (A::ReadFunction { path, .. }, C::ReadPathAcquired { path: want }) => {
            crate::cortical::contract_advance::same_workspace_path(path, want)
                || (!local_evidence.is_empty()
                    && crate::evidence_paths::is_module_dir_in_evidence(local_evidence, want)
                    && crate::evidence_paths::path_inside_module_dir(path, want))
        }
        (A::ReadFile { path, .. }, C::ReadFullPathAcquired { path: want })
        | (A::ReadFileChunk { path, .. }, C::ReadFullPathAcquired { path: want }) => {
            crate::cortical::contract_advance::same_workspace_path(path, want)
        }
        (
            A::ReadFunction { path, function_name, .. },
            C::ReadFunctionMarkerAcquired { path: want, function_name: wf },
        ) => {
            crate::cortical::contract_advance::same_workspace_path(path, want)
                && function_name.trim() == wf.trim()
        }
        (
            A::ReadFile { .. }
            | A::ReadFileChunk { .. }
            | A::ReadFunction { .. }
            | A::SearchCode { .. },
            C::SourceCodeEvidenceRequired,
        ) => true,
        (
            A::PatchFunction { .. }
            | A::ReplaceLines { .. }
            | A::PatchFile { .. }
            | A::AtomicPatch { .. },
            C::PatchMarkerAcquired,
        ) => true,
        (A::DiffPatch { search, replace, .. }, C::PatchMarkerAcquired) => {
            !search.trim().is_empty() && search != replace
        }
        (_, C::PatchPathAcquired { kind, path: want, function_name }) => {
            crate::cortical::contract_advance::patch_action_matches_condition(
                action,
                kind,
                want,
                function_name.as_deref(),
            )
        }
        // BUG-19 gap exposed by the task_1 diagnostic: write-producing
        // actions satisfy write contracts, but the previous match had no
        // arms for them. A `write_file { audit/cargo_check.txt }` proposal
        // that would resolve `WritePathAcquired{audit/cargo_check.txt}`
        // fell through to `_ => false`, was vetoed by the LLM critic on
        // subjective judgment, and the node spun out on repeat-vetoes
        // until belief exhausted at 0.02.

        // Any write action satisfies a bare write marker.
        (A::WriteFile { .. }, C::WriteMarkerAcquired)
        | (A::PatchFunction { .. }, C::WriteMarkerAcquired)
        | (A::PatchFile { .. }, C::WriteMarkerAcquired)
        | (A::ReplaceLines { .. }, C::WriteMarkerAcquired)
        | (A::AtomicPatch { .. }, C::WriteMarkerAcquired)
        | (A::SynthesizeReport { .. }, C::WriteMarkerAcquired) => true,
        (A::DiffPatch { search, replace, .. }, C::WriteMarkerAcquired) => {
            !search.trim().is_empty() && search != replace
        }

        // Path-bound writes: match path or a suffix of it (allows the
        // contract's relative form and the executor's absolute form to
        // reconcile, same tolerance as ReadPathAcquired above).
        (A::DiffPatch { path, search, replace, .. }, C::WritePathAcquired { path: want }) => {
            crate::cortical::contract_advance::same_workspace_path(path, want)
                && !search.trim().is_empty()
                && search != replace
        }
        (A::WriteFile { path, .. }, C::WritePathAcquired { path: want })
        | (A::PatchFunction { path, .. }, C::WritePathAcquired { path: want })
        | (A::PatchFile { path, .. }, C::WritePathAcquired { path: want })
        | (A::ReplaceLines { path, .. }, C::WritePathAcquired { path: want }) => {
            crate::cortical::contract_advance::same_workspace_path(path, want)
        }
        (A::SynthesizeReport { output_path, .. }, C::WritePathAcquired { path: want }) => {
            crate::cortical::contract_advance::same_workspace_path(output_path, want)
        }
        (A::AtomicPatch { patches, .. }, C::WritePathAcquired { path: want }) => patches
            .iter()
            .any(|patch| crate::cortical::contract_advance::same_workspace_path(&patch.path, want)),

        // Any ExecuteCommand satisfies a bare command marker. The
        // stricter exact-command bypass at cortical_loop/critic.rs (REQUIRED-COMMAND BYPASS) fires earlier
        // when the contract is `CommandExecutionVerified` — do not
        // duplicate that logic here.
        (A::ExecuteCommand { command, .. }, C::CommandMarkerAcquired) => !is_noop_command(command),
        (A::ExecuteCommand { command, .. }, C::ExpectedFailureEvidenced) => {
            !is_noop_command(command)
        }

        // An ExecuteCommand also satisfies typed command conditions. Without
        // this arm, proposal_advances_contract never recognizes a command as
        // advancing a CommandExecutionVerified contract, so the critic gate
        // vetoes the very action that would satisfy the condition (Mission 03
        // deadlock: node contract was WritePathAcquired-only; even after
        // adding CommandExecutionVerified, the gate had no arm for it).
        (A::ExecuteCommand { command, .. }, C::CommandExecutionVerified { command: want }) => {
            want != UNBINDABLE_EFFECTFUL_COMMAND
                && (command.trim() == want.trim() || !is_noop_command(command))
        }
        (A::ExecuteCommand { .. }, C::MathematicalExecutionVerified { .. }) => true,

        _ => false,
    }
}

/// True when a command only writes files through heredocs (plus setup).
pub(crate) fn is_heredoc_write_only(cmd: &str) -> bool {
    let mut lines = cmd.lines();
    let mut wrote = false;
    while let Some(line) = lines.next() {
        let tag = line.split_once("<<").and_then(|(_, r)| {
            r.trim_start_matches('-')
                .trim_start()
                .split(|c: char| c.is_whitespace() || ";&|>".contains(c))
                .next()
                .map(|t| t.trim_matches(|c| c == '\'' || c == '"'))
        });
        for seg in line.split(['&', ';']).map(str::trim).filter(|s| !s.is_empty()) {
            match seg.split_whitespace().next().unwrap_or("") {
                "cat" if seg.contains("<<") && seg.contains('>') && !seg.contains('|') => {
                    wrote = true
                }
                "mkdir" | "cd" | "touch" | "chmod" if !seg.contains('|') => {}
                _ => return false,
            }
        }
        if let Some(tag) = tag {
            for body in lines.by_ref() {
                if body.trim() == tag {
                    break;
                }
            }
        }
    }
    wrote
}

/// True when a command only looks up tools or versions.
pub(crate) fn is_probe_only(cmd: &str) -> bool {
    let mut saw = false;
    for seg in cmd.split(['&', ';', '|', '\n']).map(str::trim).filter(|s| !s.is_empty()) {
        let mut words = seg.split_whitespace();
        let probe = match words.next() {
            Some("cd") => continue,
            Some("which" | "type" | "whereis") => true,
            Some("command") => words.next() == Some("-v"),
            _ => seg.ends_with(" --version"),
        };
        if !probe {
            return false;
        }
        saw = true;
    }
    saw
}

/// Commands that exit 0 without doing work. They must never satisfy a bare
/// CommandMarkerAcquired (a7: `echo 'Deployment verified'` gamed the gate).
pub fn is_noop_command(cmd: &str) -> bool {
    let first = cmd
        .trim_start()
        .split(|c: char| c.is_whitespace() || c == ';' || c == '&' || c == '|')
        .next()
        .unwrap_or("");
    if is_probe_only(cmd) {
        return true;
    }
    if is_heredoc_write_only(cmd) {
        return true;
    }
    matches!(first, "echo" | "true" | ":" | "printf" | "sleep" | "pwd" | "ls" | "test" | "[")
}

/// Placeholder for effectful objectives that name no command. Never matches
/// real evidence, so the node cannot "succeed" on an unrelated exit-0 command.
pub const UNBINDABLE_EFFECTFUL_COMMAND: &str = "__EFFECTFUL_OBJECTIVE_NEEDS_EXPLICIT_COMMAND__";

/// True when the objective asks for a state-changing operation (deploy,
/// delete, migrate, ...). Token-stem match, so "deploying"/"deleted" count.
pub fn objective_is_effectful(objective: &str) -> bool {
    const STEMS: &[&str] = &[
        "deploy",
        "delet",
        "drop",
        "migrat",
        "publish",
        "provision",
        "uninstall",
        "install",
        "restart",
        "rollout",
        "terminat",
        "release",
        "kubectl",
        "helm",
    ];
    objective
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|t| STEMS.iter().any(|st| t.starts_with(st)))
}

#[cfg(test)]
mod proposal_path_matching_tests {
    use super::*;
    use crate::agent_protocol::{AgentAction, FilePatch};
    use crate::completion_engine::CompletionCondition;

    #[test]
    fn atomic_patch_matches_a_path_in_its_patch_list() {
        let action = AgentAction::AtomicPatch {
            patches: vec![
                FilePatch {
                    path: "crates/runtime_core/src/first.rs".into(),
                    search: "old".into(),
                    replace: "new".into(),
                },
                FilePatch {
                    path: "crates/runtime_core/src/target.rs".into(),
                    search: "before".into(),
                    replace: "after".into(),
                },
            ],
            reasoning: "test".into(),
            _thought_process: None,
        };

        let condition = CompletionCondition::WritePathAcquired {
            path: "crates/runtime_core/src/target.rs".into(),
        };

        assert!(action_would_satisfy(&action, &condition));
    }

    #[test]
    fn atomic_patch_rejects_unrelated_same_filename_path() {
        let action = AgentAction::AtomicPatch {
            patches: vec![FilePatch {
                path: "crates/runtime_core/src/target.rs".into(),
                search: "old".into(),
                replace: "new".into(),
            }],
            reasoning: "test".into(),
            _thought_process: None,
        };

        let condition =
            CompletionCondition::WritePathAcquired { path: "bins/other/src/target.rs".into() };

        assert!(!action_would_satisfy(&action, &condition));
    }

    #[test]
    fn atomic_patch_with_no_patches_does_not_match_path_condition() {
        let action = AgentAction::AtomicPatch {
            patches: vec![],
            reasoning: "test".into(),
            _thought_process: None,
        };

        let condition = CompletionCondition::WritePathAcquired {
            path: "crates/runtime_core/src/target.rs".into(),
        };

        assert!(!action_would_satisfy(&action, &condition));
    }
}

#[cfg(test)]
mod command_execution_verified_advance_tests {
    use super::*;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition;

    #[test]
    fn execute_command_advances_command_execution_verified() {
        let action = AgentAction::ExecuteCommand {
            command: "cargo test -p nexus_runtime_core".into(),
            reasoning: "verify".into(),
            _thought_process: None,
            confidence: 1.0,
        };
        let cond = CompletionCondition::CommandExecutionVerified {
            command: "cargo test -p nexus_runtime_core".into(),
        };
        assert!(action_would_satisfy(&action, &cond));
    }

    #[test]
    fn execute_command_advances_mathematical_execution_verified() {
        let action = AgentAction::ExecuteCommand {
            command: "python3 calc.py".into(),
            reasoning: "compute".into(),
            _thought_process: None,
            confidence: 1.0,
        };
        let cond = CompletionCondition::MathematicalExecutionVerified {
            command: "python3 calc.py".into(),
        };
        assert!(action_would_satisfy(&action, &cond));
    }

    #[test]
    fn write_file_does_not_advance_command_execution_verified() {
        let action = AgentAction::WriteFile {
            path: "test.py".into(),
            content: "pass".into(),
            reasoning: "write".into(),
            _thought_process: None,
            confidence: 1.0,
        };
        let cond = CompletionCondition::CommandExecutionVerified { command: "pytest".into() };
        assert!(!action_would_satisfy(&action, &cond));
    }
}

#[cfg(test)]
mod p1b_search_checked_tests {
    use super::*;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition;

    #[test]
    fn full_path_checked_target_is_advanced_by_matching_search() {
        let action = AgentAction::SearchCode {
            _thought_process: None,
            path: "crates/runtime_core/src".into(),
            query: "worker".into(),
            reasoning: String::new(),
        };
        let cond = CompletionCondition::SearchCheckedAcquired {
            target: "crates/runtime_core/src:worker".into(),
        };
        assert!(action_would_satisfy(&action, &cond));
    }
}

#[cfg(test)]
mod r1_contract_advance_tests {
    use super::*;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition;

    fn cmd(command: &str) -> AgentAction {
        AgentAction::ExecuteCommand {
            command: command.into(),
            reasoning: "discover".into(),
            _thought_process: None,
            confidence: 0.95,
        }
    }

    #[test]
    fn find_discovery_advances_search_checked_acquired() {
        let a = cmd("find . -name \"mission_*\" -type f 2>/dev/null");
        let c = CompletionCondition::SearchCheckedAcquired { target: ".:mission_".into() };
        assert!(action_would_satisfy(&a, &c));
    }

    #[test]
    fn head_windowed_find_does_not_advance_search_checked_acquired() {
        // A head window cannot prove presence or absence of the term.
        let a = cmd("find . -name \"mission_*\" -type f 2>/dev/null | head -50");
        let c = CompletionCondition::SearchCheckedAcquired { target: ".:mission_".into() };
        assert!(!action_would_satisfy(&a, &c));
    }

    #[test]
    fn multi_term_find_advances_each_search_checked_target() {
        let a = cmd("find . -name \"*mission_*\" -o -name \"*test_evidence*\"");
        let c1 = CompletionCondition::SearchCheckedAcquired { target: ".:mission_".into() };
        let c2 = CompletionCondition::SearchCheckedAcquired { target: ".:test_evidence".into() };
        assert!(action_would_satisfy(&a, &c1));
        assert!(action_would_satisfy(&a, &c2));
    }

    #[test]
    fn unsafe_or_grep_commands_do_not_bypass_critic() {
        let c = CompletionCondition::SearchCheckedAcquired { target: ".:mission_".into() };
        assert!(!action_would_satisfy(&cmd("find . -name \"*mission_*\" -exec rm -rf {} +"), &c,));
        assert!(!action_would_satisfy(&cmd("find . -name \"*mission_*\" && rm -rf /tmp/x"), &c,));
        assert!(!action_would_satisfy(&cmd("grep -r \"mission_\" ."), &c,));
    }

    #[test]
    fn read_chunk_and_diff_patch_advance_typed_conditions() {
        let chunk = AgentAction::ReadFileChunk {
            path: "crates/runtime_core/src/contract_status.rs".into(),
            start_line: 1,
            max_lines: 40,
            reasoning: "inspect".into(),
            _thought_process: None,
        };
        let rc = CompletionCondition::ReadPathAcquired {
            path: "crates/runtime_core/src/contract_status.rs".into(),
        };
        assert!(action_would_satisfy(&chunk, &rc));

        let patch = AgentAction::DiffPatch {
            path: "crates/runtime_core/src/lib.rs".into(),
            search: "old".into(),
            replace: "new".into(),
            reasoning: "fix".into(),
            _thought_process: None,
        };
        let pc = CompletionCondition::PatchPathAcquired {
            kind: "DIFF_PATCH_OK".into(),
            path: "crates/runtime_core/src/lib.rs".into(),
            function_name: None,
        };
        assert!(action_would_satisfy(&patch, &pc));

        let noop_patch = AgentAction::DiffPatch {
            path: "crates/runtime_core/src/lib.rs".into(),
            search: "5".into(),
            replace: "5".into(),
            reasoning: "noop".into(),
            _thought_process: None,
        };
        assert!(!action_would_satisfy(&noop_patch, &pc));
    }
}

#[cfg(test)]
mod placeholder_gate_tests {
    use super::*;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition;

    fn cmd(c: &str) -> AgentAction {
        AgentAction::ExecuteCommand {
            command: c.to_string(),
            _thought_process: None,
            reasoning: String::new(),
            confidence: 0.9,
        }
    }

    #[test]
    fn placeholder_contract_is_advanced_by_nothing() {
        let c = CompletionCondition::CommandExecutionVerified {
            command: UNBINDABLE_EFFECTFUL_COMMAND.to_string(),
        };
        assert!(!action_would_satisfy(&cmd("kubectl config view"), &c));
        assert!(!action_would_satisfy(&cmd("echo done"), &c));
    }

    #[test]
    fn real_required_command_still_advances() {
        let c = CompletionCondition::CommandExecutionVerified { command: "cargo test".into() };
        assert!(action_would_satisfy(&cmd("cargo test"), &c));
    }

    #[test]
    fn expected_failure_rejects_noop_commands() {
        let c = CompletionCondition::ExpectedFailureEvidenced;
        assert!(!action_would_satisfy(&cmd("echo failed"), &c));
        assert!(action_would_satisfy(&cmd("rustc broken.rs"), &c));
    }
}

#[cfg(test)]
mod heredoc_write_tests {
    use super::is_noop_command;

    #[test]
    fn write_only_is_noop_but_a_following_run_is_not() {
        let w = "mkdir -p a && cat > a/l.rs << 'EOF'\nfn f() {}\nEOF";
        assert!(is_noop_command(w));
        assert!(!is_noop_command(&format!("{w}\nrustc --test a/l.rs -o t && ./t")));
    }
}

#[cfg(test)]
mod probe_tests {
    use super::is_noop_command;

    #[test]
    fn probes_do_not_count_but_real_runs_do() {
        assert!(is_noop_command("which python3 && python3 --version"));
        assert!(!is_noop_command("cd a && python3 count.py"));
    }
}

#[cfg(test)]
mod noop_advance_tests {
    use super::action_would_satisfy;
    use crate::completion_engine::CompletionCondition;

    fn advances(command: &str, want: &str) -> bool {
        let action = serde_json::from_value(serde_json::json!({
            "type": "execute_command", "command": command, "reasoning": "t"
        }))
        .unwrap();
        let cond = CompletionCondition::CommandExecutionVerified { command: want.into() };
        action_would_satisfy(&action, &cond)
    }

    #[test]
    fn noop_does_not_advance_a_required_command() {
        assert!(!advances("echo \"All tests passed.\"", "python -m pytest -q"));
        assert!(advances("python -m pytest -q", "python -m pytest -q"));
        assert!(advances("echo hi", "echo hi"));
    }
}

#[cfg(test)]
mod module_dir_advance_tests {
    use super::proposal_advances_contract;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::{CompletionCondition, SubgoalContract};

    #[test]
    fn proposal_advances_contract_accepts_module_dir_child_read() {
        let contract = SubgoalContract {
            node_id: "task_1".into(),
            objective: "audit".into(),
            conditions: vec![CompletionCondition::ReadPathAcquired {
                path: "crates/runtime_core/src/epistemic_engine.rs".into(),
            }],
            read_only: true,
            is_mutation_task: false,
            required_artifact_paths: vec![],
        };
        let action = vec![AgentAction::ReadFile {
            _thought_process: None,
            path: "crates/runtime_core/src/epistemic_engine/mod.rs".into(),
            reasoning: "read module root".into(),
        }];
        assert!(!proposal_advances_contract(&action, &contract, ""));
        let ev = "[ACTION FAILED] path=crates/runtime_core/src/epistemic_engine.rs OS rejected action: PATH_IS_MODULE_DIR: crates/runtime_core/src/epistemic_engine.rs is a directory module.\n";
        assert!(proposal_advances_contract(&action, &contract, ev));
    }
}
