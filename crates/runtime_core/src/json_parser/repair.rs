use anyhow::Result;

pub fn sanitize_json_escapes(json_str: &str) -> String {
    let mut sanitized = String::with_capacity(json_str.len() + 128);
    let mut chars = json_str.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some(c) = chars.next() {
        if !in_string {
            if c == '"' {
                in_string = true;
            }
            sanitized.push(c);
            continue;
        }

        if escaped {
            escaped = false;
            sanitized.push(c);
            continue;
        }

        match c {
            '"' => {
                in_string = false;
                sanitized.push('"');
            }
            '\n' => sanitized.push_str("\\n"),
            '\r' => sanitized.push_str("\\r"),
            '\t' => sanitized.push_str("\\t"),
            '\\' => {
                let valid_escape = match chars.peek().copied() {
                    Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => true,
                    Some('u') => {
                        let mut look = chars.clone();
                        let _ = look.next();
                        (0..4).all(|_| look.next().is_some_and(|h| h.is_ascii_hexdigit()))
                    }
                    _ => false,
                };
                if valid_escape {
                    escaped = true;
                    sanitized.push('\\');
                } else {
                    sanitized.push_str("\\\\");
                }
            }
            _ => sanitized.push(c),
        }
    }
    sanitized
}

pub(super) fn strip_outer_markdown_json_block(text: &str) -> &str {
    // Only unwrap fences when the payload is NOT already a bare JSON array/object.
    let mut extracted = text;
    let is_bare_json = text.starts_with('[') || text.starts_with('{');
    if !is_bare_json {
        if let Some(start) = text.find("```json") {
            if let Some(end) = text[start + 7..].find("```") {
                extracted = &text[start + 7..start + 7 + end];
            }
        } else if let Some(start) = text.find("```") {
            if let Some(end) = text[start + 3..].find("```") {
                let inner = text[start + 3..start + 3 + end].trim();
                if find_json_array_start(inner).is_some() || find_json_object_start(inner).is_some()
                {
                    extracted = inner;
                }
            }
        }
    }
    extracted.trim()
}

fn find_json_array_start(s: &str) -> Option<usize> {
    // Strict JSON boundary discovery (Do NOT match pseudo-text like [TOOL]:
    // or marker brackets like `[READ_OK]` inside a top-level `{...}` object's string fields).
    for (i, b) in s.bytes().enumerate() {
        if b == b'[' {
            let rest = s[i + 1..].trim_start();
            if rest.starts_with('{') || rest.starts_with(']') {
                return Some(i);
            }
        }
    }
    None
}

fn find_json_object_start(s: &str) -> Option<usize> {
    for (i, b) in s.bytes().enumerate() {
        if b == b'{' {
            let rest = s[i + 1..].trim_start();
            if rest.starts_with('"') || rest.starts_with('}') {
                return Some(i);
            }
        }
    }
    None
}

pub(super) fn slice_json_start(extracted: &str) -> Result<&str> {
    let arr_start = find_json_array_start(extracted);
    let obj_start = find_json_object_start(extracted);

    match (extracted.starts_with('{'), obj_start, arr_start) {
        (true, _, _) => Ok(extracted),
        (false, Some(os), Some(as_)) if os < as_ => Ok(&extracted[os..]),
        (false, Some(os), None) => Ok(&extracted[os..]),
        (false, _, Some(as_)) => Ok(&extracted[as_..]),
        _ => Err(anyhow::anyhow!("No JSON boundaries found in model output.")),
    }
}

pub(super) fn first_json_value(s: &str) -> String {
    // Models sometimes emit several JSON values back to back (`{..}{..}` or
    // `[..]\n[..]`). Keep only the first complete value; if it does not parse,
    // fall back to the unmodified text so existing behavior is unchanged.
    let mut it = serde_json::Deserializer::from_str(s).into_iter::<serde_json::Value>();
    match it.next() {
        Some(Ok(_)) => {
            let end = it.byte_offset();
            s[..end].to_string()
        }
        _ => s.to_string(),
    }
}

pub(super) fn strip_control_token_leaks(clean_text: String) -> Result<String> {
    // Strip model control-token leaks (<|end|>, <rfl:...>) from string fields.
    // A halt whose text was cut is a parse fault: re-propose, do not accept.
    match serde_json::from_str::<serde_json::Value>(&clean_text) {
        Ok(orig) => {
            let confined = crate::proposal_sanitize::leak_confined_to_reasoning(&orig);
            let s = crate::proposal_sanitize::sanitize(orig);
            if s.stripped && !confined {
                return Err(anyhow::anyhow!(
                    "PARSE_FAULT: control-token leak in proposal; re-propose"
                ));
            }
            Ok(serde_json::to_string(&s.value).unwrap_or(clean_text))
        }
        Err(_) => Ok(clean_text),
    }
}

fn slice_first_json_array(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let Some(start) = bytes.iter().position(|&b| b == b'[') else {
        return raw;
    };
    let mut in_str = false;
    let mut escape = false;
    let mut depth = 0usize;
    for (idx, &b) in bytes[start..].iter().enumerate() {
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return &raw[start..=start + idx];
                }
            }
            _ => {}
        }
    }
    raw
}

fn inject_missing_reasoning_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 32);
    let mut i = 0usize;
    let bytes = raw.as_bytes();
    let mut in_str = false;
    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            let ch = raw[i..].chars().next().unwrap();
            out.push(ch);
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b',' {
            out.push(',');
            i += 1;
            let ws_start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            out.push_str(&raw[ws_start..i]);
            if i < bytes.len() && bytes[i] == b'"' {
                let str_start = i;
                i += 1;
                let mut s_esc = false;
                while i < bytes.len() {
                    if s_esc {
                        s_esc = false;
                    } else if bytes[i] == b'\\' {
                        s_esc = true;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                let str_end = i;
                let mut after = i;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if after < bytes.len() && bytes[after] == b'}' {
                    out.push_str("\"reasoning\": ");
                }
                out.push_str(&raw[str_start..str_end]);
                continue;
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        if b == b'"' {
            in_str = true;
        }
        i += ch.len_utf8();
    }
    out
}

fn fix_unescaped_string_quotes(json: &str) -> String {
    let chars: Vec<char> = json.chars().collect();
    let mut result = String::with_capacity(json.len() + 128);
    let mut in_string = false;
    let mut escape = false;

    for (i, &ch) in chars.iter().enumerate() {
        if escape {
            result.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' => {
                result.push('\\');
                escape = true;
            }
            '"' => {
                if !in_string {
                    in_string = true;
                    result.push('"');
                } else {
                    let mut j = i + 1;
                    while j < chars.len() && chars[j].is_whitespace() {
                        j += 1;
                    }
                    let next = chars.get(j).copied().unwrap_or('\0');
                    if next == ':' || next == ',' || next == '}' || next == ']' || next == '\0' {
                        in_string = false;
                        result.push('"');
                    } else {
                        result.push_str("\\\"");
                    }
                }
            }
            _ => result.push(ch),
        }
    }
    result
}

pub(super) fn repair_malformed_action_array(raw: &str) -> Option<String> {
    let sliced = slice_first_json_array(raw);
    let quote_fixed = fix_unescaped_string_quotes(sliced);
    let repaired = inject_missing_reasoning_key(&quote_fixed);
    if repaired != raw {
        Some(repaired)
    } else {
        None
    }
}

