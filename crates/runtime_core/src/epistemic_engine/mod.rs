use crate::json_parser::sanitize_json_escapes;
use serde::{Deserialize, Serialize};

mod api_client;
mod evidence_format;
mod hypothesis;
mod judge;
mod propose;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use hypothesis::is_inline_analysis_hypothesis;
pub use judge::CRITIC_GROUNDING_PREAMBLE;

fn default_critic_approved() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CriticResponse {
    pub critique: String,
    pub confidence_modifier: f32,
    #[serde(default = "default_critic_approved")]
    pub approved: bool,
}

pub struct EpistemicEngine;

fn find_json_start(text: &str) -> Option<usize> {
    for (i, c) in text.char_indices() {
        if c == '{' {
            let rest = text[i + 1..].trim_start();
            if rest.starts_with('"') || rest.starts_with('}') {
                return Some(i);
            }
        } else if c == '[' {
            let rest = text[i + 1..].trim_start();
            if rest.starts_with('{') || rest.starts_with(']') {
                return Some(i);
            }
        }
    }
    None
}

fn extract_json_block(raw: &str) -> &str {
    let text = raw.trim();
    if let Some(s) = find_json_start(text) {
        let is_array = text[s..].starts_with('[');
        let open_char = if is_array { '[' } else { '{' };
        let close_char = if is_array { ']' } else { '}' };

        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        for (i, c) in text[s..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
                continue;
            }
            if c == '"' {
                in_string = true;
            } else if c == open_char {
                depth += 1;
            } else if c == close_char {
                depth -= 1;
                if depth == 0 {
                    return &text[s..=s + i];
                }
            }
        }
    }
    text
}


/// Best-effort recovery when primary extract_json_block output fails to parse.
/// Finds the largest balanced `{...}` that contains `"goal_satisfied"`.
pub(crate) fn recover_goal_json(raw: &str) -> Option<serde_json::Value> {
    let bytes = raw.as_bytes();
    let mut best: Option<&str> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        let mut j = i;
        while j < bytes.len() {
            let c = bytes[j] as char;
            if in_string {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = true;
            } else if c == '{' {
                depth += 1;
            } else if c == '}' {
                depth -= 1;
                if depth == 0 {
                    let candidate = &raw[i..=j];
                    if candidate.contains("\"goal_satisfied\"") {
                        if best.as_ref().map_or(true, |b| candidate.len() > b.len()) {
                            best = Some(candidate);
                        }
                    }
                    break;
                }
            }
            j += 1;
        }
        i += 1;
    }
    best.and_then(|s| serde_json::from_str(s).ok())
}


impl EpistemicEngine {
    fn scope_to_node_instructions(mission: &str) -> &str {
        let end = mission
            .find("\nROOT DIRECTIVE CONTEXT:")
            .or_else(|| mission.find("\nLINEAGE CONTEXT:"))
            .unwrap_or(mission.len());

        &mission[..end]
    }

    /// Remove `<thought>...</thought>` and `<think>...</think>` blocks that models leak into responses.
    pub(crate) fn strip_thought_tags(s: &str) -> String {
        let mut out = s.to_string();
        for (open, close) in [("<thought>", "</thought>"), ("<think>", "</think>")] {
            while let Some(a) = out.find(open) {
                match out[a..].find(close) {
                    Some(rel) => out.replace_range(a..a + rel + close.len(), ""),
                    None => {
                        out.truncate(a);
                        break;
                    }
                }
            }
        }
        out.trim().to_string()
    }

    fn env_model_cascade(env_keys: &[&str], defaults: Vec<String>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for key in env_keys {
            if let Ok(v) = std::env::var(key) {
                for part in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if !out.iter().any(|e| e == part) {
                        out.push(part.to_string());
                    }
                }
                if !out.is_empty() {
                    break;
                }
            }
        }
        for d in defaults {
            if !out.iter().any(|e| e == &d) {
                out.push(d);
            }
        }
        out
    }
}
