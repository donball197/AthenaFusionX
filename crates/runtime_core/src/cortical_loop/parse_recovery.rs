//! Parse fault diagnostic generation.

/// Index, action type and serde error of the first batch item that fails
/// to deserialize as an AgentAction. None if raw isn't parseable JSON.
pub(super) fn first_failing_item(raw: &str) -> Option<(usize, String, String)> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let items = match v {
        serde_json::Value::Array(a) => a,
        other => vec![other],
    };
    for (i, item) in items.into_iter().enumerate() {
        if let Err(e) = serde_json::from_value::<crate::agent_protocol::AgentAction>(item.clone()) {
            let t = item.get("type").and_then(|t| t.as_str()).unwrap_or("?").to_string();
            return Some((i, t, e.to_string()));
        }
    }
    None
}

/// Diagnostic information extracted from a malformed proposal.
pub(super) struct ParseFaultDiagnostic {
    pub attempted_type: Option<String>,
    pub item_hint: String,
    pub observation: String,
    pub snippet: String,
}

/// Analyze a malformed proposal and build the diagnostic observation.
pub(super) fn diagnose(raw_proposal: &str, declared_paths: &[String]) -> ParseFaultDiagnostic {
    let attempted_type = raw_proposal
        .find("\"type\"")
        .and_then(|pos| raw_proposal[pos..].find(':').map(|c| pos + c + 1))
        .and_then(|start| raw_proposal[start..].trim_start().strip_prefix('"').map(str::to_string))
        .and_then(|rest| rest.find('"').map(|end| rest[..end].to_string()));

    let attempted_type =
        attempted_type.or_else(|| crate::cortical::util::fallback_action_type(raw_proposal));
    let failing = first_failing_item(raw_proposal);
    let attempted_type = failing.as_ref().map(|(_, t, _)| t.clone()).or(attempted_type);
    let schema_hint = attempted_type.as_deref().and_then(|t| {
        crate::tools::schema::all_tool_declarations()
            .into_iter()
            .find(|decl| decl.name == t)
            .and_then(|decl| decl.parameters.get("properties").cloned())
            .and_then(|props| props.as_object().cloned())
            .map(|obj| {
                let fields = obj.keys().cloned().collect::<Vec<_>>().join(", ");
                format!(
                    "\n[PARSE_FAULT_SCHEMA] The `{}` action's ONLY valid fields are: {}. Do not invent field names not in this list.",
                    t, fields
                )
            })
    }).unwrap_or_default();

    let item_hint = failing
        .as_ref()
        .map(|(i, t, e)| format!(
            "\n[PARSE_FAULT_ITEM] Item {} (`{}`) is the invalid one: {}. The other items were not the problem.{}",
            i,
            t,
            e,
            if declared_paths.is_empty() {
                String::new()
            } else {
                format!(
                    " For `write_file`, the `path` field is required; use the declared artifact path: {}.",
                    declared_paths.join(", ")
                )
            }
        ))
        .unwrap_or_default();

    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw_proposal.trim().hash(&mut hasher);
    let hash_hex = format!("[PARSE_FAULT_HASH:{:016x}]", hasher.finish());
    let preview_cap = if attempted_type.is_some() { 360 } else { 180 };
    let preview: String = raw_proposal
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(preview_cap)
        .collect();
    let action_rule = if attempted_type.is_none() {
        "No JSON action array was found in your reply. Output ONLY a raw JSON array starting with `[` (no prose preamble, no numbered list). Use key \"type\" and put all fields at top level."
    } else {
        "Re-propose using a valid AgentAction type with its required fields. After a transport-level rejection (parse fault or truncation) you MAY re-emit identical content -- fix only the envelope and fields; do not rewrite substantive content. Use key \"type\" and put ALL fields at top level (never nested under action_input or args)."
    };
    let observation = format!(
        "[PARSE_FAULT] {} Proposal could not be deserialized as a valid AgentAction (preview: {})\n[PARSE_FAULT_ACTION] {}{}",
        hash_hex, preview, action_rule, schema_hint
    );

    let snippet = hash_hex;

    ParseFaultDiagnostic { attempted_type, item_hint, observation, snippet }
}
