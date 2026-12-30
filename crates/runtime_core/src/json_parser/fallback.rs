use super::repair::sanitize_json_escapes;
use crate::agent_protocol::AgentAction;

/// Fix 2: unwrap common "plan then execute" and function-call envelopes
/// emitted by the strategist model before handing the payload to
/// `extract_actions`. Fires only when the envelope shape parses AND the
/// unwrapped `Vec<AgentAction>` deserializes cleanly, so a well-shaped
/// action array is unaffected.
///
/// Handles:
///   {"reasoning": "...", "actions": [{...}, ...]}     -- plan-then-execute
///   {"tool": "<name>", "args": {<fields>}}            -- function-call
///
/// Both may be bare or wrapped in ```json fences.
pub(super) fn try_unwrap_envelope(s: &str) -> Option<Vec<crate::agent_protocol::AgentAction>> {
    let stripped = if let Some(a) = s.find("```") {
        let r = &s[a + 3..];
        let r = r.strip_prefix("json").unwrap_or(r);
        let r = r.trim_start_matches(['\r', '\n']);
        r.rfind("```").map(|b| r[..b].trim()).unwrap_or(r.trim())
    } else {
        s.trim()
    };
    let candidates: [&str; 2] = [s, stripped];
    for candidate in candidates {
        if candidate.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(candidate).or_else(|_| {
            let repaired = sanitize_json_escapes(candidate);
            serde_json::from_str::<serde_json::Value>(&repaired)
        }) else {
            continue;
        };
        // Envelope A: {"reasoning": "...", "actions": [...]}
        if let Some(arr) = val.get("actions").and_then(|v| v.as_array()) {
            if let Ok(parsed) = serde_json::from_value::<Vec<crate::agent_protocol::AgentAction>>(
                serde_json::Value::Array(arr.clone()),
            ) {
                return Some(parsed);
            }
        }
        // Envelope B: {"tool": "<name>", "args": {<fields>}}
        if let Some(tool) = val.get("tool").and_then(|v| v.as_str()) {
            if let Some(args) = val.get("args").and_then(|v| v.as_object()) {
                let mut action_obj = args.clone();
                action_obj.insert("type".into(), serde_json::Value::String(tool.to_string()));
                // Common field-name confusion: models often emit `filepath`
                // when the schema expects `path`. Alias it here so the
                // function-call envelope round-trips through AgentAction.
                if action_obj.contains_key("filepath") && !action_obj.contains_key("path") {
                    let filepath = action_obj.remove("filepath").unwrap();
                    action_obj.insert("path".into(), filepath);
                }
                let wrapped = serde_json::Value::Array(vec![serde_json::Value::Object(action_obj)]);
                if let Ok(parsed) =
                    serde_json::from_value::<Vec<crate::agent_protocol::AgentAction>>(wrapped)
                {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

pub(super) fn try_pluck_raw_write_artifact(text: &str) -> Option<AgentAction> {
    if !text.contains("[WRITE_FILE_TARGET]:") || !text.contains("[WRITE_FILE_CONTENT]:") {
        return None;
    }
    let target_start = text.find("[WRITE_FILE_TARGET]:")?;
    let path_start = target_start + 20;
    let path_end = text[path_start..].find('\n')?;
    let path = text[path_start..path_start + path_end].trim().trim_matches('`').to_string();
    let content_start = text.find("[WRITE_FILE_CONTENT]:")?;
    let raw_content = &text[content_start + 21..];

    let content = if let Some(end_tag) = raw_content.find("[/WRITE_FILE_CONTENT]") {
        raw_content[..end_tag].trim().to_string()
    } else if let Some(fence_start) = raw_content.find("```") {
        let after_fence = &raw_content[fence_start + 3..];
        let final_start = after_fence.find('\n').map(|idx| idx + 1).unwrap_or(0);
        if let Some(fence_end) = after_fence[final_start..].find("```") {
            after_fence[final_start..final_start + fence_end].trim().to_string()
        } else {
            after_fence[final_start..].trim().to_string()
        }
    } else {
        raw_content.trim().to_string()
    };

    if !path.is_empty() && !content.is_empty() {
        tracing::info!(">> [CORTEX INTERCEPT] Plucked raw artifact for {}", path);
        Some(AgentAction::WriteFile {
            _thought_process: None,
            path,
            content,
            reasoning: "Intercepted via raw text block".to_string(),
            confidence: 1.0,
        })
    } else {
        None
    }
}

/// Deterministic parser for `<tool_call>NAME<arg_key>K</arg_key><arg_value>V</arg_value>...</tool_call>`.
/// Returns None unless at least one call deserializes into AgentAction.
pub(super) fn parse_tool_call_markup(text: &str) -> Option<Vec<AgentAction>> {
    const OPEN: &str = "<tool_call>";
    if !text.contains(OPEN) {
        return None;
    }
    const RAW_KEYS: &[&str] = &[
        "content",
        "new_body",
        "replacement",
        "search",
        "replace",
        "target",
        "new_str",
        "old_str",
        "diff",
        "patch",
        "command",
        "reasoning",
    ];
    const INT_KEYS: &[&str] =
        &["start_line", "max_lines", "end_line", "line", "line_start", "line_end"];
    let mut actions: Vec<AgentAction> = Vec::new();
    for chunk in text.split(OPEN).skip(1) {
        let chunk = chunk.split("</tool_call>").next().unwrap_or(chunk);
        let name_end = chunk.find("<arg_key>").unwrap_or(chunk.len());
        let name = chunk[..name_end].trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let mut obj = serde_json::Map::new();
        obj.insert("type".to_string(), serde_json::Value::String(name.to_string()));
        let mut rest = &chunk[name_end..];
        while let Some(ks) = rest.find("<arg_key>") {
            let after_k = &rest[ks + "<arg_key>".len()..];
            let Some(ke) = after_k.find("</arg_key>") else { break };
            let key = after_k[..ke].trim().to_string();
            let after_key = &after_k[ke + "</arg_key>".len()..];
            let Some(vs) = after_key.find("<arg_value>") else { break };
            let val_area = &after_key[vs + "<arg_value>".len()..];
            let (raw, next) = match val_area.find("</arg_value>") {
                Some(ve) => (&val_area[..ve], &val_area[ve + "</arg_value>".len()..]),
                None => (val_area, ""),
            };
            let value = if RAW_KEYS.contains(&key.as_str()) {
                serde_json::Value::String(raw.to_string())
            } else if INT_KEYS.contains(&key.as_str()) {
                match raw.trim().parse::<i64>() {
                    Ok(n) => serde_json::Value::from(n),
                    Err(_) => serde_json::Value::String(raw.trim().to_string()),
                }
            } else if key == "confidence" {
                match raw.trim().parse::<f64>() {
                    Ok(f) => serde_json::Value::from(f),
                    Err(_) => serde_json::Value::String(raw.trim().to_string()),
                }
            } else {
                serde_json::Value::String(raw.trim().to_string())
            };
            obj.insert(key, value);
            rest = next;
        }
        if let Ok(action) = serde_json::from_value::<AgentAction>(serde_json::Value::Object(obj)) {
            actions.push(action);
        }
    }
    if actions.is_empty() {
        None
    } else {
        Some(actions)
    }
}

