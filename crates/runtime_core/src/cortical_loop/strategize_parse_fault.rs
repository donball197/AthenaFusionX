use super::*;

impl CorticalLoop {
    /// No action could be extracted: record the fault, decay belief, retry or fail.
    pub(super) fn recover_parse_fault(
        &mut self,
        session: &mut EpistemicSession,
        raw_proposal: &str,
        active_strategy: &str,
        current_belief: f32,
    ) -> Result<CortexState> {
        self.log(
            "\x1b[31m>> [CORTEX FAULT] Could not extract valid action from proposal.\x1b[0m"
                .to_string(),
        );

        // REGRESSION FIX (parse-fault recovery, 2026-09-13):
        // Without this, a malformed proposal has no recovery path. The
        // strategist sees no feedback in local_evidence (the marker never
        // reaches it), the action attempt counter is never incremented
        // (the action was never constructed, so no action_key exists),
        // and the belief on the active hypothesis is never decayed. The
        // result is that the same malformed proposal is re-issued turn
        // after turn until TurnsExhausted -- see the 2026-09-13 audit
        // mission for the observed 51-turn spin on an end_line/max_lines
        // schema mismatch in a read_file_chunk payload.
        //
        // Mirror the anti-loop recovery path: push a diagnosable marker
        // into session evidence so the strategist can see its own failure
        // on the next turn, and decay the current hypothesis belief so
        // select_best_hypothesis (which requires belief_score >= 0.15) is
        // eventually forced to promote a different competing strategy.
        // Identify the action `type` the model attempted, if any, so the
        // corrective message can name the REAL field names for that exact
        // action instead of a generic "try again" -- reused verbatim from
        // crate::tools::schema::all_tool_declarations(), the same schema
        // supplied to the model's tool-calling interface, so this can
        // never drift out of sync with the AgentAction enum.
        //
        // Confirmed root cause of a full node loss (60 turns, both
        // competing hypotheses decayed to 0.00): a model invented
        // nonexistent fields (`offset`/`limit`) for `read_file_chunk`
        // instead of the real schema (`start_line`/`max_lines`), and the
        // prior parse-fault message never told it what the correct field
        // names were -- it repeated the identical wrong shape every turn
        // until the node died with zero successful reads.
        let declared_paths: Vec<String> =
            session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
        let diag = super::super::parse_recovery::diagnose(raw_proposal, &declared_paths);
        let attempted_type = diag.attempted_type;
        let item_hint = diag.item_hint;
        let parse_fault_obs = diag.observation;
        let snippet = diag.snippet;
        let repeats = session.local_evidence.matches(snippet.as_str()).count();
        if repeats >= 2 {
            tracing::error!(
                "[PARSE_LOOP] identical proposal rejected {} times; failing node",
                repeats + 1
            );
            return Ok(CortexState::Fail { belief: current_belief });
        }
        {
            let mut pruned = String::with_capacity(session.local_evidence.len());
            for rec in crate::evidence_ledger::parse_records(&session.local_evidence) {
                match &rec.event {
                    crate::evidence_ledger::EvidenceEvent::ParseFault { tag, .. }
                        if tag == "PARSE_FAULT" =>
                    {
                        let hash_tag = rec
                            .header
                            .find(crate::evidence_markers::tag::PARSE_FAULT_HASH_PREFIX)
                            .and_then(|i| {
                                rec.header[i..].find(']').map(|j| &rec.header[i..i + j + 1])
                            })
                            .unwrap_or("[PARSE_FAULT_HASH:none]");
                        pruned.push_str(&format!("[PRIOR_PARSE_FAULT] {}\n", hash_tag));
                    }
                    crate::evidence_ledger::EvidenceEvent::ParseFault { tag, .. }
                        if matches!(
                            tag.as_str(),
                            "PARSE_FAULT_ACTION" | "PARSE_FAULT_ITEM" | "PARSE_FAULT_SCHEMA"
                        ) => {}
                    _ => rec.render(&mut pruned),
                }
            }
            session.local_evidence = pruned;
        }
        session.local_evidence.push_str(&parse_fault_obs);
        session.local_evidence.push_str(&item_hint);
        session.local_evidence.push('\n');

        let mut belief_after = current_belief;
        if consecutive_parse_faults(&session.local_evidence) >= 5 {
            return Ok(CortexState::Fail { belief: current_belief });
        }
        if let Some(h_id) = session.best_hypothesis_id {
            let live_count = session.graph.live_hypothesis_count();
            if live_count > 1 {
                if let Some(new_belief) = session.graph.decay(h_id, 0.05) {
                    belief_after = new_belief;
                    self.log(format!(
                            "\x1b[1;31m>> [PARSE_FAULT] Hypothesis belief decayed to {:.2} to force pivot\x1b[0m",
                            new_belief
                        ));
                }
            } else {
                let clamped = (current_belief - 0.05).max(crate::cognition_graph::SELECT_FLOOR);
                session.graph.demote_hypothesis(h_id, clamped);
                belief_after = clamped;
                self.log(format!(
                        "\x1b[1;33m>> [PARSE_FAULT] Sole hypothesis clamped at {:.2} (floor guard)\x1b[0m",
                        clamped
                    ));
            }
        }
        crate::journal::append_global(crate::journal::TurnRecord {
            node_id: session
                .best_hypothesis_id
                .map(|id| format!("{:?}", id))
                .unwrap_or_else(|| "none".to_string()),
            turn: 0,
            strategy: active_strategy.to_string(),
            action_type: format!("parse_fault:{}", attempted_type.as_deref().unwrap_or("unknown")),
            evidence_hash: crate::journal::hash_bytes(parse_fault_obs.as_bytes()),
            evidence_len: parse_fault_obs.len(),
            belief_before: current_belief,
            belief_after,
            eval_modifier: -0.05,
            unmet_before: Vec::new(),
            unmet_after: Vec::new(),
            provider: None,
            latency_ms: None,
            prev_hash: String::new(),
            record_hash: String::new(),
        });

        Ok(CortexState::Strategize)
    }
}
