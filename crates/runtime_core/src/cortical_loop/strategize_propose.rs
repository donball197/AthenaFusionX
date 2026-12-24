use super::*;

impl CorticalLoop {
    /// Ask the strategist and parse its actions. None means retry the turn.
    pub(super) async fn request_proposal(
        &mut self,
        turn: u32,
        enhanced_mission: &str,
        proposal_strategy: &str,
        world_context: &str,
        evidence_history: &str,
    ) -> Option<(String, Vec<AgentAction>, bool)> {
        let raw_proposal = match EpistemicEngine::propose_action(
            &self.client,
            &self.api_key,
            enhanced_mission,
            proposal_strategy,
            world_context,
            evidence_history,
        )
        .await
        {
            Ok(p) => p,
            Err(e) => {
                self.log(format!("\x1b[31m>> [STRATEGIST FAULT]\x1b[0m {}", e));
                {
                    let msg = e.to_string();
                    if msg.contains("429") || msg.contains("Overloaded") {
                        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                    }
                }
                return None;
            }
        };

        self.dump_debug(turn, "strategist_output", &raw_proposal);
        self.log(format!("\x1b[35m>> [STRATEGIST PROPOSAL]:\x1b[0m {}", raw_proposal));

        // 3. Immediately Extract Typed Actions from Proposal
        // Strip chat-template control tokens (e.g. `<|end|>`,
        // `<|start|>`, `<|channel|>`, `<|constrain|>`) and repair
        // common JSON escape issues BEFORE handing the proposal to the
        // parser. These tokens leak into the strategist's raw output
        // periodically and cause extract_actions to fail JSON parsing;
        // the whole turn is lost and belief decays. The
        // proposal_sanitize module already handles this shape for
        // parsed JSON values; we strip at the string level here so the
        // JSON parser can even see the structure.
        let raw_proposal = {
            let stripped: String = crate::proposal_sanitize::strip_control_tokens(&raw_proposal);
            let sanitized = crate::json_parser::sanitize_json_escapes(&stripped);
            // The model sometimes echoes the pinned label instead of JSON.
            // A bare `search_code:<path>:<term>` label is unambiguous, so
            // expand it deterministically rather than retrying with stale context.
            let expanded: Option<String> = {
                let label = sanitized.trim().trim_matches('`');
                label.strip_prefix("search_code:").and_then(|rest| {
                            let (path, term) = rest.rsplit_once(':')?;
                            let (path, term) = (path.trim(), term.trim());
                            if path.is_empty()
                                || term.is_empty()
                                || label.contains('{')
                                || label.contains('\n')
                            {
                                return None;
                            }
                            Some(
                                serde_json::json!([{
                                    "type": "search_code",
                                    "path": path,
                                    "query": term,
                                    "reasoning": "Deterministic expansion of the pinned search_code strategy."
                                }])
                                .to_string(),
                            )
                        })
            };
            expanded.unwrap_or(sanitized)
        };
        let (actions, extract_failed) = match crate::json_parser::extract_actions(&raw_proposal) {
            Ok(parsed) => (parsed, false),
            Err(parse_err) => {
                self.log(format!(
                    "\x1b[31m>> [CORTEX PARSE] extract_actions rejected proposal: {}\x1b[0m",
                    parse_err
                ));
                (Vec::new(), true)
            }
        };
        Some((raw_proposal, actions, extract_failed))
    }
}
