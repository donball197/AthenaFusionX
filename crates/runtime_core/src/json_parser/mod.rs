mod fallback;
mod normalize;
mod repair;

#[cfg(test)]
#[path = "tests.rs"]
mod unit_tests;

pub use repair::sanitize_json_escapes;

use crate::agent_protocol::AgentAction;
use anyhow::Result;
use fallback::{parse_tool_call_markup, try_pluck_raw_write_artifact, try_unwrap_envelope};
use normalize::normalize_parsed_action_json;
use repair::{
    first_json_value, repair_malformed_action_array, slice_json_start,
    strip_control_token_leaks, strip_outer_markdown_json_block,
};

pub fn extract_actions(response: &str) -> Result<Vec<AgentAction>> {
    let text = response.trim();
    if text.is_empty() || text == "[]" {
        return Ok(vec![]);
    }

    // 1. Deterministic <tool_call> markup (provider-agnostic)
    if let Some(actions) = parse_tool_call_markup(text) {
        return Ok(actions);
    }

    // Fix 2: Envelope unwrap for common "plan then execute" shapes.
    // Handles {"reasoning": ..., "actions": [...]} and {"tool": ..., "args": {...}}
    // before any boundary discovery, so a well-shaped action array is untouched.
    if let Some(actions) = try_unwrap_envelope(text) {
        return Ok(actions);
    }

    // Fix 2b: OpenAI tool_calls envelope: {"tool_calls": [{...}, {...}]}.
    // The strategist sometimes wraps its action array in a tool_calls key.
    // Unwrap the inner array and recurse through the full pipeline.
    if text.starts_with('{') && text.contains("\"tool_calls\"") {
        if let Ok(wrapper) = serde_json::from_str::<serde_json::Value>(text) {
            if let Some(calls) = wrapper.get("tool_calls").and_then(|c| c.as_array()) {
                let inner = serde_json::to_string(calls).unwrap_or_default();
                return extract_actions(&inner);
            }
        }
    }

    // 1. Raw write artifact intercept
    if let Some(action) = try_pluck_raw_write_artifact(text) {
        return Ok(vec![action]);
    }

    // 2. Extract markdown code blocks & locate JSON value boundaries.
    let extracted = strip_outer_markdown_json_block(text);
    let json_str = slice_json_start(extracted)?;

    let clean_text = first_json_value(&sanitize_json_escapes(json_str));

    let zero_run = clean_text.contains(&"0".repeat(64));
    if zero_run || clean_text.len() > 150_000 {
        tracing::error!(
            len = clean_text.len(),
            zero_run,
            "[CORTEX PARSE ABORT] Token Resonance block. Returning safe halt."
        );
        return Ok(vec![]);
    }

    let clean_text = normalize_parsed_action_json(clean_text);
    let clean_text = strip_control_token_leaks(clean_text)?;
    deserialize_agent_actions(&clean_text)
}

fn deserialize_agent_actions(clean_text: &str) -> Result<Vec<AgentAction>> {
    match serde_json::from_str::<Vec<AgentAction>>(clean_text) {
        Ok(actions) => Ok(actions),
        Err(vec_err) => {
            if clean_text.trim_start().starts_with('[') {
                if let Some(repaired) = repair_malformed_action_array(clean_text) {
                    if let Ok(actions) = serde_json::from_str::<Vec<AgentAction>>(&repaired) {
                        return Ok(actions);
                    }
                }
                return Err(anyhow::anyhow!("JSON serialization failed: {}", vec_err));
            }
            match serde_json::from_str::<AgentAction>(clean_text) {
                Ok(single) => Ok(vec![single]),
                Err(e) => Err(anyhow::anyhow!("JSON serialization failed: {}", e)),
            }
        }
    }
}

