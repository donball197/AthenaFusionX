use super::*;

impl CorticalLoop {
    /// No hypothesis is selectable: regenerate or restore one, else fail the node.
    pub(super) async fn recover_no_hypothesis(
        &mut self,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
    ) -> Result<CortexState> {
        // D (no-selectable-hypothesis recovery): a node must not die
        // merely because every hypothesis decayed below the 0.15
        // selection floor. Log the condition (it was previously a
        // silent turn), then attempt ONE regeneration pass. Content
        // identical to any existing hypothesis -- including the dead
        // one that just fell below the floor -- is skipped, so this
        // can never resurrect a poisoned strategy.
        self.log(
                    "\x1b[1;31m>> [CORTEX] No selectable hypothesis (threshold 0.15). Attempting one regeneration.\x1b[0m"
                        .to_string(),
                );
        let rem: Vec<String> = session
            .contract
            .required_artifact_paths
            .iter()
            .map(|a| a.path.clone())
            .filter(|p| {
                !crate::evidence_markers::has_artifact_write(&session.local_evidence, p)
                    && !artifact_denied_by_policy(&session.local_evidence, p)
            })
            .collect();
        if let Some(nt) = rem.first() {
            let cand = format!("write_file:{}", nt);
            let nm = crate::cortical::util::normalize_strategy(&cand);
            let has = session.graph.nodes.values().any(|n| {
                matches!(n.kind, NodeKind::Hypothesis)
                    && crate::cortical::util::normalize_strategy(&n.content) == nm
            });
            if !has {
                let hid = session.graph.add_node(NodeKind::Hypothesis, &cand, 0.51, 100);
                session.best_hypothesis_id = Some(hid);
                return Ok(CortexState::Strategize);
            }
        }
        session.budget.record_call();
        let sig_conds: Vec<String> =
            session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
        let contract_sig = crate::episodic::contract_signature(&sig_conds);
        if let Ok(hyps) = EpistemicEngine::generate_hypotheses_with_signature(
            &self.client,
            &self.api_key,
            mission,
            world_context,
            &contract_sig,
        )
        .await
        {
            let mut existing_candidates = Vec::new();
            for h in hyps {
                let h_norm = crate::cortical::util::normalize_strategy(&h);
                let existing_id = session.graph.find_by_content(&h).or_else(|| {
                    session
                        .graph
                        .nodes
                        .iter()
                        .find(|(_, n)| {
                            matches!(n.kind, NodeKind::Hypothesis)
                                && crate::cortical::util::normalize_strategy(&n.content) == h_norm
                        })
                        .map(|(id, _)| *id)
                });
                if let Some(eid) = existing_id {
                    existing_candidates.push((eid, h));
                    continue;
                }
                let hid = session.graph.add_node(NodeKind::Hypothesis, &h, 0.51, 100);
                session.best_hypothesis_id = Some(hid);
                self.log(format!(
                    "\x1b[1;36m>> [CORTEX HYPOTHESIS REGENERATION]\x1b[0m Injected `{}`.",
                    h
                ));
                return Ok(CortexState::Strategize);
            }
            let restores = strip_read_bodies_for_markers(&session.local_evidence)
                .matches("[HYPOTHESIS_FLOOR_RESTORED]")
                .count();
            if restores < 2 {
                for (eid, h) in existing_candidates {
                    let target = h.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
                    if !target.is_empty()
                        && artifact_denied_by_policy(&session.local_evidence, target)
                    {
                        continue;
                    }
                    session.graph.promote_hypothesis(eid, 0.51);
                    session.best_hypothesis_id = Some(eid);
                    session.last_critic_rejected_actions = None;
                    session.last_critic_rejected_at_evidence_len = None;
                    session.local_evidence.push_str(&format!(
                                "\n[HYPOTHESIS_FLOOR_RESTORED] Restored `{}` to 0.51 for self-correction.\n",
                                h
                            ));
                    self.log(format!(
                        "\x1b[1;36m>> [CORTEX HYPOTHESIS RESTORE]\x1b[0m Restored `{}` to 0.51.",
                        h
                    ));
                    return Ok(CortexState::Strategize);
                }
            }
        }
        self.log(
            "\x1b[1;31m>> [CORTEX] Regeneration produced no new hypotheses; failing node.\x1b[0m"
                .to_string(),
        );
        let best_belief = session.graph.best_hypothesis_belief();
        Ok(CortexState::Fail { belief: best_belief })
    }
}
