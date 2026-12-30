//! Structural normalization for ReAct, nested args, and alias fields.

pub(super) fn normalize_parsed_action_json(clean_text: String) -> String {
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&clean_text) else {
        return clean_text;
    };
    if let Some(arr) = val.as_array_mut() {
        for item in arr.iter_mut() {
            if let Some(obj) = item.as_object_mut() {
                normalize_action_object(obj);
            }
        }
        val.to_string()
    } else if let Some(obj) = val.as_object_mut() {
        normalize_action_object(obj);
        serde_json::Value::Array(vec![val]).to_string()
    } else {
        clean_text
    }
}

fn normalize_action_object(obj: &mut serde_json::Map<String, serde_json::Value>) {
    normalize_numeric_action_fields(obj);
    hoist_nested_action_fields(obj);
    normalize_read_file_chunk_fields(obj);
    unwrap_nested_write_file_content(obj);
}

fn normalize_numeric_action_fields(obj: &mut serde_json::Map<String, serde_json::Value>) {
    // Float to Int normalization for model quirks
    for key in ["start_line", "max_lines", "end_line", "offset", "limit"] {
        let is_len_key = key == "max_lines" || key == "limit";
        if let Some(val) = obj.get_mut(key) {
            let parsed = if let Some(s) = val.as_str() {
                s.trim().parse::<f64>().ok()
            } else {
                val.as_f64()
            };
            if let Some(f) = parsed {
                if is_len_key && f <= 0.0 {
                    *val = serde_json::Value::from(600_u64);
                } else if f >= 0.0 {
                    *val = serde_json::Value::from(f as u64);
                }
            }
        }
    }
}

fn hoist_nested_action_fields(obj: &mut serde_json::Map<String, serde_json::Value>) {
    if let Some(tool_val) = obj.remove("tool") {
        obj.insert("type".to_string(), tool_val);
    }
    if let Some(action_val) = obj.remove("action") {
        obj.insert("type".to_string(), action_val);
    }
    if let Some(target_val) = obj.remove("target_path").or_else(|| obj.remove("output")) {
        obj.insert("output_path".to_string(), target_val);
    }
    if let Some(args_val) = obj.remove("args").or_else(|| obj.remove("arguments")) {
        if let Some(args_obj) = args_val.as_object() {
            for (k, v) in args_obj {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    // ReAct-style nesting: {"action": "x", "action_input": {...}}. Hoist the inner
    // fields to the top level; explicit top-level keys win.
    for nested_key in ["action_input", "input", "parameters", "params"] {
        if let Some(inner) = obj.remove(nested_key) {
            if let Some(inner_obj) = inner.as_object() {
                for (k, v) in inner_obj {
                    obj.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
    }

    // {"halt": true, "reasoning": ...} and {"halt": {...}} shapes.
    if !obj.contains_key("type") {
        if let Some(halt_val) = obj.remove("halt") {
            obj.insert("type".to_string(), serde_json::Value::String("halt".to_string()));
            if let Some(inner_obj) = halt_val.as_object() {
                for (k, v) in inner_obj {
                    obj.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
    }

    // Halt reasoning given as an object of labeled sections: flatten to text.
    if obj.get("type").and_then(serde_json::Value::as_str) == Some("halt") {
        if let Some(sections) = obj.get("reasoning").and_then(serde_json::Value::as_object).cloned()
        {
            let text = sections
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        k,
                        v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            obj.insert("reasoning".to_string(), serde_json::Value::String(text));
        }
    }

    if let Some(cmd) = obj.remove("bash_command") {
        obj.insert("command".to_string(), cmd);
    }

    // filepath is a common model-side alias for `path`. Normalize when explicit `path` is absent.
    if !obj.contains_key("path") {
        if let Some(filepath) = obj.remove("filepath") {
            obj.insert("path".to_string(), filepath);
        }
    }
}

fn normalize_read_file_chunk_fields(obj: &mut serde_json::Map<String, serde_json::Value>) {
    let is_read_file_chunk = obj
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|action_type| action_type == "read_file_chunk");
    if !is_read_file_chunk {
        return;
    }

    // The native ReadFileChunk contract uses `max_lines`, but some models emit
    // an inclusive `end_line`. Normalize aliases before strict AgentAction deserialization.
    if !obj.contains_key("start_line") {
        if let Some(offset) = obj.remove("offset") {
            obj.insert("start_line".to_string(), offset);
        }
    }
    if !obj.contains_key("max_lines") {
        if let Some(limit) = obj.remove("limit") {
            obj.insert("max_lines".to_string(), limit);
        }
    }
    if !obj.contains_key("max_lines") {
        if let (Some(start_line), Some(end_line)) = (
            obj.get("start_line").and_then(serde_json::Value::as_u64),
            obj.get("end_line").and_then(serde_json::Value::as_u64),
        ) {
            if end_line >= start_line {
                obj.insert(
                    "max_lines".to_string(),
                    serde_json::Value::from(end_line - start_line + 1),
                );
            }
        }
    }
    obj.remove("end_line");
}

fn unwrap_nested_write_file_content(obj: &mut serde_json::Map<String, serde_json::Value>) {
    let is_write_file = obj
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|action_type| action_type == "write_file");
    if !is_write_file {
        return;
    }

    let Some(content_val) =
        obj.get("content").and_then(serde_json::Value::as_str).map(str::to_string)
    else {
        return;
    };
    let trimmed = content_val.trim();
    let looks_structured = trimmed.starts_with("```json")
        || trimmed.starts_with("```")
        || trimmed.starts_with('[')
        || trimmed.starts_with('{');

    if !(looks_structured
        && trimmed.contains(r#""type""#)
        && trimmed.contains(r#""write_file""#)
        && trimmed.contains(r#""content""#))
    {
        return;
    }

    let candidate = if trimmed.starts_with("```json") && trimmed.ends_with("```") {
        trimmed["```json".len()..trimmed.len() - 3].trim()
    } else if trimmed.starts_with("```") && trimmed.ends_with("```") {
        trimmed[3..trimmed.len() - 3].trim()
    } else {
        trimmed
    };

    if let Ok(nested_val) = serde_json::from_str::<serde_json::Value>(candidate) {
        let inner_content = nested_val
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|item| item.as_object())
            .and_then(|item| item.get("type"))
            .and_then(serde_json::Value::as_str)
            .filter(|kind| *kind == "write_file")
            .and_then(|_| {
                nested_val
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(|item| item.get("content"))
                    .and_then(serde_json::Value::as_str)
            })
            .or_else(|| {
                nested_val
                    .as_object()
                    .filter(|item| {
                        item.get("type")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|kind| kind == "write_file")
                    })
                    .and_then(|item| item.get("content"))
                    .and_then(serde_json::Value::as_str)
            });

        if let Some(real_text) = inner_content {
            obj.insert("content".to_string(), serde_json::Value::String(real_text.to_string()));
        }
    }
}

