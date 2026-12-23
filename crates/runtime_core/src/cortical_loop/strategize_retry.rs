use super::*;

impl CorticalLoop {
    /// One strict-JSON retry when a proposal held no parseable action.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn retry_strict_json(
        &mut self,
        raw_proposal: &mut String,
        actions: &mut Vec<AgentAction>,
        extract_failed: &mut bool,
        active_strategy: &str,
        enhanced_mission: &str,
        proposal_strategy: &str,
        world_context: &str,
        evidence_history: &str,
    ) {
        self.log(
                "\x1b[1;33m>> [FORMAT RETRY] Proposal had no valid JSON action; retrying once with strict JSON-only directive.\x1b[0m"
                    .to_string(),
            );
        let head: String = raw_proposal
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect();
        let write_hint = if let Some(wp) = active_strategy.strip_prefix("write_file:") {
            format!(
                r#" For `write_file`, EVERY required key MUST be present: [{{"type":"write_file","path":"{}","content":"<full file text>","reasoning":"<one sentence>"}}]. Never omit `content`."#,
                wp.trim()
            )
        } else {
            String::new()
        };
        let retry_mission = format!(
                "{}\n\n[CRITICAL FORMAT CORRECTION]\nYour previous response could not be parsed as JSON (started with `{}`). Do NOT output prose, explanations, numbered lists, or \"Let me read...\". Reply ONLY with a raw JSON array starting with `[` invoking one allowed tool (`write_file`, `patch_function`, `diff_patch`, `replace_lines`, `search_code`, `read_file_chunk`, `read_file`, or `execute_command`).{}",
                enhanced_mission, head, write_hint
            );
        if let Ok(retry_raw) = EpistemicEngine::propose_action(
            &self.client,
            &self.api_key,
            &retry_mission,
            proposal_strategy,
            world_context,
            evidence_history,
        )
        .await
        {
            let cleaned_retry = {
                let stripped = crate::proposal_sanitize::strip_control_tokens(&retry_raw);
                crate::json_parser::sanitize_json_escapes(&stripped)
            };
            self.log(format!("\x1b[35m>> [FORMAT RETRY PROPOSAL]:\x1b[0m {}", cleaned_retry));
            *raw_proposal = cleaned_retry;
            let (retry_actions, retry_err) = match crate::json_parser::extract_actions(raw_proposal)
            {
                Ok(parsed) => (parsed, false),
                Err(e) => {
                    self.log(format!(
                        "\x1b[31m>> [FORMAT RETRY PARSE] extract_actions rejected retry: {}\x1b[0m",
                        e
                    ));
                    (Vec::new(), true)
                }
            };
            *actions = retry_actions;
            *extract_failed = retry_err;
            for action in actions.iter_mut() {
                if let AgentAction::WriteFile { path, content, .. } = action {
                    *content = crate::proposal_sanitize::expand_python_semicolons(
                        content.as_str(),
                        path.as_str(),
                    );
                }
            }
            if actions.is_empty() {
                if let Some(intercepted) =
                    crate::action_intercept::intercept_fallback_action(raw_proposal)
                {
                    let reject = matches!(
                        &intercepted,
                        AgentAction::SearchCode { _thought_process: None, query, .. } if query.trim().is_empty()
                    );
                    if !reject {
                        actions.push(intercepted);
                    }
                }
            }
        }
    }
}
