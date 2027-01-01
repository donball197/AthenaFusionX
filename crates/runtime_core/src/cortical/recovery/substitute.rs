/// If the newest `[CONTRACT_FIRST_FORCED] read_file:<P>` is still unmet and the
/// proposal is a lone `read_file` of a different path, replace it with a read of
/// `P`. Released once `P` is read, or after the same force line appears 3 times.
pub(crate) fn substitute_forced_read(
    evidence: &str,
    actions: Vec<crate::agent_protocol::AgentAction>,
) -> (Vec<crate::agent_protocol::AgentAction>, Option<String>) {
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition as CC;

    if actions.len() != 1 {
        return (actions, None);
    }
    let proposed = match &actions[0] {
        AgentAction::ReadFile { path, .. } => path.clone(),
        _ => return (actions, None),
    };
    let Some(last) = evidence
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with(crate::evidence_markers::tag::CONTRACT_FIRST_FORCED))
    else {
        return (actions, None);
    };
    let last = last.trim();
    let Some(expected) = last
        .strip_prefix(crate::evidence_markers::tag::CONTRACT_FIRST_FORCED)
        .and_then(|s| s.strip_prefix(" read_file:"))
    else {
        return (actions, None);
    };
    let expected = expected.trim();
    if expected.is_empty()
        || crate::evidence_paths::paths_equivalent(expected, &proposed)
        || crate::evidence_paths::is_module_dir_in_evidence(evidence, expected)
        || crate::evidence_paths::path_inside_module_dir(&proposed, expected)
    {
        return (actions, None);
    }
    if crate::cortical::contract_advance::condition_is_met(
        &CC::ReadPathAcquired { path: expected.to_string() },
        evidence,
    ) || crate::cortical::contract_advance::condition_is_met(
        &CC::ReadFullPathAcquired { path: expected.to_string() },
        evidence,
    ) || evidence.lines().filter(|l| l.trim() == last).count() >= 3
    {
        return (actions, None);
    }
    let replacement = AgentAction::ReadFile {
        _thought_process: None,
        path: expected.to_string(),
        reasoning: "deterministic contract-first read of the mandated path".to_string(),
    };
    let note = format!(
        ">> [CORTEX CONTRACT-FIRST RECON] Proposal read `{}` but `{}` is the mandated unmet read; substituting.",
        proposed, expected
    );
    (vec![replacement], Some(note))
}

/// In the verify phase, run the contract's bound command until it has executed once.
pub(crate) fn substitute_bound_command(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
    actions: &mut [crate::agent_protocol::AgentAction],
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as C;
    let bound_cmd = conditions
        .iter()
        .filter_map(|c| match c {
            C::CommandExecutionVerified { command } => Some(command.as_str()),
            _ => None,
        })
        .filter(|cmd| {
            *cmd != crate::contract_status::UNBINDABLE_EFFECTFUL_COMMAND
                && !evidence.lines().any(|l| l.trim_end().ends_with(&format!("] Command: {cmd}")))
        })
        .filter_map(|cmd| {
            let phase = format!("[VERIFY_CMD_PHASE] {cmd} (");
            evidence.lines().enumerate().filter(|(_, l)| l.starts_with(&phase)).map(|(pos, _)| (pos, cmd)).last()
        })
        .max_by_key(|(pos, _)| *pos)
        .map(|(_, cmd)| cmd);
    let want: String = bound_cmd.map(str::to_string).or_else(|| {
        if conditions.iter().any(|c| matches!(c, C::ExpectedFailureEvidenced))
            && !crate::cortical::contract_advance::condition_is_met(
                &C::ExpectedFailureEvidenced,
                evidence,
            )
        {
            crate::evidence_ledger::EvidenceLedger::from_evidence(evidence)
                .events()
                .iter()
                .rev()
                .find_map(|ev| match ev {
                    crate::evidence_ledger::EvidenceEvent::NodePhase { message } => message
                        .strip_prefix("ExpectedFailureEvidenced is unmet. Run `")
                        .and_then(|rest| rest.split('`').next())
                        .map(str::trim)
                        .filter(|cmd| !cmd.is_empty())
                        .map(str::to_string),
                    _ => None,
                })
        } else {
            None
        }
    })?;
    let mut replaced = false;
    for a in actions {
        if let crate::agent_protocol::AgentAction::ExecuteCommand { command, .. } = a {
            if command.as_str() != want.as_str() {
                *command = want.clone();
                replaced = true;
            }
        }
    }
    replaced.then(|| format!(">> [BOUND COMMAND] Substituting contract command `{want}`."))
}

