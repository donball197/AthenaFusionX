use super::*;

impl CorticalLoop {
    /// Regenerate a .py deliverable via the coder path. Returns true if it did.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn recover_via_coder(
        &mut self,
        session: &mut EpistemicSession,
        mission: &str,
        deadlock_coder_target: &Option<String>,
        stuck_forced_reread_target: &Option<String>,
        allow_full_rewrite: bool,
        active_strategy: &mut String,
        actions: &mut Vec<AgentAction>,
    ) -> bool {
        let coder_recovery_count =
            crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .facts(None)
                .coder_recovery_count;
        let mut used_coder_recovery = false;
        let deadlock_trigger = deadlock_coder_target.is_some();
        if ((actions.is_empty() && consecutive_parse_faults(&session.local_evidence) >= 2)
            || deadlock_trigger)
            && stuck_forced_reread_target.is_none()
            && coder_recovery_count < 3
            && (allow_full_rewrite || deadlock_trigger)
        {
            if let Some(target) = deadlock_coder_target.clone().or_else(|| {
                active_strategy
                    .strip_prefix("surgical_edit_or_inspect:")
                    .or_else(|| active_strategy.strip_prefix("surgical_edit:"))
                    .map(str::trim)
                    .filter(|p| p.ends_with(".py"))
                    .map(str::to_string)
            }) {
                let cleaned = strip_read_bodies_for_markers(&session.local_evidence);
                let failure: String = cleaned
                    .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                    .map(|i| cleaned[i..].chars().take(16_000).collect())
                    .unwrap_or_default();
                let current: String = std::fs::read_to_string(&target)
                    .map(|c| c.chars().take(40_000).collect())
                    .unwrap_or_default();
                let defects = vec![format!(
                    "Output ONLY valid Python source starting at line 1 (no prose, no numbered list, no Unicode superscripts).\nLatest conformance failure:\n{}\nCURRENT FILE (keep what passes, fix what fails):\n{}",
                    failure, current
                )];
                if let Some(code) = self.coder_write(session, mission, &target, &defects).await {
                    let trigger_why = if deadlock_trigger {
                        "Deadlock breaker triggered;"
                    } else {
                        "Unparseable strategist proposals;"
                    };
                    self.log(format!(
                        "\x1b[1;36m>> [CODER RECOVERY]\x1b[0m {} regenerated `{}` ({} bytes).",
                        trigger_why,
                        target,
                        code.len()
                    ));
                    session.local_evidence.push_str(&format!(
                        "\n[CODER_RECOVERY] Regenerated `{}` ({}).\n",
                        target, trigger_why
                    ));
                    used_coder_recovery = true;
                    let merged = if target.ends_with(".py") {
                        merge_preserving_passing_tests_with_evidence(
                            &target,
                            &code,
                            &session.local_evidence,
                        )
                    } else {
                        code
                    };
                    *active_strategy = format!("write_file:{}", target);
                    *actions = vec![AgentAction::WriteFile {
                        _thought_process: None,
                        path: target,
                        content: merged,
                        reasoning: "Coder-path regeneration after surgical repair deadlock or unparseable proposals."
                            .to_string(),
                        confidence: 0.9,
                    }];
                }
            }
        }

        used_coder_recovery
    }
}