#[cfg(test)]
mod bound_command_tests {
    use super::substitute_bound_command;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition;

    #[test]
    fn substitutes_until_the_bound_command_has_run() {
        let c = [CompletionCondition::CommandExecutionVerified { command: "make t".into() }];
        let mut a = [AgentAction::ExecuteCommand {
            command: "cat x".into(),
            _thought_process: None,
            reasoning: String::new(),
            confidence: 1.0,
        }];
        let ev = "[VERIFY_CMD_PHASE] make t (run it)\n";
        assert!(substitute_bound_command(&c, "", &mut a).is_none());
        let ran = format!("{ev}[CMD_ERR] Command: make t\n");
        assert!(substitute_bound_command(&c, &ran, &mut a).is_none());
        assert!(substitute_bound_command(&c, ev, &mut a).is_some());
    }

    #[test]
    fn substitutes_second_bound_command_after_first_runs() {
        let c = [
            CompletionCondition::CommandExecutionVerified { command: "rustc --test a.rs".into() },
            CompletionCondition::CommandExecutionVerified { command: "./fib_test".into() },
        ];
        let mut a = [AgentAction::ExecuteCommand {
            command: "rustc --test wrong.rs".into(),
            _thought_process: None,
            reasoning: String::new(),
            confidence: 1.0,
        }];
        let ev = concat!(
            "[VERIFY_CMD_PHASE] rustc --test a.rs (run)\n",
            "[CMD_OK] Command: rustc --test a.rs\n",
            "[VERIFY_CMD_PHASE] ./fib_test (run)\n",
        );
        assert!(substitute_bound_command(&c, ev, &mut a).is_some());
        match &a[0] {
            AgentAction::ExecuteCommand { command, .. } => assert_eq!(command, "./fib_test"),
            _ => panic!("expected ExecuteCommand"),
        }
    }
}

#[cfg(test)]
mod forced_read_substitution_tests {
    use super::substitute_forced_read;
    use crate::agent_protocol::AgentAction;

    fn read(p: &str) -> AgentAction {
        AgentAction::ReadFile { _thought_process: None, path: p.into(), reasoning: String::new() }
    }
    const FORCE: &str =
        "[RECON_REQUESTED] read_file:b.rs (strategy forced; NOT read evidence)\n[CONTRACT_FIRST_FORCED] read_file:b.rs\n";

    #[test]
    fn wrong_path_read_is_replaced() {
        let (out, note) = substitute_forced_read(FORCE, vec![read("a.rs")]);
        assert!(note.is_some());
        match &out[0] {
            AgentAction::ReadFile { path, .. } => assert_eq!(path, "b.rs"),
            _ => panic!("expected ReadFile"),
        }
    }

    #[test]
    fn matching_path_is_untouched() {
        let (out, note) = substitute_forced_read(FORCE, vec![read("b.rs")]);
        assert!(note.is_none());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn satisfied_force_releases() {
        let ev = format!("{FORCE}[READ_OK] b.rs\nFULL FILE CONTENT:\nfn x() {{}}\n");
        let (out, note) = substitute_forced_read(&ev, vec![read("a.rs")]);
        assert!(note.is_none());
        match &out[0] {
            AgentAction::ReadFile { path, .. } => assert_eq!(path, "a.rs"),
            _ => panic!("expected ReadFile"),
        }
    }

    #[test]
    fn released_after_three_forcings() {
        let ev = FORCE.to_string()
            + "[CONTRACT_FIRST_FORCED] read_file:b.rs\n[CONTRACT_FIRST_FORCED] read_file:b.rs\n";
        let (_, note) = substitute_forced_read(&ev, vec![read("a.rs")]);
        assert!(note.is_none());
    }

    #[test]
    fn no_force_marker_means_no_change() {
        let (_, note) = substitute_forced_read("", vec![read("a.rs")]);
        assert!(note.is_none());
    }
}
