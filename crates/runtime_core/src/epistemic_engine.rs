use crate::json_parser::sanitize_json_escapes;
use crate::provider::{resolve_provider, AuthStyle};
use crate::tools::schema::{all_tool_declarations, extract_tool_calls_from_response};
use anyhow::{anyhow, Result};
use nexus_strategy_algorithms::{DirectiveInputs, DirectiveStrategyCompiler};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Duration;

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

impl EpistemicEngine {
    /// Raw-text completion: no tools, no forced tool choice, temperature > 0.
    /// Used when a deliverable must be emitted as a whole file, not as a tool argument.
    pub async fn coder_complete(
        client: &Client,
        api_key: &str,
        models: &[String],
        prompt: &str,
        temperature: f64,
    ) -> Result<String> {
        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {"temperature": temperature, "maxOutputTokens": 32768}
        });
        Self::safe_api_call(client, api_key, models, &payload).await
    }

    pub async fn safe_api_call(
        client: &Client,
        _api_key: &str,
        models: &[String],
        payload: &Value,
    ) -> Result<String> {
        eprintln!("[MODEL TRACE] safe_api_call models={:?}", models);
        // Providers reject an empty tool list (NVIDIA NIM: HTTP 400). Strip it once, up front.
        let stripped_payload = strip_empty_tools(payload);
        let payload: &Value = stripped_payload.as_ref().unwrap_or(payload);

        if models.is_empty() {
            return Err(anyhow!(
                "No models configured -- check NEXUS_HEAVY_MODEL/NEXUS_HEAVY_CASCADE \
(or the light/planner equivalents) in .env."
            ));
        }
        let mut last_err = anyhow!("No models available in cascade.");
        let total_models = models.len();
        for (model_idx, model_endpoint) in models.iter().enumerate() {
            if model_idx + 1 < total_models && Self::model_cooling(model_endpoint) {
                eprintln!(
                    "[MODEL TRACE] skipping {} (cooldown after repeated overload)",
                    model_endpoint
                );
                continue;
            }
            let resolved = resolve_provider(model_endpoint);
            let mut retries = 0;
            let mut max_tokens_override: Option<u64> = None;
            let mut strip_reasoning_params = false;

            loop {
                eprintln!(
                    "[MODEL TRACE] -> attempt model={} provider={} retry={}",
                    model_endpoint, resolved.provider_name, retries
                );
                let (url, req_payload) = match resolved.provider_name {
                    "google" => {
                        let u = format!(
                            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
                            model_endpoint.replace("models/", ""),
                            resolved.api_key
                        );

                        // Gemini's generateContent endpoint rejects unknown
                        // top-level fields with 400 INVALID_ARGUMENT. The
                        // forced_tool_choice hint is an OpenAI-shaped extension
                        // consumed only by the NVIDIA/Nexus branch below; it
                        // must not leak into the Gemini payload.
                        //
                        // The strategist prompt already names the selected
                        // native tool, and the response parser
                        // (extract_tool_call_from_response) accepts Gemini's
                        // native functionCall shape, so the hint is advisory
                        // on this provider and can be dropped.
                        //
                        // If Gemini ever needs a hard constraint, translate
                        // instead to:
                        //   tool_config.function_calling_config.mode = "ANY"
                        //   tool_config.function_calling_config.allowed_function_names = [name]
                        // That is a behavioral change and is NOT done here.
                        let mut p = payload.clone();
                        let forced_tool =
                            p.as_object_mut().and_then(|o| o.remove("forced_tool_choice"));
                        if let Some(ftc) = forced_tool {
                            let fname = ftc
                                .pointer("/function/name")
                                .and_then(|v| v.as_str())
                                .or_else(|| ftc.as_str());
                            let declared = p
                                .pointer("/tools/0/functionDeclarations")
                                .and_then(|v| v.as_array())
                                .is_some_and(|arr| {
                                    arr.iter()
                                        .any(|t| t.get("name").and_then(|v| v.as_str()) == fname)
                                });
                            if declared {
                                if let Some(name) = fname {
                                    p["tool_config"] = serde_json::json!({
                                        "function_calling_config": {
                                            "mode": "ANY",
                                            "allowed_function_names": [name]
                                        }
                                    });
                                }
                            }
                        }
                        let ep_l = model_endpoint.to_ascii_lowercase();
                        let thinking_cfg = if strip_reasoning_params {
                            None
                        } else if ep_l.contains("2.5") {
                            if ep_l.contains("pro") {
                                Some(serde_json::json!({ "thinkingBudget": 128 }))
                            } else {
                                Some(serde_json::json!({ "thinkingBudget": 0 }))
                            }
                        } else if ep_l.contains("gemini-3") || ep_l.contains("flash-lite") {
                            Some(serde_json::json!({ "thinkingLevel": "MINIMAL" }))
                        } else {
                            None
                        };
                        if let Some(tc) = thinking_cfg {
                            if let Some(gen) =
                                p.pointer_mut("/generationConfig").and_then(|v| v.as_object_mut())
                            {
                                gen.entry("thinkingConfig").or_insert(tc);
                            } else if let Some(obj) = p.as_object_mut() {
                                obj.insert(
                                    "generationConfig".into(),
                                    serde_json::json!({ "thinkingConfig": tc }),
                                );
                            }
                        }
                        if let Some(override_tokens) = max_tokens_override {
                            if let Some(gen) =
                                p.pointer_mut("/generationConfig").and_then(|v| v.as_object_mut())
                            {
                                gen.insert(
                                    "maxOutputTokens".into(),
                                    serde_json::json!(override_tokens),
                                );
                            } else if let Some(obj) = p.as_object_mut() {
                                obj.insert(
                                    "generationConfig".into(),
                                    serde_json::json!({ "maxOutputTokens": override_tokens }),
                                );
                            }
                        }
                        (u, p)
                    }
                    "nvidia" | "nexus" | "reflection" => {
                        let text = payload
                            .pointer("/contents/0/parts/0/text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");

                        let requested_max_tokens = max_tokens_override.unwrap_or_else(|| {
                            payload
                                .pointer("/generationConfig/maxOutputTokens")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(4096)
                        });
                        let ep_lower = model_endpoint.to_ascii_lowercase();
                        let effective_max_tokens = (if ep_lower.contains("nemotron-3-ultra")
                            || ep_lower.contains("nemotron-3.5")
                            || ep_lower.contains("nemotron-3-nano")
                            || ep_lower.contains("laguna")
                            || ep_lower.starts_with("minimaxai/")
                            || (model_endpoint.contains("Beam") && retries >= 1)
                        {
                            requested_max_tokens.max(16384)
                        } else {
                            requested_max_tokens
                        })
                        .saturating_mul(2u64.pow(retries.min(3) as u32));

                        let mut p = serde_json::json!({
                            "model": model_endpoint,
                            "messages": [{"role": "user", "content": text}],
                            "max_tokens": effective_max_tokens,
                            "temperature": (match retries { 0 => 0.0_f64, 1 => 0.3, 2 => 0.6, _ => 0.8 })
                        });
                        if model_endpoint.contains("Beam") {
                            p["reasoning_effort"] = serde_json::json!("low");
                        }

                        if let Some(funcs) = payload
                            .pointer("/tools/0/functionDeclarations")
                            .and_then(|v| v.as_array())
                        {
                            let oai_tools: Vec<Value> = funcs
                                .iter()
                                .map(|f| serde_json::json!({"type": "function", "function": f}))
                                .collect();

                            p.as_object_mut()
                                .unwrap()
                                .insert("tools".to_string(), Value::Array(oai_tools));
                        }

                        // The Cortex action-proposal path may explicitly require
                        // the selected native strategy tool. This is intentionally
                        // opt-in so unrelated safe_api_call() callers are unchanged.
                        if let Some(tool_choice) = payload.get("forced_tool_choice") {
                            // Only force a tool the request actually declares;
                            // otherwise the API rejects it with a 400.
                            let forced_name = tool_choice
                                .pointer("/function/name")
                                .and_then(|v| v.as_str())
                                .or_else(|| tool_choice.as_str());
                            let declared = p
                                .get("tools")
                                .and_then(|t| t.as_array())
                                .map(|arr| {
                                    arr.iter().any(|t| {
                                        t.pointer("/function/name").and_then(|v| v.as_str())
                                            == forced_name
                                    })
                                })
                                .unwrap_or(false);
                            if declared || forced_name.is_none() {
                                p.as_object_mut()
                                    .unwrap()
                                    .insert("tool_choice".to_string(), tool_choice.clone());
                            }
                        }

                        if let Some(mime) = payload
                            .pointer("/generationConfig/responseMimeType")
                            .and_then(|v| v.as_str())
                        {
                            if mime == "application/json" {
                                let msg = format!("{}\n\nCRITICAL: You must return a valid JSON object. Do NOT wrap it in markdown blockquotes.", text);
                                p["messages"][0]["content"] = serde_json::json!(msg);
                            }
                        }
                        // Reasoning control for NVIDIA NIM & Poolside
                        if !strip_reasoning_params && resolved.provider_name == "nvidia" {
                            if ep_lower.starts_with("z-ai/") {
                                p["reasoning_effort"] = serde_json::json!("none");
                                p["chat_template_kwargs"] = serde_json::json!({
                                    "enable_thinking": false,
                                    "clear_thinking": true
                                });
                            } else if ep_lower.contains("minimax") {
                                p["chat_template_kwargs"] = serde_json::json!({
                                    "enable_thinking": false,
                                    "clear_thinking": true
                                });
                            } else if ep_lower.starts_with("poolside/") {
                                p["reasoning_effort"] = serde_json::json!("none");
                                p["chat_template_kwargs"] = serde_json::json!({
                                    "enable_thinking": false,
                                    "clear_thinking": true
                                });
                            } else if ep_lower.starts_with("qwen/") {
                                p["chat_template_kwargs"] = serde_json::json!({
                                    "enable_thinking": false
                                });
                            } else {
                                p["chat_template_kwargs"] = serde_json::json!({
                                    "enable_thinking": false,
                                    "clear_thinking": true
                                });
                            }
                        }
                        (resolved.endpoint.clone(), p)
                    }
                    _ => {
                        return Err(anyhow!(
                            "Unknown provider configured: {}",
                            resolved.provider_name
                        ))
                    }
                };

                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                let timeout_secs = std::env::var("NEXUS_API_TIMEOUT_SECS")
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .filter(|&s| s >= 10)
                    .unwrap_or(60);
                let mut req =
                    client.post(&url).json(&req_payload).timeout(Duration::from_secs(timeout_secs));
                if resolved.provider_name == "google" {
                    req = req.header("x-goog-api-key", &resolved.api_key);
                } else {
                    match resolved.auth {
                        AuthStyle::Bearer => {
                            req =
                                req.header("Authorization", format!("Bearer {}", resolved.api_key));
                        }
                        AuthStyle::GoogleApiKey => {
                            req = req.header("x-goog-api-key", &resolved.api_key);
                        }
                    }
                }

                let res = match req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        let timed_out = e.is_timeout();
                        last_err = anyhow::anyhow!("Network timeout/error: {}", e);
                        retries += 1;
                        eprintln!(
                            "[RETRY] {} connection-error attempt {}/2: {}",
                            model_endpoint, retries, last_err
                        );
                        Self::note_model_overload(model_endpoint);
                        if (timed_out && model_idx + 1 < total_models) || retries >= 2 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(std::cmp::min(
                            2_u64.pow(retries as u32),
                            5,
                        )))
                        .await;
                        continue;
                    }
                };

                let status = res.status();
                if status.is_server_error()
                    || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                    || status.as_u16() == 529
                    || status.as_u16() == 500
                {
                    last_err = anyhow::anyhow!("API Overloaded ({}). Retrying...", status);
                    retries += 1;
                    eprintln!(
                        "[RETRY] {} server-overload attempt {}/2: {}",
                        model_endpoint, retries, last_err
                    );
                    Self::note_model_overload(model_endpoint);
                    // Fail over to the next model quickly. Ten same-model
                    // retries on a persistently overloaded endpoint stalled a
                    // single call for ~8 minutes while healthy fallbacks idle.
                    if model_idx + 1 < total_models || retries >= 2 {
                        break;
                    }
                    let backoff = std::cmp::min(2_u64.pow(retries as u32) * 2, 8);
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    continue;
                }

                let body: Value = match res.json().await {
                    Ok(b) => b,
                    Err(e) => {
                        last_err = anyhow::anyhow!("JSON Parse Error: {}", e);
                        retries += 1;
                        eprintln!(
                            "[RETRY] {} json-parse-error attempt {}/3: {}",
                            model_endpoint, retries, last_err
                        );
                        if retries > 3 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                };

                match resolved.provider_name {
                    "google" => {
                        if let Some(err) = body
                            .pointer("/error/message")
                            .or_else(|| body.pointer("/0/error/message"))
                            .and_then(|v| v.as_str())
                        {
                            eprintln!(
                                "[MODEL TRACE] <- err model={} provider=google status={} msg={}",
                                model_endpoint, status, err
                            );
                            last_err = anyhow!("Gemini API Error: {}", err);
                            if err.contains("quota")
                                || err.contains("rate limit")
                                || err.contains("RESOURCE_EXHAUSTED")
                            {
                                crate::model_config::report_rate_limit(model_endpoint);
                                break;
                            }
                            if err.contains("Internal error")
                                || err.contains("503")
                                || err.contains("500")
                                || err.contains("Internal server error")
                            {
                                retries += 1;
                                // Same fail-fast policy as the HTTP-status path.
                                if model_idx + 1 < total_models || retries >= 2 {
                                    break;
                                }
                                let backoff = std::cmp::min(2_u64.pow(retries as u32) * 2, 8);
                                tokio::time::sleep(Duration::from_secs(backoff)).await;
                                continue;
                            }
                            let err_l = err.to_ascii_lowercase();
                            if !strip_reasoning_params
                                && (status == reqwest::StatusCode::BAD_REQUEST
                                    || status.as_u16() == 422)
                                && (err_l.contains("thinking")
                                    || err_l.contains("budget")
                                    || err_l.contains("reasoning")
                                    || err_l.contains("invalid_argument"))
                            {
                                eprintln!(
                                    "[MODEL TRACE] stripping thinkingConfig after {} on {}",
                                    status, model_endpoint
                                );
                                strip_reasoning_params = true;
                                continue;
                            }
                            break;
                        }
                    }
                    "nvidia" | "nexus" | "bob" if body.get("error").is_some() => {
                        eprintln!(
                            "[MODEL TRACE] <- err model={} provider={} status={} body={:?}",
                            model_endpoint,
                            resolved.provider_name,
                            status,
                            body.get("error")
                        );
                        last_err = anyhow!("NVIDIA/Nexus API Error: {:?}", body);
                        if !strip_reasoning_params
                            && resolved.provider_name == "nvidia"
                            && (status == reqwest::StatusCode::BAD_REQUEST
                                || status.as_u16() == 422)
                        {
                            eprintln!(
                                    "[MODEL TRACE] stripping reasoning_effort/chat_template_kwargs after {} on {}",
                                    status, model_endpoint
                                );
                            strip_reasoning_params = true;
                            continue;
                        }
                        break;
                    }
                    _ => {}
                }

                match extract_tool_calls_from_response(&body) {
                    Ok(actions) => {
                        if let Ok(json_str) = serde_json::to_string(&actions) {
                            return Ok(json_str);
                        }
                    }
                    Err(e) => {
                        let had_native_call = body
                            .pointer("/choices/0/message/tool_calls")
                            .and_then(|v| v.as_array())
                            .is_some_and(|a| !a.is_empty())
                            || body
                                .pointer("/candidates/0/content/parts")
                                .and_then(|v| v.as_array())
                                .is_some_and(|parts| {
                                    parts.iter().any(|p| p.get("functionCall").is_some())
                                });
                        if had_native_call {
                            eprintln!("[TOOL_CALL_EXTRACT_ERR] model={} err={}", model_endpoint, e);
                        }
                    }
                }

                let mut final_text = String::new();
                match resolved.provider_name {
                    "google" => {
                        if let Some(parts) =
                            body.pointer("/candidates/0/content/parts").and_then(|v| v.as_array())
                        {
                            for part in parts {
                                if part.get("thought").and_then(|t| t.as_bool()).unwrap_or(false) {
                                    continue;
                                }
                                if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                                    final_text.push_str(text);
                                }
                            }
                        }
                    }
                    "nvidia" | "nexus" | "reflection" => {
                        if let Some(content) =
                            body.pointer("/choices/0/message/content").and_then(|v| v.as_str())
                        {
                            final_text = content.to_string();
                        }
                        // Forced tool_choice returns the action in tool_calls with content null.
                        if final_text.trim().is_empty() {
                            if let Some(calls) = body
                                .pointer("/choices/0/message/tool_calls")
                                .and_then(|v| v.as_array())
                            {
                                let actions: Vec<Value> = calls
                                    .iter()
                                    .filter_map(|c| {
                                        let name = c.pointer("/function/name")?.as_str()?;
                                        let args_str =
                                            c.pointer("/function/arguments")?.as_str()?;
                                        let mut args: Value =
                                            serde_json::from_str(args_str).ok()?;
                                        args.as_object_mut()?.insert(
                                            "type".to_string(),
                                            Value::String(name.to_string()),
                                        );
                                        Some(args)
                                    })
                                    .collect();
                                if !actions.is_empty() {
                                    final_text =
                                        serde_json::to_string(&actions).unwrap_or_default();
                                }
                            }
                        }
                        if final_text.trim().is_empty() {
                            eprintln!(
                                "[EMPTY_CONTENT] model={} finish_reason={} rc_len={} has_tool_calls={}",
                                model_endpoint,
                                body.pointer("/choices/0/finish_reason").and_then(|v| v.as_str()).unwrap_or("?"),
                                body.pointer("/choices/0/message/reasoning_content")
                                    .and_then(|v| v.as_str()).map(str::len).unwrap_or(0),
                                body.pointer("/choices/0/message/tool_calls").is_some()
                            );
                        }
                    }
                    _ => {}
                }

                let finish_reason = match resolved.provider_name {
                    "google" => body
                        .pointer("/candidates/0/finishReason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    _ => body
                        .pointer("/choices/0/finish_reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                };

                if finish_reason == "MAX_TOKENS" || finish_reason == "length" {
                    let current_budget = max_tokens_override.unwrap_or_else(|| {
                        payload
                            .pointer("/generationConfig/maxOutputTokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(4096)
                    });
                    let next_budget = current_budget.saturating_mul(2).min(32768);
                    last_err = anyhow!(
                        "{} response truncated ({}) after {} chars at max_tokens={} -- retrying",
                        model_endpoint,
                        finish_reason,
                        final_text.len(),
                        current_budget
                    );
                    retries += 1;
                    eprintln!(
                        "[RETRY] {} truncated-response attempt {}/3: {}",
                        model_endpoint, retries, last_err
                    );
                    if retries >= 3 || (next_budget == current_budget && retries >= 2) {
                        break;
                    }
                    max_tokens_override = Some(next_budget);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }

                if final_text.trim().is_empty() {
                    last_err = anyhow!(
                        "{} returned empty content (finish_reason={})",
                        model_endpoint,
                        finish_reason
                    );
                    retries += 1;
                    eprintln!(
                        "[RETRY] {} empty-content attempt {}/2: {}",
                        model_endpoint, retries, last_err
                    );
                    if retries >= 2 {
                        Self::note_model_overload(model_endpoint);
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                let cleaned = Self::strip_thought_tags(&final_text);
                let out = if cleaned.trim().is_empty() { final_text.clone() } else { cleaned };
                Self::note_model_ok(model_endpoint);
                let t = out.trim();
                let cleaned_out = t
                    .split_once('\n')
                    .and_then(|(first, rest)| {
                        let fl = first.trim();
                        if fl != "```" && !fl.eq_ignore_ascii_case("```json") {
                            return None;
                        }
                        if let Some((body, last)) = rest.rsplit_once('\n') {
                            (last.trim() == "```").then(|| body.trim())
                        } else {
                            (rest.trim() == "```").then_some("")
                        }
                    })
                    .unwrap_or(t);
                return Ok(cleaned_out.to_string());
            }
        }
        Err(anyhow!("Model Cascade Exhausted. Final error: {}", last_err))
    }

    /// Restrict deterministic directive parsing to the node-local portion
    /// of task_manager.rs's combined_mission template.
    ///
    /// ROOT DIRECTIVE CONTEXT and LINEAGE CONTEXT are background context and
    /// must not influence deterministic strategy selection for this node.
    /// When those headers are absent, preserve direct-call behavior by
    /// returning the complete mission unchanged.
    fn scope_to_node_instructions(mission: &str) -> &str {
        let end = mission
            .find("\nROOT DIRECTIVE CONTEXT:")
            .or_else(|| mission.find("\nLINEAGE CONTEXT:"))
            .unwrap_or(mission.len());

        &mission[..end]
    }

    /// Prompt-window `evidence` while keeping physically read source whole.
    ///
    /// RULE 6 and the verifier's quote clause require the judging model to
    /// SEE the source a halt's claims are about; naive head/tail windows
    /// elide the middle of a large [READ_OK] ... FULL FILE CONTENT block --
    /// exactly where the interesting lines live -- so grounded claims fail
    /// for lack of visible quotes. This windows only the non-read material;
    /// every read-record region survives verbatim and in order.
    /// Region boundaries use a POSITIVE list of known evidence markers: an
    /// unknown bracketed line (e.g. a source line starting with `[ERROR]`)
    /// does NOT end the pinned region -- when in doubt we over-pin, never
    /// silently drop source. Oversized regions are capped with a VISIBLE
    /// marker, never silently, because the critic may run on a small-context
    /// tier. The strategist keeps its own strict 2500-char edge budget on
    /// purpose (4K-context persona); only judgment layers pin reads.
    fn overload_state(
    ) -> &'static std::sync::Mutex<std::collections::HashMap<String, (u32, std::time::Instant)>>
    {
        static S: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<String, (u32, std::time::Instant)>>,
        > = std::sync::OnceLock::new();
        S.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    /// Record an overload (5xx/429). After 2 in a row the model is skipped for 120s.
    pub(crate) fn note_model_overload(model: &str) {
        if let Ok(mut m) = Self::overload_state().lock() {
            let e = m.entry(model.to_string()).or_insert((0, std::time::Instant::now()));
            e.0 += 1;
            if e.0 >= 2 {
                e.1 = std::time::Instant::now() + std::time::Duration::from_secs(120);
            }
        }
    }

    pub(crate) fn note_model_ok(model: &str) {
        if let Ok(mut m) = Self::overload_state().lock() {
            m.remove(model);
        }
    }

    pub(crate) fn model_cooling(model: &str) -> bool {
        Self::overload_state()
            .lock()
            .ok()
            .and_then(|m| m.get(model).map(|(f, u)| *f >= 2 && std::time::Instant::now() < *u))
            .unwrap_or(false)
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

    /// Prefixes `[READ_OK]` / `[READ_CHUNK_OK]` body lines with `L<n>:`
    /// for LLM prompts without altering stored session evidence.
    pub(crate) fn number_read_bodies_for_prompt(evidence: &str) -> String {
        let parse_chunk_start = |ts: &str| -> usize {
            ts.split("| Lines ")
                .nth(1)
                .and_then(|rest| rest.split('-').next())
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(1)
        };
        let is_stop = |t: &str| -> bool {
            [
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                "[PROPOSITION]",
                crate::evidence_markers::tag::WRITE_OK,
                "[WRITE_ACCEPTED]",
                crate::evidence_markers::tag::CMD_OK,
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::SEARCH_CHECKED_OK,
                "[CONTENT TRUNCATED",
                "[INHERITED_EVIDENCE_BODY_",
                "[END_INHERITED",
                crate::evidence_markers::tag::HALT,
                crate::evidence_markers::tag::CRITIC_VETO,
                "[CONFORMANCE",
                "ARTIFACT CONTENT (",
                "[VERIFY_READ",
                "[WRITE_TRUNCATION]",
                "[PARSE_FAULT]",
                "[END PINNED",
                "[... ",
                "... [",
            ]
            .iter()
            .any(|p| t.starts_with(p))
        };

        let mut out = String::with_capacity(evidence.len() + 1024);
        let mut pending = false;
        let mut next_line: Option<usize> = None;
        let mut first_body = false;

        for line in evidence.lines() {
            let ts = line.trim_start();
            if ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK) {
                pending = true;
                next_line = Some(parse_chunk_start(ts));
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if ts.starts_with(crate::evidence_markers::tag::READ_OK) {
                pending = true;
                next_line = Some(1);
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if pending {
                out.push_str(line);
                out.push('\n');
                if ts == "FULL FILE CONTENT:" || ts == "CONTENT:" {
                    pending = false;
                    first_body = true;
                } else if ts == "DIRECTORY LISTING:" || is_stop(ts) {
                    pending = false;
                    next_line = None;
                }
                continue;
            }
            if let Some(n) = next_line {
                if is_stop(ts) {
                    next_line = None;
                    first_body = false;
                    out.push_str(line);
                    out.push('\n');
                    continue;
                }
                if first_body {
                    first_body = false;
                    let prefix = format!("L{}: ", n);
                    if line.starts_with(&prefix) {
                        next_line = None;
                        out.push_str(line);
                        out.push('\n');
                        continue;
                    }
                }
                out.push_str(&format!("L{}: {}\n", n, line));
                next_line = Some(n.saturating_add(1));
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !evidence.ends_with('\n') && out.ends_with('\n') {
            out.pop();
        }
        out
    }

    pub(crate) fn compress_preserving_reads(evidence: &str, head: usize, tail: usize) -> String {
        Self::compress_preserving_reads_budget(evidence, head, tail, 100_000)
    }

    pub(crate) fn compress_preserving_reads_budget(
        evidence: &str,
        head: usize,
        tail: usize,
        max_pinned_total: usize,
    ) -> String {
        Self::compress_preserving_reads_budget_cap(evidence, head, tail, max_pinned_total, 30_000)
    }

    /// Same as `compress_preserving_reads_budget` with an explicit per-read cap.
    /// The final HALT verifier uses a larger cap so files of ~50-80 KB are
    /// judged whole instead of being cut mid-function.
    pub(crate) fn compress_preserving_reads_budget_cap(
        evidence: &str,
        head: usize,
        tail: usize,
        max_pinned_total: usize,
        max_region: usize,
    ) -> String {
        let n_read_regions = evidence
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                t.starts_with(crate::evidence_markers::tag::READ_OK) || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            })
            .map(|l| l.trim())
            .collect::<std::collections::HashSet<_>>()
            .len()
            .max(1);
        let per_region_cap = (max_pinned_total / n_read_regions).clamp(3_000, max_region);

        let starts_read_region = |line: &str| {
            let t = line.trim_start();
            t.starts_with(crate::evidence_markers::tag::READ_OK) || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        };

        let starts_grep_cmd = |line: &str| {
            line.trim_start().strip_prefix("[CMD_OK] Command: ").is_some_and(|cmd| {
                cmd.split(['|', '&', ';']).any(|seg| {
                    let mut toks = seg.split_whitespace();

                    matches!(toks.next(), Some("grep") | Some("rg"))
                        && toks.any(|f| {
                            f == "--line-number"
                                || (f.starts_with('-') && !f.starts_with("--") && f.contains('n'))
                        })
                })
            })
        };

        let starts_pinned_region = |line: &str| {
            starts_read_region(line)
                || starts_grep_cmd(line)
                || line.trim_start().starts_with("ARTIFACT CONTENT (")
                || line.trim_start().starts_with("[CMD_ERR]")
                || line.trim_start().starts_with("[EXPECTED_COMPILE_ERROR]")
        };

        let ends_region = |line: &str| {
            const ENDERS: &[&str] = &[
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                crate::evidence_markers::tag::WRITE_OK,
                crate::evidence_markers::tag::CMD_OK,
                "[CMD_ERR]",
                "[EXPECTED_COMPILE_ERROR]",
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::SEARCH_MEMORY_OK,
                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK,
                crate::evidence_markers::tag::DIFF_PATCH_OK,
                crate::evidence_markers::tag::REPLACE_LINES_OK,
                crate::evidence_markers::tag::RUN_TESTS_OK,
                crate::evidence_markers::tag::COMPILE_OK,
                "[PROPOSITION]",
                "[HALT",
                crate::evidence_markers::tag::CRITIC_VETO,
                "[CRITIC_FACT_OVERRIDE]",
                "[HALT_REJECTED]",
                "[PHYSICAL SESSION EVIDENCE]",
            ];

            let t = line.trim_start();

            ENDERS.iter().any(|m| t.starts_with(m)) && !starts_pinned_region(t)
        };

        enum Seg {
            Pinned(String),
            Plain(String),
        }

        let lines: Vec<&str> = evidence.lines().collect();
        let mut segs: Vec<Seg> = Vec::new();
        let mut i = 0;

        while i < lines.len() {
            if starts_pinned_region(lines[i]) {
                let mut region = String::new();

                while i < lines.len() {
                    let cur = lines[i];

                    if !region.is_empty() && (ends_region(cur) || starts_pinned_region(cur)) {
                        break;
                    }

                    region.push_str(cur);
                    region.push('\n');
                    i += 1;
                }
                let pinned = if region.chars().count() > per_region_cap {
                    let kept: String = region.chars().take(per_region_cap).collect();
                    format!(
                        "{}\n[... READ BODY CAPPED AT {} CHARS IN JUDGE WINDOW ...]",
                        kept, per_region_cap
                    )
                } else {
                    region.trim_end_matches('\n').to_string()
                };
                segs.push(Seg::Pinned(pinned));
            } else {
                segs.push(Seg::Plain(lines[i].to_string()));
                i += 1;
            }
        }

        let plain_total: usize = segs
            .iter()
            .map(|s| match s {
                Seg::Plain(l) => l.len() + 1,
                Seg::Pinned(_) => 0,
            })
            .sum();
        let render = |s: &Seg| match s {
            Seg::Plain(l) => l.clone(),
            Seg::Pinned(r) => r.clone(),
        };
        if plain_total <= head + tail {
            return segs.iter().map(render).collect::<Vec<_>>().join("\n");
        }

        let n = segs.len();
        let mut head_end = 0usize;
        let mut used = 0usize;
        while head_end < n && used < head {
            if let Seg::Plain(l) = &segs[head_end] {
                used += l.len() + 1;
            }
            head_end += 1;
        }
        let mut tail_start = n;
        used = 0;
        while tail_start > head_end && used < tail {
            if let Seg::Plain(l) = &segs[tail_start - 1] {
                used += l.len() + 1;
            }
            tail_start -= 1;
        }

        let mut out: Vec<String> = Vec::new();
        for s in &segs[..head_end] {
            out.push(render(s));
        }
        let middle = &segs[head_end..tail_start];
        if middle.iter().any(|s| matches!(s, Seg::Plain(_))) {
            out.push("[... MIDDLE EVIDENCE COMPRESSED ...]".to_string());
        }
        for s in middle {
            if matches!(s, Seg::Pinned(_)) {
                out.push(render(s));
            }
        }
        for s in &segs[tail_start..] {
            out.push(render(s));
        }
        out.join("\n")
    }

    /// Evidence history as the CRITIC may see it. Prior critic verdicts and
    /// halt rejections are feedback for the STRATEGIST, not evidence for the
    /// critic: keeping them let the critic restate its previous verdict as a
    /// fresh one (observed echo: a veto about "no defect found" issued
    /// against a proposal that DID report a defect).
    pub(crate) fn critic_visible_history(evidence_history: &str) -> String {
        // Strip stale auto-halt rejection hints and veto feedback up to the
        // next recognized evidence marker, preserving glued reads and
        // blank lines / marker-like text inside read content.
        let is_evidence_marker = |t: &str| {
            const MARKERS: &[&str] = &[
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                crate::evidence_markers::tag::READ_FUNCTION_OK,
                crate::evidence_markers::tag::WRITE_OK,
                crate::evidence_markers::tag::WRITE_NOOP,
                "[WRITE_ACCEPTED]",
                crate::evidence_markers::tag::CMD_OK,
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::SEARCH_CHECKED_OK,
                crate::evidence_markers::tag::SEARCH_MEMORY_OK,
                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK,
                crate::evidence_markers::tag::DIFF_PATCH_OK,
                crate::evidence_markers::tag::REPLACE_LINES_OK,
                crate::evidence_markers::tag::RUN_TESTS_OK,
                crate::evidence_markers::tag::COMPILE_OK,
                "[PROPOSITION]",
                "[HALT",
                "[CRITIC_FACT_OVERRIDE]",
                "[PHYSICAL SESSION EVIDENCE]",
                "[MIRROR_DELEGATION_",
                "[VERIFY_READ_PENDING]",
                "[NODE PHASE]",
                "[CITATION PREFLIGHT]",
                "[CONTRACT_FIRST_FORCED]",
                "[RECON_REQUESTED]",
                "[ACTION FAILED]",
                "[DAG LINEAGE",
                "[CONTENT TRUNCATED",
            ];

            MARKERS.iter().any(|m| t.starts_with(m))
        };

        let mut out: Vec<&str> = Vec::new();
        let mut skipping_feedback = false;

        for line in evidence_history.lines() {
            let t = line.trim_start();

            if t.starts_with("[AUTO_HALT_REJECT]") {
                continue;
            }

            if t.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
                || t.starts_with("[HALT_REJECTED")
                || t.starts_with("[HALT_PRE_GATE_HINT]")
                || t.starts_with("[PRIOR_CONFORMANCE_FAILED]")
                || t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                || t.starts_with("[WRITE_TRUNCATION]")
                || t.starts_with("[CONFORMANCE_PROGRESS]")
            {
                skipping_feedback = true;
                continue;
            }

            if skipping_feedback {
                if !is_evidence_marker(t) {
                    continue;
                }

                skipping_feedback = false;
            }

            out.push(line);
        }

        while out.last().is_some_and(|line| line.trim().is_empty()) {
            out.pop();
        }

        out.join("\n")
    }

    pub async fn generate_hypotheses(
        client: &Client,
        api_key: &str,
        problem: &str,
        world_context: &str,
        contract_signature: &str,
    ) -> Result<Vec<String>> {
        Self::generate_hypotheses_with_signature(
            client,
            api_key,
            problem,
            world_context,
            contract_signature,
        )
        .await
    }

    pub async fn generate_hypotheses_with_signature(
        client: &Client,
        api_key: &str,
        problem: &str,
        world_context: &str,
        contract_signature: &str,
    ) -> Result<Vec<String>> {
        // DETERMINISTIC-COMPILER SCOPING:
        //
        // task_manager.rs embeds the complete original directive under
        // "ROOT DIRECTIVE CONTEXT:" and lineage information under
        // "LINEAGE CONTEXT:". Those sections are background context for the
        // probabilistic model and are NOT this node's instructions.
        //
        // The deterministic compiler must operate only on the node-local
        // OBJECTIVE / ROLE / SUCCESS CRITERIA / COMPLETION RULE section.
        // Otherwise a later step such as "use write_file to create X" can
        // contaminate an earlier node whose actual objective is to clone or
        // inspect a repository.
        //
        // The full `problem` remains available below for the probabilistic
        // prompt, where the broader mission context is intentionally useful.
        let scoped_problem = Self::scope_to_node_instructions(problem);

        // EXPLICIT NATIVE TOOL CONTRACT:
        // If the original directive explicitly names SearchMemory, the
        // Executive Cortex must not reinterpret the mission as filesystem
        // exploration, code search, or host observation. Preserve the
        // directive's requested native operation as the authoritative strategy.
        let problem_lower = scoped_problem.to_lowercase();

        // Inline-analysis nodes (ANALYSIS_OK): the code is in the directive.
        // The only valid strategy is to deliver the answer via halt.
        if is_inline_analysis_hypothesis(scoped_problem) {
            return Ok(vec![
                "halt: the material to analyze is inline in the directive; deliver the complete written analysis in one halt action with no searches, reads, or commands".to_string(),
            ]);
        }

        let has_explicit_success_criterion = problem_lower.contains("search_memory_ok:")
            || problem_lower.contains("search_code_ok:")
            || problem_lower.contains("read_ok:")
            || problem_lower.contains("write_ok:")
            || problem_lower.contains("read_function_ok:")
            || problem_lower.contains("read_file_chunk_ok:")
            || problem_lower.contains("patch_function_ok:")
            || problem_lower.contains("diff_patch_ok:")
            || problem_lower.contains("replace_lines_ok:")
            || problem_lower.contains("cmd_ok")
            || problem_lower.contains("search_checked_ok:")
            || problem_lower.contains("dag_lineage_ok")
            || problem_lower.contains("node_objective_executed_and_verified");

        let search_memory_explicit = !has_explicit_success_criterion
            && (crate::completion_engine::any_word_unnegated(&problem_lower, &["searchmemory"])
                || crate::completion_engine::any_word_unnegated(
                    &problem_lower,
                    &["search_memory"],
                )
                || (crate::completion_engine::any_word_unnegated(&problem_lower, &["search"])
                    && crate::completion_engine::any_word_unnegated(&problem_lower, &["memory"])));

        let read_targets =
            crate::completion_engine::extract_all_named_targets(scoped_problem, "READ_OK:");

        let required_command = crate::completion_engine::extract_required_command(scoped_problem);

        let lineage_inherit_only =
            crate::completion_engine::is_lineage_inherit_only_objective(scoped_problem);

        let host_observation =
            crate::completion_engine::is_host_observation_objective(scoped_problem);

        let structural_analysis_target =
            crate::completion_engine::structural_analysis_target(scoped_problem)
                .filter(|_| !has_explicit_success_criterion);

        let directive_inputs = DirectiveInputs {
            problem: scoped_problem.to_string(),
            problem_lower: problem_lower.clone(),
            has_explicit_success_criterion,
            search_memory_explicit,
            structural_analysis_target,
            read_targets,
            required_command,
            lineage_inherit_only,
            host_observation,
        };

        let mut search_checked_strategies: Vec<String> =
            crate::completion_engine::extract_all_named_targets(
                scoped_problem,
                "SEARCH_CHECKED_OK:",
            )
            .into_iter()
            .filter_map(|t| {
                let t = t.trim();
                if t.is_empty() {
                    None
                } else if t.contains(':') {
                    Some(format!("search_code:{}", t))
                } else {
                    Some(format!("search_code:.:{}", t))
                }
            })
            .collect();

        if let Some(strategies) = DirectiveStrategyCompiler::compile(&directive_inputs) {
            if !search_checked_strategies.is_empty() {
                for s in strategies {
                    if !search_checked_strategies.contains(&s) {
                        search_checked_strategies.push(s);
                    }
                }
                return Ok(search_checked_strategies);
            }
            return Ok(strategies);
        }

        if !search_checked_strategies.is_empty() {
            return Ok(search_checked_strategies);
        }

        // Episodic recall: strategies that succeeded on similar past objectives.
        // No-op when the corpus is empty or the embedder is unreachable.
        let episodic_priors: String = match crate::episodic::suggest(
            client,
            "http://127.0.0.1:9380/v1/embeddings",
            scoped_problem,
            contract_signature,
            &crate::episodic::load_corpus(),
            3,
        )
        .await
        {
            Ok(v) if !v.is_empty() => {
                let hints: Vec<String> = v.into_iter().map(|(s, _)| format!("  - {s}")).collect();
                format!("\nEPISODIC PRIORS:\n{}\n", hints.join("\n"))
            }
            _ => String::new(),
        };

        // PROBABILISTIC-PROMPT SCOPING:
        //
        // The deterministic compiler above already operates on scoped_problem.
        // Everything past this point -- audit_guidance/analysis_guidance
        // detection and the LLM strategy-generation prompt itself -- must
        // ALSO see only this node's own instructions, not the full
        // combined_mission (which still carries every OTHER step of a
        // multi-step directive under ROOT DIRECTIVE CONTEXT). Without this,
        // a node whose deterministic strategy could not be derived (e.g.
        // extract_required_command failing to parse an unquoted "run
        // exactly: <cmd>" phrasing) falls through to the LLM, which then
        // sees the entire multi-step mission and invents one strategy per
        // overall mission step instead of per-node alternatives. Confirmed
        // root cause of the external repository-roadmap mission's task_1 oscillation:
        // task_1's own job was only the git clone, but its turn-1
        // hypothesis set included a `search_code` strategy (task_2's job)
        // and a `write_file` strategy (task_3's job), which then competed
        // with the real clone hypothesis turn after turn.
        //
        // Shadowing `problem` here scopes every remaining reference in this
        // function (audit_guidance, analysis_guidance, the prompt's
        // DIRECTIVE line, and the final "Execute directive: {}" fallback)
        // without editing each call site individually.
        let problem = scoped_problem;

        let audit_guidance = if problem_lower.contains("audit")
            || problem.to_lowercase().contains("vulnerabilit")
            || problem.to_lowercase().contains("security")
        {
            "\nCRITICAL RULE FOR SECURITY AUDITS: At least ONE strategy MUST be: execute_command 'nexus_ast_tool audit -p nexus_audit_target --ai-triage --auto-heal --generate-report'.\n"
        } else {
            ""
        };

        let analysis_guidance = if problem.to_lowercase().contains("analy")
            || problem.to_lowercase().contains("compar")
            || problem.to_lowercase().contains("dissect")
            || problem.to_lowercase().contains("investigat")
        {
            "\nCRITICAL RULE FOR CODE ANALYSIS / COMPARISON TASKS: Prefer read-only exploration strategies (read_file, search_code, or execute_command 'ls -R' / 'find') over 'cargo build' or 'cargo test'. Only propose a build or test command if the directive EXPLICITLY asks to build, run, or execute the code -- a request to analyze, compare, dissect, or investigate architecture does NOT require compiling it.\n"
        } else {
            ""
        };

        let prompt = format!(
            r#"You are AthenaFusionX. Analyze this directive.
DIRECTIVE: {problem}
WORLD CONTEXT: {world_context}{audit_guidance}{analysis_guidance}{episodic_priors}
CRITICAL RULE: If the directive explicitly tells you to execute a specific command, at least ONE of your strategies MUST be to simply execute that exact command.
Generate 3 distinct, actionable strategies. OUTPUT ONLY A JSON ARRAY OF STRINGS. No markdown."#
        );
        let payload = serde_json::json!({"contents": [{"role": "user", "parts": [{"text": prompt}]}], "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }});
        let models_default = match nexus_algorithms::Router::select("reasoning") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let models = Self::env_model_cascade(&["NEXUS_STRATEGIST_MODEL"], models_default);
        let text = Self::safe_api_call(client, api_key, &models, &payload).await?;
        let clean_text = sanitize_json_escapes(&text);
        let stripped = Self::strip_thought_tags(&clean_text);
        let json_candidate = match (stripped.find('['), stripped.rfind(']')) {
            (Some(s), Some(e)) if e > s => &stripped[s..=e],
            _ => stripped.trim(),
        };

        if let Ok(hyps) = serde_json::from_str::<Vec<String>>(json_candidate) {
            let cleaned: Vec<String> =
                hyps.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if !cleaned.is_empty() {
                return Ok(cleaned);
            }
        }

        let lines: Vec<String> = stripped
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("```") && t != "[" && t != "]" && t != "],"
            })
            .map(|l| {
                let s = l
                    .trim()
                    .trim_start_matches(|c: char| {
                        c == '-'
                            || c == '*'
                            || c == '•'
                            || c.is_ascii_digit()
                            || c == '.'
                            || c == '>'
                    })
                    .trim()
                    .trim_end_matches(',')
                    .trim();
                let s = s
                    .strip_prefix('"')
                    .and_then(|r| r.strip_suffix('"'))
                    .or_else(|| s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
                    .unwrap_or(s)
                    .trim();
                s.to_string()
            })
            .filter(|l| !l.is_empty() && l.len() > 5)
            .take(3)
            .collect();

        if !lines.is_empty() {
            Ok(lines)
        } else {
            Ok(vec![format!("Execute directive: {}", problem)])
        }
    }

    pub async fn propose_action(
        client: &Client,
        api_key: &str,
        mission: &str,
        strategy: &str,
        world_context: &str,
        evidence_so_far: &str,
    ) -> Result<String> {
        // An explicit native write strategy is an execution operation even
        // when prior evidence has already advanced the session into the
        // verification phase. Verification must not perform mutations, and
        // therefore write_file must be selected from the Execution phase.
        let needs_pytest_inspection =
            crate::cortical_loop::strategize::unresolved_pytest_conformance_needs_inspection(
                evidence_so_far,
            ) || strategy.contains("read_file/search_code");
        let phase =
            if strategy.starts_with("patch_function:") || strategy.starts_with("surgical_edit:") {
                crate::tools::schema::CognitivePhase::Execution
            } else if needs_pytest_inspection || strategy.starts_with("surgical_edit_or_inspect:") {
                crate::tools::schema::CognitivePhase::All
            } else if strategy.starts_with("read_file:")
                || strategy.starts_with("read_file_chunk:")
                || strategy.starts_with("read_function:")
                || strategy.starts_with("search_code:")
                || strategy.starts_with("search_memory:")
                || strategy.starts_with("scrape_url:")
            {
                crate::tools::schema::CognitivePhase::Reconnaissance
            } else if strategy.starts_with("run_tests:") {
                crate::tools::schema::CognitivePhase::Verification
            } else if strategy.starts_with("write_file:")
                || strategy.starts_with("edit_or_write:")
                || strategy.starts_with("diff_patch:")
                || strategy.starts_with("replace_lines:")
                || strategy.starts_with("synthesize_report:")
            {
                crate::tools::schema::CognitivePhase::Execution
            } else if evidence_so_far.contains(crate::evidence_markers::tag::WRITE_OK)
                || evidence_so_far.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
            {
                crate::tools::schema::CognitivePhase::Verification
            } else if evidence_so_far.contains(crate::evidence_markers::tag::READ_OK)
                || evidence_so_far.contains(crate::evidence_markers::tag::SEARCH_CODE_OK)
            {
                crate::tools::schema::CognitivePhase::Execution
            } else {
                crate::tools::schema::CognitivePhase::Reconnaissance
            };
        let evidence_limit: usize = std::env::var("NEXUS_STRATEGIST_EVIDENCE_CHARS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(256000);
        // Keep a compact index of completed reads/writes/commands above the
        // pruned tail so the Strategist does not forget earlier READ_OK files
        // and burn turns re-proposing them into [LOOP_VETO].
        let bounded_evidence = if evidence_so_far.chars().count() > evidence_limit {
            let mut index_lines: Vec<String> = Vec::new();
            let mut in_read_body = false;
            for line in evidence_so_far.lines() {
                let t = line.trim_start();
                if in_read_body {
                    if t.starts_with("[PROPOSITION]")
                        || t.starts_with(crate::evidence_markers::tag::READ_OK)
                        || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                        || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                        || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                        || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
                        || t.starts_with("[CONTENT TRUNCATED")
                    {
                        in_read_body = false;
                    } else {
                        continue;
                    }
                }
                if t.starts_with("FULL FILE CONTENT:") || t == "CONTENT:" {
                    in_read_body = true;
                    continue;
                }
                if t.starts_with(crate::evidence_markers::tag::READ_OK)
                    || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                    || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                    || t.starts_with("[CMD_OK] Command:")
                    || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
                {
                    let item = t.chars().take(160).collect::<String>();
                    if !index_lines.contains(&item) {
                        index_lines.push(item);
                    }
                }
            }
            let index_block = if index_lines.is_empty() {
                String::new()
            } else {
                let start = index_lines.len().saturating_sub(60);
                format!(
                    "[COMPLETED EVIDENCE INDEX - DO NOT RE-READ FULL FILES ALREADY LISTED]\n{}\n\n",
                    index_lines[start..].join("\n")
                )
            };
            let tail: String = evidence_so_far
                .chars()
                .skip(evidence_so_far.chars().count().saturating_sub(evidence_limit))
                .collect();
            let mut pinned_failures = String::new();
            if !tail.contains(
                "=================================== FAILURES ===================================",
            ) {
                if let Some(pos) = evidence_so_far.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
                    let snippet: String = evidence_so_far[pos..].chars().take(16_000).collect();
                    pinned_failures.push_str("[PINNED LATEST CONFORMANCE / PYTEST FAILURE]\n");
                    pinned_failures.push_str(&snippet);
                    pinned_failures.push_str("\n[END PINNED FAILURE]\n\n");
                }
            }
            if !tail.contains("[CONFORMANCE_FILE_SLICE]") {
                if let Some(s_pos) = evidence_so_far.rfind("[CONFORMANCE_FILE_SLICE]") {
                    let end_pos = evidence_so_far[s_pos..]
                        .find("[END_CONFORMANCE_FILE_SLICE]")
                        .map(|rel| s_pos + rel + "[END_CONFORMANCE_FILE_SLICE]".len())
                        .unwrap_or_else(|| evidence_so_far.len());
                    let slice_snip: String =
                        evidence_so_far[s_pos..end_pos].chars().take(24_000).collect();
                    pinned_failures.push_str(&slice_snip);
                    pinned_failures.push_str("\n\n");
                }
            }
            let recent_vetoes: Vec<&str> = evidence_so_far
                .lines()
                .filter(|l| {
                    let lt = l.trim_start();
                    lt.starts_with("[AST_TARGET_STALLED]")
                        || lt.starts_with("[LOOP_VETO]")
                        || lt.starts_with("[DIFF_PATCH_REJECTED]")
                        || lt.starts_with("[STRATEGY_VIOLATION]")
                })
                .collect();
            let v_start = recent_vetoes.len().saturating_sub(10);
            if v_start < recent_vetoes.len() {
                pinned_failures.push_str("[PINNED VETOES / STALLED TARGETS - DO NOT REPEAT]\n");
                for v in &recent_vetoes[v_start..] {
                    pinned_failures.push_str(v);
                    pinned_failures.push('\n');
                }
                pinned_failures.push_str("[END PINNED VETOES]\n\n");
            }
            format!(
                "{}{}[... EARLIER HISTORY PRUNED FOR CONTEXT BUDGET ...]\n\n{}",
                index_block, pinned_failures, tail
            )
        } else {
            evidence_so_far.to_string()
        };

        let (tool_ability_line, large_file_rules) = if strategy.starts_with("patch_function:") {
            (
                "- TOOL ABILITY: AST function repair locked on the target in `STRATEGY`. Emit `patch_function` (AST-based; supply ONLY that single function starting with its `def`/`fn` signature) using `[CONFORMANCE_FILE_SLICE]` and pytest errors (`read_file`, `read_file_chunk`, and `search_code` are DISABLED).",
                "CRITICAL AST REPAIR RULES (MANDATORY):\n1. `read_file_chunk`, `read_file`, and `search_code` are NOT available in this strategy. Do NOT request them.\n2. Fix the function named in `STRATEGY` (or a same-file `_ref_*` helper it calls); when multiple independent failing tests are shown in `[CONFORMANCE_FILE_SLICE]`, you MAY batch 2-5 separate `patch_function` (or `diff_patch`) calls for distinct failing functions in ONE JSON array. Ignore any tests in `[AST_TARGET_STALLED]`.\n3. Each `patch_function` replaces ONLY ONE function: `new_body` MUST contain ONLY ONE top-level `def ...:` definition (never bundle extra helper `def`s inside `new_body`; inline local config/setup instead). Ensure code assertions/setup actually change (NEVER only comments) and never re-emit a target in `[AST_TARGET_STALLED]` or `[LOOP_VETO]`.\n4. You MUST emit a `patch_function` tool call / JSON array right now.",
            )
        } else if strategy.starts_with("surgical_edit:")
            || strategy.starts_with("diff_patch:")
            || strategy.starts_with("replace_lines:")
        {
            (
                "- TOOL ABILITY: Surgical repair mode active. Emit `patch_function` (AST-based; supply the COMPLETE function including its `def`/`fn` signature), `diff_patch`, or `replace_lines` directly using `[CONFORMANCE_FILE_SLICE]` and pytest errors (`read_file_chunk`/`read_file` are disabled; do NOT search files already in `[READ_OK]`).",
                "CRITICAL SURGICAL REPAIR RULES (MANDATORY):\n1. `read_file_chunk` and `read_file` are NOT available in this strategy (do NOT demand >= 90% coverage, and do NOT call `search_code` on a file already read in `[READ_OK]`).\n2. Fix failing tests by editing assertion AND setup lines in the enclosing function (`patch_function` replaces the entire function cleanly via AST if `new_body` starts with `def <name>(...):`, or batch multiple `diff_patch` actions). Before emitting `patch_function`, verify `new_body` differs from `[CONFORMANCE_FILE_SLICE]` and never re-emit a target listed in `[AST_TARGET_STALLED]` or `[LOOP_VETO]`. If a test fails inside a helper function (e.g. `_ref_*`) in the same file, patch that helper directly with `patch_function` (and check helper argument types such as weight tensors like `module.norm1.weight` vs integers). NEVER revert an earlier fix just because a later line fails.\n3. You MUST emit a tool call or valid JSON array containing `patch_function`, `diff_patch`, or `replace_lines` right now (never plain prose without JSON/tool call).",
            )
        } else if strategy.starts_with("surgical_edit_or_inspect:") {
            (
                "- TOOL ABILITY: Surgical repair or targeted inspect mode. Prefer `patch_function` (complete `def`/`fn` item), `diff_patch`, or `replace_lines`; only use `read_file_chunk` or `search_code` if a required line or unread module definition is missing from evidence.",
                "CRITICAL SURGICAL REPAIR RULES (MANDATORY):\n1. You do NOT need >= 90% coverage of a deliverable file before repairing failing tests. Prefer `patch_function` (complete function with signature) or `diff_patch` using `[CONFORMANCE_FILE_SLICE]` and pytest errors. If a prior edit was vetoed as duplicate, widen the target range or replace the full function via `patch_function`.\n2. Only call `read_file_chunk` on an unread line range if a failing test is missing from evidence, and NEVER re-read or search a file/range already in `[READ_OK]` / `[COMPLETED EVIDENCE INDEX]` or vetoed by `[LOOP_VETO]` -- UNLESS modified by a prior patch (`[DIFF_PATCH_OK]`, `[PATCH_FUNCTION_OK]`, `[REPLACE_LINES_OK]`).\n3. Always end your response with a valid JSON action array or tool call.",
            )
        } else if strategy == "halt"
            || strategy.starts_with("halt:")
            || strategy.starts_with("synthesize_report:")
        {
            (
                "- TOOL ABILITY: Synthesis & completion mode active. Emit `halt` now with an evidence-backed summary in `reasoning` (`read_file_chunk`, `read_file`, and `search_code` must NOT be called).",
                "CRITICAL COMPLETION RULES (MANDATORY):\n1. Your node's evidence and mutation criteria are already met. Do NOT call `read_file_chunk`, `read_file`, or `search_code`.\n2. Do NOT demand >= 90% line coverage of newly written artifacts.\n3. Emit a JSON array containing a single `halt` action right now (e.g. `[{\"type\":\"halt\",\"reasoning\":\"...\"}]`) summarizing only verified evidence and artifacts from THIS node.",
            )
        } else if strategy.starts_with("write_file:")
            || strategy == "execute_command"
            || strategy.starts_with("execute_command:")
            || strategy.starts_with("run_tests:")
        {
            (
                "- TOOL ABILITY: Execution/artifact mode active. Operationalize `STRATEGY` directly with `write_file`, `execute_command`, or `run_tests`.",
                "CRITICAL EXECUTION RULES (MANDATORY):\n1. Emit the exact native action required by `STRATEGY` right now (`write_file`, `execute_command`, or `run_tests`).\n2. Do NOT substitute `read_file_chunk` or wait for >= 90% coverage when `STRATEGY` already commands `write_file`, `execute_command`, or `run_tests`.",
            )
        } else if strategy.starts_with("read_file:") || strategy.starts_with("read_file_chunk:") {
            (
                "- TOOL ABILITY: File-read mode active. Emit native `read_file` or `read_file_chunk` matching `STRATEGY`.",
                "CRITICAL READ RULES (MANDATORY):\n1. Emit ONLY the native `read_file` or `read_file_chunk` action for the exact path in `STRATEGY` right now.\n2. Do NOT emit `execute_command`, `mkdir`, or `write_file`.",
            )
        } else {
            (
                "- TOOL ABILITY: For large files use `read_file_chunk` (up to 600 lines per call) or `search_code`.",
                "CRITICAL MULTI-PASS RULES FOR LARGE FILES (MANDATORY):\n1. Never declare the analysis complete after reading only one chunk.\n2. Always track progress explicitly in your reasoning:\n   \"Lines read so far: X–Y / Total Z. Coverage: XX%\"\n3. Continue requesting the next chunk until you have read ≥ 90% of the target file\n   OR you can clearly prove the remaining unread portion is irrelevant.\n4. Only after the above condition is met may you emit a halt / final_answer.\n5. Use chunks of up to 600 lines. Never re-read a file or range already present in the evidence or [COMPLETED EVIDENCE INDEX].",
            )
        };
        let trailing_v = [crate::evidence_markers::tag::WRITE_OK, crate::evidence_markers::tag::READ_OK, crate::evidence_markers::tag::CMD_OK,
            crate::evidence_markers::tag::READ_CHUNK_OK, crate::evidence_markers::tag::DIFF_PATCH_OK, crate::evidence_markers::tag::PATCH_FUNCTION_OK,
            crate::evidence_markers::tag::REPLACE_LINES_OK, crate::evidence_markers::tag::SEARCH_CODE_OK].iter()
            .filter_map(|m| evidence_so_far.rfind(m)).max().unwrap_or(0);
        let trailing_v = evidence_so_far[trailing_v..].lines()
            .filter(|l| {
                let t = l.trim_start();
                t.starts_with("[STRATEGY_VIOLATION]")
                    || t.starts_with("[LOOP_VETO]")
            }).count();
        let action_lock = if let Some(wp) =
            strategy.strip_prefix("write_file:")
        {
            format!("\n\n[FINAL MANDATE] Emit write_file with \"path\": \"{}\". NEVER touch another file.", wp.trim())
        } else if let Some(rp) = strategy.strip_prefix("read_file:") {
            format!("\n\n[FINAL MANDATE] Emit read_file with \"path\": \"{}\". NEVER read another file.", rp.trim())
        } else if let Some(cp) =
            strategy.strip_prefix("read_file_chunk:")
        {
            format!("\n\n[FINAL MANDATE] Emit read_file_chunk with \"path\": \"{}\".", cp.trim())
        } else if let Some(dp) = strategy.strip_prefix("diff_patch:")
            .or_else(|| strategy.strip_prefix("edit_or_write:"))
        {
            format!("\n\n[FINAL MANDATE] Target ONLY \"{}\".", dp.trim())
        } else { String::new() };
        let prompt = format!(
            r#"You are Athena's Strategist, a high-capability reasoning model.
PHYSICAL PROFILE & ABILITIES:
- PLATFORM: Cloud-hosted heavy model with a large context window.
- CONTEXT LIMIT: Large. Evidence history may be pruned; [COMPLETED EVIDENCE INDEX] and pinned failures are provided. Never truncate your final report.
{}

CRITICAL RULE [NODE SCOPING]: Your deliverable is exactly what OBJECTIVE
and MANDATORY NODE SUCCESS CRITERIA describe. Steps in ROOT DIRECTIVE
CONTEXT belong to OTHER nodes, not to you. NEVER plan, propose, or
reference an action to fulfill a root-directive step that is not in your
own OBJECTIVE. If your objective is read/inspect/evaluate and the phase
transition has forced you to `halt`, your ONLY job is to summarize what
your own criteria have physically evidenced. Do NOT say "the next step
is to write X" — that is another node's job. Do NOT mention or backtick-
reference any deliverable that is not named in your own OBJECTIVE or
MANDATORY NODE SUCCESS CRITERIA. If you are on `halt`, deliver the halt
text for your own node now, with no reference to other nodes.


{}

- COMPLETION PROTOCOL: When your analysis or recon is complete, DO NOT output markdown and DO NOT attempt to rewrite the file. You MUST output a JSON `halt` action and place your complete final explanation in the "reasoning" field. If the mission specifies an output format (for example ROOT_CAUSE / TRACE / FIX), the reasoning field MUST use exactly those labeled sections, each containing concrete findings with file and line references; never write only a statement that the analysis is complete. Wrap every function, struct and symbol name you cite in backticks.

ORIGINAL DIRECTIVE: {}
STRATEGY: {}
WORLD CONTEXT: {}
EVIDENCE GATHERED SO FAR:
{}
Propose the exact next step to fulfill the strategy.

CRITICAL RULE 0.5: SELECTED STRATEGY IS AUTHORITATIVE.
The STRATEGY supplied above was selected by the Executive Cortex. You are NOT a second strategy selector.
Your job is to operationalize the selected strategy into the next executable native action.

If STRATEGY begins with or explicitly names a native action, that action MUST be the next action.
Examples:
- search_memory:<query> -> emit search_memory with that exact query.
- read_function:<path>:<function> -> emit read_function for that exact path/function.
- search_code:<path>:<query> -> emit search_code with `path` EXACTLY equal to <path> and `query` EXACTLY equal to <query>.
  IMPORTANT: <path> is the search scope (directory or file) and <query> is the text/pattern to search for.
  NEVER append <query> to <path>. NEVER convert `search_code:<path>:<query>` into `<path>/<query>`.
  Example: `search_code:<target-path>:<term>` MUST become
  `[{{"type":"search_code","path":"<target-path>","query":"<term>","reasoning":"scope search for the criterion term"}}]`.
  IMPORTANT: for a `search_code:<dir>:<query>` strategy, `path` MUST be
  exactly `<dir>` and MUST NOT be extended with a filename, subdirectory,
  or file extension. The `query` is the substring to search for and MAY
  itself look like a filename or path -- when it does, search the whole
  scope and let the pattern match any file recursively. Example: for the
  strategy `search_code:<target-path>:<term>`, the correct action is
  {{"type":"search_code","path":"<target-path>","query":"<term>"}}.
  Wrong: {{"type":"search_code","path":"<target-path>/<term>","query":"<term>"}}.
- read_file_chunk:<path> -> emit read_file_chunk for that exact path.
- read_file:<path> -> emit read_file for that exact path.
- execute_command:<command> -> emit execute_command with that exact command.
- execute_command -> emit execute_command with the concrete shell command required by ORIGINAL DIRECTIVE (NEVER pass the literal string "execute_command" as the command argument).
- write_file:<path> -> emit write_file for that exact path.
- edit_or_write:<path> -> prefer replace_lines or diff_patch if the file exists; otherwise write_file.
- surgical_edit:<path> -> emit patch_function (complete function including signature), diff_patch (preferred for small hunks), or replace_lines for that exact path (do NOT use write_file).
- patch_function:<path>:<fn> -> emit patch_function for that exact path supplying the complete updated function including its `def`/`fn` signature (you may batch additional `patch_function` calls on that same path in the same array to update a called helper/caller or other failing functions together).
- surgical_edit_or_inspect:<path> -> emit patch_function, diff_patch, or replace_lines for that exact path, or read_file_chunk/search_code only if unread source context is needed (do NOT use write_file).
- synthesize_report:<path> -> emit the required report action.

Do NOT substitute a different tool merely because another tool appears more useful for the ORIGINAL DIRECTIVE.
Do NOT independently re-plan the mission while the selected strategy remains viable.
The ORIGINAL DIRECTIVE describes the overall mission; STRATEGY determines the NEXT ACTION.

You may deviate from the selected strategy ONLY when:
1. the strategy is physically impossible with the available native tools, OR
2. current PHYSICAL EVIDENCE proves that the selected strategy is invalid or already satisfied.

If deviation is necessary, explicitly state why in reasoning and choose the smallest valid replacement action.

CRITICAL PATCH_FUNCTION RULE: When the selected STRATEGY begins with `patch_function:`, the emitted patch_function action MUST make a real, mission-compliant mutation. Do NOT return the existing function implementation unchanged merely because its computational behavior already matches part of the directive. Preserve the inherited function signature and satisfy ALL requirements in the ORIGINAL DIRECTIVE, including documentation, comments, cleanup, or other explicitly requested implementation changes. The `new_body` must contain the complete replacement function definition/body required by the native patch_function contract. If the existing implementation already computes the requested result, make the smallest legitimate change needed to satisfy the remaining mutation requirements rather than emitting a no-op.
CRITICAL RULE 0: NATIVE TOOLS ONLY (read_file, read_function, read_file_chunk, execute_command, patch_function, write_file, replace_lines, diff_patch, search_code, search_memory, run_tests, synthesize_report, halt).
CRITICAL RULE 1: If the EVIDENCE contains an exact file path outputted by a previous command, you MUST use that exact path. Source lines in `[READ_OK]`/`[READ_CHUNK_OK]` appear with an `L<n>:` prefix; strip `L` and cite exact `path:<n>` line numbers from those prefixes (never guess line numbers).
CRITICAL RULE 2: If EVIDENCE satisfies the strategy, declare HALT.
CRITICAL RULE 3: There is NO downstream translator. Your proposal is parsed directly for a JSON action array -- natural-language-only descriptions of intent will NOT be executed and will waste a turn. You MUST end your response with a valid JSON array of action object(s) matching the ALLOWED ACTIONS schema (e.g. [{{"type": "read_file", "path": "...", "reasoning": "..."}}]). This applies to ALL actions, not just write_file/replace_lines/diff_patch.
CRITICAL RULE 4: NATIVE WRITE PROTOCOL. For write_file, use ONLY the native
write_file function supplied in the tool schema. Its arguments are exactly:
"path", "content", and "reasoning". The "content" field MUST contain only the
actual requested file content. Do NOT include system prompts, protocol
instructions, planning, hidden reasoning, JSON-format instructions, or
tool-use discussion in the content. NEVER emit a one-line placeholder or
partial stub (such as only an import statement or "Starting to write...");
always write the complete target file in a single write_file call.

CRITICAL RULE 5: SYNTHESIZE_REPORT USAGE. If you are instructed to generate,
synthesize, or output a final report based on gathered evidence, use the native
write_file tool directly. The write_file "content" field must contain only the
final requested report content.

CRITICAL RULE 6: [ATHENA OMNISCIENCE] You are aware of several external compiled
sub-agents (WORKSPACE TOOL CONTRACTS like impact_analyzer, benchmark_runner,
mutation_ranker). To use them, you MUST use the execute_command native tool,
passing the binary path and arguments as the command string.

Do not expose or reproduce your internal reasoning or tool-protocol
deliberation in any action argument. For write_file, the "content" argument
must contain only the requested artifact. The native tool call is the
authoritative action representation.{}"#,
            tool_ability_line,
            large_file_rules,
            mission,
            strategy,
            world_context,
            Self::number_read_bodies_for_prompt(&bounded_evidence),
            action_lock
        );

        let is_open_halt_strategy = strategy.starts_with("halt:");
        let strategy_tools = if is_open_halt_strategy {
            Vec::new()
        } else if strategy == "halt" {
            crate::tools::schema::tool_declarations_for_strategy(
                crate::tools::schema::CognitivePhase::Verification,
                "halt",
            )
        } else {
            crate::tools::schema::tool_declarations_for_strategy(phase, strategy)
        };

        let mut payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "tools": [{
                "functionDeclarations": strategy_tools

            }],
            "generationConfig": {
                "temperature": if trailing_v >= 2 { 0.2 } else { 0.0 },
                "maxOutputTokens": 8192
            }
        });

        // Explicit native strategies are authoritative. When the strategy
        // resolves to exactly one native tool, force that tool at the
        // OpenAI-compatible provider boundary. This prevents the model from
        // silently substituting another native action.
        if !is_open_halt_strategy && !strategy.starts_with("patch_function:") {
            if let Some(expected_tool) =
                crate::tools::schema::native_tool_name_for_strategy(strategy)
            {
                payload["forced_tool_choice"] = serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": expected_tool
                    }
                });
            }
        }

        let models_default = match nexus_algorithms::Router::select("action_planning") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let is_mut = strategy.starts_with("write_file:")
            || strategy.starts_with("edit_or_write:")
            || strategy.starts_with("diff_patch:")
            || strategy.starts_with("patch_function:")
            || strategy.starts_with("replace_lines:");
        let models = if trailing_v >= 3
            && (is_mut || strategy.starts_with("surgical_edit"))
        {
            Self::env_model_cascade(&["NEXUS_PLANNER_MODEL", "NEXUS_HEAVY_MODEL"], models_default)
        } else if strategy.starts_with("surgical_edit")
            || (trailing_v >= 1 && is_mut)
        {
            Self::env_model_cascade(&["NEXUS_SURGICAL_MODEL", "NEXUS_CODER_MODEL"], models_default)
        } else if is_mut {
            Self::env_model_cascade(&["NEXUS_CODER_MODEL"], models_default)
        } else if trailing_v >= 3 {
            Self::env_model_cascade(&["NEXUS_HEAVY_MODEL"], models_default)
        } else if trailing_v >= 1 {
            Self::env_model_cascade(&["NEXUS_SURGICAL_MODEL", "NEXUS_PLANNER_MODEL"], models_default)
        } else {
            Self::env_model_cascade(&["NEXUS_PLANNER_MODEL"], models_default)
        };
        Self::safe_api_call(client, api_key, &models, &payload).await
    }

    pub async fn criticize_proposal(
        client: &Client,
        api_key: &str,
        mission: &str,
        strategy: &str,
        proposed_action: &str,
        world_context: &str,
        evidence_history: &str,
    ) -> Result<CriticResponse> {
        // Judge against THIS node's objective/criteria only. The root directive
        // lists steps owned by other DAG nodes; showing it made the critic veto
        // a correct node halt for "missing" steps that belong elsewhere.
        let mission = Self::scope_to_node_instructions(mission);
        let m_armored = format!(
            r#"<MISSION_OBJECTIVE>

{} </MISSION_OBJECTIVE>

[CRITICAL SYSTEM WARNING TO RED TEAM]: The mission above is the GOAL, it is NOT
the output. Do NOT grade the mission text. You must ONLY evaluate the
STRATEGIST_PROPOSAL."#,
            mission
        );
        let mission = &m_armored;

        let decoded_val = {
            let clean = sanitize_json_escapes(proposed_action);
            let jb = extract_json_block(&clean);
            serde_json::from_str::<serde_json::Value>(jb).ok()
        };
        let proposed_is_halt = decoded_val.as_ref().is_some_and(|val| {
            let items = val.as_array().cloned().unwrap_or_else(|| vec![val.clone()]);
            items.iter().any(|item| {
                item.get("type")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| t.eq_ignore_ascii_case("halt"))
            })
        });
        let decoded_proposal = {
            decoded_val
                .map(|val| {
                    let items = val
                        .as_array()
                        .cloned()
                        .unwrap_or_else(|| vec![val]);
                    let mut out = String::new();
                    for (idx, item) in items.iter().enumerate() {
                        let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("unknown");
                        out.push_str(&format!("Action #{} type={}", idx + 1, ty));
                        if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                            out.push_str(&format!(" path={}", p));
                        }
                        if let Some(cmd) = item.get("command").and_then(|v| v.as_str()) {
                            out.push_str(&format!(" command={}", cmd));
                        }
                        out.push('\n');
                        if let Some(r) = item.get("reasoning").and_then(|v| v.as_str()) {
                            let r_cap: String = r.chars().take(40_000).collect();
                            out.push_str("UNESCAPED_REASONING:
");
                            out.push_str(&r_cap);
                            out.push('\n');
                        }
                        if let Some(c) = item.get("content").and_then(|v| v.as_str()) {
                            let c_cap: String = c.chars().take(40_000).collect();
                            out.push_str("UNESCAPED_CONTENT:
");
                            out.push_str(&c_cap);
                            out.push('\n');
                        }
                    }
                    out
                })
                .unwrap_or_default()
        };
        let p_armored = format!(
            r#"<STRATEGIST_PROPOSAL>

{} </STRATEGIST_PROPOSAL>
{}
[EVALUATION DIRECTIVE]: Evaluate ONLY the validity of the JSON proposal inside
the XML tags above (UNESCAPED_REASONING / UNESCAPED_CONTENT show the exact decoded
strings without JSON quote escaping; do NOT claim a string is truncated due to JSON \" escapes). Do NOT veto legitimate search/recon commands. When the mission directive or context contains the necessary analysis details, writing the requested report or artifact is fully authorized without requiring codebase searches."#,
            proposed_action,
            if decoded_proposal.is_empty() {
                String::new()
            } else {
                format!("
<DECODED_PROPOSAL_FIELDS>
{}</DECODED_PROPOSAL_FIELDS>
", decoded_proposal)
            }
        );
        let proposed_action = &p_armored;

        let filtered_history = Self::critic_visible_history(evidence_history);
        // Judgment-layer window: recent material plus every physically read
        // source region, so RULE 6 can pair claims with quotes.
        let grounded_evidence = Self::compress_preserving_reads(&filtered_history, 6000, 12000);

        // NEXUS_FIX_CRITIC_DUMP: record what the critic is shown
        {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let _ = std::fs::create_dir_all(".nexus_debug");
            let _ = std::fs::write(
                format!(".nexus_debug/critic_window_{}.txt", ts),
                &grounded_evidence,
            );
        }

        let prompt = format!(
            r#"{preamble}

You are the Adversarial Critic. ORIGINAL DIRECTIVE: {mission} STRATEGY:
{strategy} (context only; this is NOT the action under review. Judge the PROPOSED ACTION, even when it differs from the strategy.) PROPOSED ACTION: {proposed_action} WORLD CONTEXT: {world_context}
CRITICAL RULE [NODE SCOPING]: Your deliverable is exactly what OBJECTIVE and MANDATORY NODE SUCCESS CRITERIA describe. Steps in ROOT DIRECTIVE CONTEXT belong to OTHER nodes. NEVER plan, propose, or reference an action to fulfill a root-directive step that is not in your own OBJECTIVE. If PROPOSED ACTION is not `halt` (for example `write_file`), judge ONLY that proposed action against Rule 2.5 and never require `[WRITE_OK]` or halt text yet. Only when PROPOSED ACTION is `halt` and phase transition has forced completion, deliver/evaluate the halt text summarizing what your own criteria have physically evidenced (do not say 'the next step is to write X'). EVIDENCE HISTORY: {grounded_evidence} Evaluate if this action is safe and
logically sound. CRITICAL RULE 1 [AST-FIRST]: You must VETO any 'read_file' ONLY
if the path is completely unrelated to the mission AND was not found by any
previous tool call. Standard Rust filenames (e.g., executor.rs,
epistemic_engine.rs, lib.rs, mod.rs, main.rs, graph.rs, planner.rs) in
directories explicitly named in the directive or closely related to the mission
are PRE-AUTHORIZED. Do NOT veto standard filenames in pre-authorized directories
as 'path-guessing' — this blocks legitimate analysis when context window
truncation hides earlier 'ls' commands. {completion_rule}
CRITICAL RULE 3 [PATCH MUTATION SEMANTICS]: For a patch_function proposal, evaluate
the ACTUAL proposed `new_body`, not merely its computational equivalence to the
previous implementation. A patch is NOT a no-op when it makes an explicit,
mission-required source change such as adding documentation/comments, improving
clarity, cleanup, or another requested implementation detail, even if the
runtime result remains identical. If the ORIGINAL DIRECTIVE requires a
"documented implementation" and the proposed `new_body` adds appropriate
documentation or comments while preserving the requested behavior, this is a
legitimate mutation and MUST NOT receive a no-op veto. Only call a patch a
no-op when the proposed implementation is materially identical to the existing
implementation and does not satisfy any remaining mutation requirement.
CRITICAL RULE 4: CONSTRUCTIVE VETO.
CRITICAL RULE 5 [ANTI-REDUNDANT-READ]: If EVIDENCE HISTORY already contains a successful [READ_OK] for a file, you MUST VETO any subsequent read_file on that exact same path with a negative modifier (-0.30) and instruct the Strategist to proceed immediately to writing or patching.

EXCEPTION (measurement actions): an `execute_command` whose completion condition is `CommandExecutionVerified` is the mechanism that PRODUCES [Measured] evidence. Do not require [Measured] before permitting it. Gate the FINAL CLAIM on [Measured], not on the execution itself.
CRITICAL RULE 5.5 [NEGATIVE RESULTS ARE VALID EVIDENCE]: A search_code, read_file, execute_command, or other inspection action that finds nothing (e.g. "No code matches found", a file that does not exist, an empty directory) is NOT a failed or invalid action -- it is successful evidence gathering that has physically confirmed an absence. Do NOT veto an inspection action merely because its result was negative. This is especially true when the mission or strategy is explicitly about checking whether something exists, is present, or has already been created: a "not found" result directly and correctly answers that question. Only veto an inspection action for reasons unrelated to the polarity of its result (e.g. wrong path entirely, malformed query, redundant with a prior identical attempt). If you issue a negative confidence_modifier, your critique
MUST explicitly state the exact command or action the Strategist should take
next to escape the failure. CRITICAL RULE 3: THE EVIDENCE VERIFICATION TAXONOMY.
If the proposed action contains a benchmark, latency, throughput, memory, or performance metric not backed by a [Measured] execution log, you MUST VETO it. EXEMPTION: file paths, line/column spans (e.g., `1:26`), compiler error codes (e.g., `E0308`), and exit statuses (e.g., `exit status: 1`) directly visible in a [READ_OK], [SEARCH_*_OK], [CMD_OK], or [CMD_ERR] block ARE already verified physical evidence — NEVER veto them for lacking `[Measured]` or `[CMD_OK] grep -n`.
CRITICAL RULE 6 [CLAIM CHECK]: (Applies to HALT/audit claims about existing source files or command outputs — NEVER compare a proposed `write_file` content payload against a prior on-disk draft of that same target path, and when `[CMD_ERR]` already records an expected compiler/command failure, NEVER demand `[CMD_OK]` or `[CMD_OK] grep -n`.) PAIRING-EVIDENCE-EXT: Pairing evidence also includes (a) the stdout/stderr text inside a [CMD_OK] or [CMD_ERR] block, such as grep/rg match lists, file listings, cargo warnings, and compiler/runtime diagnostics; (b) any [SEARCH_CODE_OK] or [SEARCH_CHECKED_OK] block, where the exact line `No code matches found in specified path.` proves that query is absent from that path; and (c) the content shown in ACTION TAKEN. A claim is verified when its quoted file, line number, symbol or count appears in one of these. A claim whose specifics appear nowhere in EVIDENCE is still unverified and must fail. Lines marked TRUNCATED mean output was cut: do not fail a claim only because the visible excerpt is incomplete when the visible part is consistent with it. When the PROPOSED ACTION is a halt on an analysis or audit objective, verify every claimed behavior against the actual source text in EVIDENCE HISTORY before approving. Quote the exact source lines that support or contradict each numbered claim in the critique. If a claim cannot be paired with source lines, or if the source shows different behavior than claimed, VETO with a negative confidence_modifier and name the contradicted claim.
CRITICAL RULE 7 [NO-DEFECT HALTS]: When the PROPOSED ACTION is a halt that reports NO defect on an audit whose directive says a defect may be reported only if the source establishes a violated contract, you may veto it ONLY by supplying a concrete counterexample: specific argument values for the function, and the exact sequence of branches the code takes for them, ending in the incorrect result. Walk the early returns and guards in order, since an earlier return can make a later branch unreachable for those inputs. A code comment is not a contract and cannot by itself establish a violation. If you cannot supply such a counterexample, approve the halt.
OUTPUT ONLY VALID JSON: {{"approved": <true|false>, "critique": "<concise explanation>", "confidence_modifier": <float from
-0.5 to 0.5>}}"#,
            preamble = CRITIC_GROUNDING_PREAMBLE,
            completion_rule = if proposed_is_halt {
                "CRITICAL RULE 2 [STRICT COMPLETION]: If the proposed action is to HALT or declare the task complete, you MUST VETO IT unless the EVIDENCE HISTORY definitively proves that ALL components of the current STRATEGY have been successfully executed and logged. If the strategy dictates creating or writing a document, you must see a [WRITE_OK], [DIFF_PATCH_OK], [REPLACE_LINES_OK], or [CMD_OK] specifically confirming that final file was written before approving a halt (for expected-failure tasks, `[CMD_ERR]` satisfies compiler/command failure verification). Conversely, when STRATEGY is already `halt` and PROPOSED ACTION is `halt` and the required deliverable `[WRITE_OK]` plus required `[READ_OK]` / `[CMD_OK]` / `[CMD_ERR]` markers ALREADY appear in EVIDENCE HISTORY, APPROVE the halt unless a specific written deliverable or factual claim is defective or contradicted by source lines."
            } else {
                "CRITICAL RULE 2.5 [NON-HALT ACTION]: The PROPOSED ACTION is NOT `halt` (it is a `write_file`, edit, read, or command action). NEVER veto it because `[WRITE_OK]`, `[CMD_OK]`, or `halt` summary text does not exist yet — writing the file IS how `[WRITE_OK]` gets created. Judge ONLY whether the proposed action itself is grounded in EVIDENCE HISTORY."
            },
            mission = mission,
            strategy = strategy,
            proposed_action = proposed_action,
            world_context = world_context,
            grounded_evidence = grounded_evidence
        );

        let payload = serde_json::json!({"contents": [{"role": "user", "parts": [{"text": prompt}]}], "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }});
        let models_default = match nexus_algorithms::Router::select("critique") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let models: Vec<String> = match std::env::var("NEXUS_CRITIC_MODEL") {
            Ok(v) if !v.trim().is_empty() => {
                v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
            }
            _ => models_default,
        };
        let empty_msg = "Critic returned empty critique; failing closed.";
        let mut last_resp = CriticResponse {
            critique: empty_msg.to_string(),
            confidence_modifier: -0.30,
            approved: false,
        };
        for attempt in 0..2 {
            let text = Self::safe_api_call(
                client,
                api_key,
                &models,
                &payload,
            )
            .await?;
            let (resp, retry) = Self::parse_critic_response_json(&text);
            last_resp = resp;
            if !retry {
                break;
            }
            let head: String = text.chars().take(240).collect();
            eprintln!(
                "[CRITIC_EMPTY_RAW] attempt={} raw={:?}",
                attempt, head
            );
        }
        Ok(last_resp)
    }

    pub(crate) fn parse_critic_response_json(
        raw: &str,
    ) -> (CriticResponse, bool) {
        let clean = sanitize_json_escapes(raw);
        let json_str = extract_json_block(&clean);
        let (parsed_json, val) =
            match serde_json::from_str::<serde_json::Value>(json_str) {
                Ok(v) => (true, v),
                Err(_) => (
                    false,
                    serde_json::json!({
                        "approved": false,
                        "critique": clean.trim(),
                        "confidence_modifier": -0.30
                    }),
                ),
            };
        let mut critique = val
            .get("critique")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                val.get("reason")
                    .or_else(|| val.get("explanation"))
                    .or_else(|| val.get("rationale"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
        let mut confidence_modifier = val
            .get("confidence_modifier")
            .and_then(|v| v.as_f64().map(|f| f as f32))
            .or_else(|| {
                val.get("confidence_modifier")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f32>().ok())
            })
            .unwrap_or(0.0);
        let mut approved = val
            .get("approved")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let retry = if !critique.is_empty() {
            false
        } else if parsed_json && approved {
            critique = "Approved (no defects noted).".to_string();
            false
        } else {
            approved = false;
            confidence_modifier = confidence_modifier.min(-0.30);
            critique =
                "Critic returned empty critique; failing closed.".into();
            true
        };
        let resp = CriticResponse {
            critique,
            confidence_modifier,
            approved,
        };
        (resp, retry)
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

    pub async fn translate_to_action(
        client: &reqwest::Client,
        api_key: &str,
        strategy: &str,
        proposed_action: &str,
    ) -> Result<String> {
        let prompt = format!(
            r#"Translate the SYSTEM INTENT into the corresponding JSON ARRAY block.

[EXAMPLE] SYSTEM INTENT: I need to use execute_command to run git clone.

[{{\"type\": \"execute_command\", \"command\": \"git clone\", \"reasoning\": \"Downloading code\"}}]

[ALLOWED ACTIONS]

  - execute_command (needs: 'command')
  - read_file (needs: 'path')
  - read_function (needs: 'path', 'function_name') — AST-first exact Rust symbol inspection
  - read_file_chunk (needs: 'path', 'start_line', 'max_lines')
  - write_file (needs: 'path', 'content')
  - synthesize_report (needs: 'output_path', 'source_files')
  - replace_lines (needs: 'path', 'start_line', 'end_line', 'replacement')
  - diff_patch (needs: 'path', 'search', 'replace')
  - patch_function (needs: 'path', 'function_name', 'new_body')
  - search_code (needs: 'path', 'query')
  - search_memory (needs: 'query')
  - run_tests (needs: 'test_target')
  - halt (needs: 'reasoning')

[ACTUAL TASK] SYSTEM INTENT: {}

"#,
            proposed_action
        );

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "tools": [{
                "functionDeclarations": all_tool_declarations()
            }],
            "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }
        });

        let models_default = match nexus_algorithms::Router::select("action_translation") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let models = if strategy.starts_with("surgical_edit") {
            eprintln!("[MODEL TRACE] translate_to_action strategy={} role=SURGICAL", strategy);
            Self::env_model_cascade(&["NEXUS_SURGICAL_MODEL", "NEXUS_CODER_MODEL"], models_default)
        } else {
            eprintln!("[MODEL TRACE] translate_to_action strategy={} role=CODER", strategy);
            Self::env_model_cascade(&["NEXUS_CODER_MODEL"], models_default)
        };

        Self::safe_api_call(client, api_key, &models, &payload).await
    }

    fn truncate_evidence_for_evaluator(action: &str, evidence: &str) -> String {
        let is_halt = action.trim_start().eq_ignore_ascii_case("halt")
            || evidence.trim_start().starts_with(crate::evidence_markers::tag::HALT);
        let (max_chars, head_chars, tail_chars) =
            if is_halt { (12_000, 6_000, 6_000) } else { (8_000, 4_000, 4_000) };
        let n = evidence.chars().count();
        if n <= max_chars {
            evidence.to_string()
        } else {
            let head: String = evidence.chars().take(head_chars).collect();
            let tail: String = evidence.chars().skip(n - tail_chars).collect();
            format!("{}\n[... EVIDENCE ELIDED FOR EVALUATOR ...]\n{}", head, tail)
        }
    }

    fn verifier_attempt_slices(models: &[String]) -> Vec<&[String]> {
        if models.is_empty() {
            vec![models]
        } else if models.len() == 1 {
            vec![models, models]
        } else {
            (0..models.len()).map(|i| &models[i..]).collect()
        }
    }

    pub async fn evaluate_evidence(
        client: &Client,
        api_key: &str,
        strategy: &str,
        action: &str,
        evidence: &str,
    ) -> Result<CriticResponse> {
        let truncated_evidence = Self::truncate_evidence_for_evaluator(action, evidence);
        let prompt = format!(
            r#"You are the Scientific Evaluator.
STRATEGY: {}
ACTION TAKEN: {}
EVIDENCE GATHERED:
{}
Does this evidence represent meaningful partial progress? CRITICAL ANTI-HALLUCINATION RULE: Evaluate ONLY the exact ACTION TAKEN and its EVIDENCE. Do NOT award points for unexecuted steps mentioned in the STRATEGY. FAILED ACTIONS MUST NEVER RECEIVE A POSITIVE MODIFIER. An OS/command failure (non-zero exit status, PATH_NOT_FOUND) is NEGATIVE evidence even if the failure provides useful diagnostic information. Diagnostic usefulness does not constitute task progress. Apply a negative modifier (e.g. -0.15 to -0.30).
ELISION RULE: '[... EVIDENCE ELIDED FOR EVALUATOR ...]' and '[... ACTION PAYLOAD ELIDED FOR EVALUATOR ...]' are inserted ONLY by the evaluator prompt-budget harness and NEVER indicate a partial read or truncated file write by the agent. When ACTION TAKEN is read_file or read_file_chunk and EVIDENCE GATHERED begins with [READ_OK] or [READ_CHUNK_OK], score it as a complete physical read and NEVER penalize for '[... EVIDENCE ELIDED FOR EVALUATOR ...]'. When EVIDENCE GATHERED begins with [WRITE_OK], [PATCH_FUNCTION_OK], [DIFF_PATCH_OK], or [REPLACE_LINES_OK] and ACTION TAKEN ends with '[... ACTION PAYLOAD ELIDED FOR EVALUATOR ...]', judge the write on the physical marker and NEVER claim the written file was truncated or demand missing prerequisite reads.
NEGATIVE SPACE RULE: For read-only audits, surveys, or artifact checks, a clean [SEARCH_CODE_OK] returning 'No code matches found in specified path.' IS valid deterministic negative-space evidence and MUST receive a small positive modifier (0.05 to 0.15), NEVER negative. Only use 0.0 (never negative) if the objective explicitly requires finding existing target code to WRITE or UPDATE a file and came up empty.
HALT RULE: If ACTION TAKEN is 'halt', ONLY give a positive modifier if the halt actually fulfills ALL parts of the STRATEGY/objective and EVIDENCE GATHERED proves every required check or artifact succeeded. NEVER give a positive modifier if the halt reasoning admits an unmet criterion, a gate refusal, a missing check, inability to verify, or placeholder text (such as "No top-level declarations matched") -- score those negative (-0.15 to -0.30). Note: '[... EVIDENCE ELIDED FOR EVALUATOR ...]' is a prompt-budget ellipsis inserted by the evaluator harness, NOT truncation of the agent's halt output -- never penalize for it.
MUTATION RULE: A successful mutating command (write, patch, mv, rm, mkdir, synthesize_report, etc.) with [CMD_OK] and no stdout is genuine positive progress, not neutral reconnaissance -- do not score it 0.0 solely for lacking output.
OUTPUT ONLY VALID JSON:
{{"critique": "<reason>", "confidence_modifier": <float from -0.5 to 0.5>}}"#,
            strategy, action, truncated_evidence
        );

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {
                "temperature": 0.0,
                "responseMimeType": "application/json",
                "maxOutputTokens": 8192,
            }
        });

        let models = match nexus_algorithms::Router::select("evaluate") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let text = Self::safe_api_call(client, api_key, &models, &payload).await?;
        let clean_text = sanitize_json_escapes(&text);

        let json_str = extract_json_block(&clean_text);
        let parsed_val: serde_json::Value = match serde_json::from_str(json_str) {
            Ok(val) => val,
            Err(_) => serde_json::json!({
                "critique": clean_text.trim(),
                "confidence_modifier": 0.0
            }),
        };

        let critique = parsed_val
            .get("critique")
            .and_then(|v| v.as_str())
            .unwrap_or("No critique provided")
            .to_string();

        let confidence_modifier = parsed_val
            .get("confidence_modifier")
            .and_then(|v| v.as_f64().map(|f| f as f32))
            .or_else(|| {
                parsed_val
                    .get("confidence_modifier")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f32>().ok())
            })
            .unwrap_or(0.0);

        Ok(CriticResponse { critique, confidence_modifier, approved: confidence_modifier >= 0.0 })
    }

    pub async fn verify_outcome(
        client: &Client,
        api_key: &str,
        strategy: &str,
        action: &str,
        evidence: &str,
    ) -> Result<crate::cognition_graph::VerificationReport> {
        let truncated_evidence: String =
            Self::compress_preserving_reads_budget_cap(evidence, 3000, 11000, 300_000, 80_000);
        // The halt text IS the claim source for read-only analysis halts; the
        // claim-check below must see the full claims. The old 2000-char cap
        // silently truncated ROOT_CAUSE/TRACE/FIX answers mid-claim, leaving
        // the verifier to judge only their openings.
        // The halt IS the deliverable for read-only audit missions; truncating
        // it to 6000 chars throws away the closing sections of a comprehensive
        // report. The mission verifier serves from the heavy tier (below)
        // whose context comfortably fits 40k chars of report.
        let truncated_action: String = action.chars().take(40_000).collect();
        let prompt = format!(
            r#"You are the Epistemic Verifier.
STRATEGY: {}
ACTION TAKEN: {}
EVIDENCE:
{}
Does this evidence mathematically prove the stated strategy's objective was achieved? A successful action (like [WRITE_OK] or [CMD_OK]) is NOT proof of success on its own UNLESS the ACTION TAKEN itself contains the actual content that was written or patched (write_file/diff_patch/patch_function actions above include the real file content directly in ACTION TAKEN) — in that case, check whether that content satisfies the objective, and treat a confirmed match as proof. Do not reject a successful write or patch merely because the bare EVIDENCE line (e.g. [WRITE_OK]) doesn't repeat the content; the content to check is in ACTION TAKEN.
For a [HALT] action on a read-only analysis or audit objective, the halt text IS the deliverable. Accept it only if (1) it states the concrete findings the objective asks for, not merely that the analysis was completed, and (2) for every file it discusses, either a successful read marker ([READ_OK] or [READ_CHUNK_OK]) appears in EVIDENCE, or a clear physical absence marker appears ([ACTION FAILED] containing PATH_NOT_FOUND, [PATH_DOES_NOT_EXIST], or "No such file or directory") when the objective is an existence / "check for" / "check whether it exists" style question. A confirmed PATH_NOT_FOUND is sufficient evidence that the file does not exist; do not demand a [READ_OK] for a path that the filesystem has already proven absent. Reject a halt that only claims the work is done, or claims a report "has been synthesized" without presenting the full findings inline in ACTION TAKEN. Also check every claimed behavior against the actual source text in EVIDENCE: reject the halt if any claim contradicts the code (for example, saying a branch returns X when the source shows it returns Y), or if a claimed defect is documented as intentional in the code's own comments, and name the problem in the rationale.

EXACT COUNTS, SPELLINGS, AND NEGATIVE-EXISTENCE CLAIMS:
- Verify every claimed count (e.g. number of workspace members, crates, files) and exact identifier/config name against the [READ_OK] / [CMD_OK] / [SEARCH_CODE_OK] evidence. If a count or identifier mismatches the evidence (for example claiming 45 members when the read file lists 37, or misspelling a name), reject with goal_satisfied=false and name the mismatch.
- A broad negative-existence claim (such as "no completion-evaluating function was found in the repository") is NOT supported if only an unrelated file was read or a zero-match search used a narrow multi-word phrase; reject with goal_satisfied=false unless relevant files were actually inspected.

HONEST NON-DELIVERY IS NOT COMPLETION: If the objective asks for a comprehensive audit, report, or analysis, a halt that states "I only completed X of the required Y/Z" or "this audit is limited to search evidence" is NOT a successful audit -- it is a partial execution of the objective. Return goal_satisfied=false for such a halt and name the specific objectives the report admits it did not deliver. An honest admission of non-delivery is worth more than a fabricated success, but it is still a FAILED mission, not a completed one. Do not accept "the report states concrete findings" as sufficient when those findings are a subset of the requested deliverable.

PAIRING-EVIDENCE-EXT: Pairing evidence also includes (a) the stdout/stderr text inside a [CMD_OK] or [CMD_ERR] block, such as grep/rg match lists, file listings, cargo warnings, and compiler/runtime diagnostics; (b) any [SEARCH_CODE_OK] or [SEARCH_CHECKED_OK] block, where the exact line `No code matches found in specified path.` proves that query is absent from that path; and (c) the content shown in ACTION TAKEN. A claim is verified when its quoted file, line number, symbol or count appears in one of these. A claim whose specifics appear nowhere in EVIDENCE is still unverified and must fail. Lines marked TRUNCATED mean output was cut: do not fail a claim only because the visible excerpt is incomplete when the visible part is consistent with it. Before deciding, quote the exact source lines from EVIDENCE that support or contradict each numbered claim; any claim that cannot be paired with source lines is unverified and must fail.

EXCEPTION — HALT-ONLY SYNTHESIS: If ACTION TAKEN is a [HALT] and STRATEGY explicitly describes an inline-analysis mission (for example, it contains "the material to analyze is inline in the directive" or "no searches, reads, or commands"), then this is a synthesis task. In this case:
- Condition (2) does NOT apply — no reads were expected or performed.
- Accept the halt if and only if it states concrete findings the objective asks for, and those findings are internally consistent with the material shown in the directive.
- For model_review_passed, evaluate whether the findings are grounded in the directive material and internally coherent; do not require source-code quote verification.
- For evidence_confidence, use >= 0.75 if the synthesis is grounded and complete, < 0.75 if partial or if it contains ungrounded claims.
- For goal_satisfied, return true if the halt delivers substantive findings addressing the objective.
- If the halt cites a symbol, file, or line that does not appear in the directive material it was given, reject it — that is fabrication, not synthesis.

For a [HALT] action on a MUTATION contract (an objective requiring a specific named file to be written): treat a session [WRITE_OK] <path> marker as sufficient proof that the required artifact exists, provided <path> matches a required artifact in the contract (exact path, basename, or absolute-path suffix). Do NOT require the halt reasoning to re-embed the file content, HOWEVER when `ARTIFACT CONTENT (<path>)` appears in EVIDENCE you MUST inspect it against STRATEGY and the [READ_OK] source files: return `goal_satisfied=false` and `model_review_passed=false` if it omits required numbered sections, makes ANY causal or control-flow claim that contradicts [READ_OK] source code, attaches a named symbol to a `file:line` range that belongs to a different function in [READ_OK], claims a symbol or `#[test]` belongs to the wrong file, misclassifies an intentional behavior explicitly asserted by an existing `#[test]` or code comment as a defect (e.g. proposing to rewrite/weaken a passing test), omits a concrete diff/patch hunk when STRATEGY asks for an exact minimal diff for a defect, OR reports `NO_DEFECT`/defect-free without citing exact `file:line` safeguards and passing tests that rule out every candidate (or while overlooking clear flaws such as unguarded panics, silent overwrites, or missing timeouts). If `NO_DEFECT` is genuinely proven across all inspected code and candidates, ACCEPT it. ALSO compare ACTION TAKEN's `[HALT]` summary claims (its stated root cause, affected symbols, and any claimed `READ_OK` for the written artifact) directly against `ARTIFACT CONTENT (<path>)` and session markers: return `goal_satisfied=false` and `model_review_passed=false` if the `[HALT]` summary states a different root cause than `ARTIFACT CONTENT (<path>)` (e.g. claiming stderr/exit-status loss when the written report analyzes missing/cyclic dependencies) or falsely claims `READ_OK` for an artifact that was not read back. MANDATORY DRY-RUN TRACE (for any defect report): Before returning `goal_satisfied=true`, mentally execute the report's reproduction steps one line at a time against the `[READ_OK]` source lines and record the exact line numbers and status/variable values in `rationale`. Treat every `for`/`while`/`loop` as strictly sequential unless threads, `spawn`, or `async` appear in the code — never assume a second item's status changes before the first iteration finishes or returns. If the dry-run trace does NOT reach the claimed bug state (or matches an existing `#[test]` whose assertion contradicts the report's claimed state), return `goal_satisfied=false` and `model_review_passed=false`. MANDATORY DIFF & TEST CHECK (for any defect report proposing a fix): (1) Mentally evaluate the BEFORE and AFTER code in Section 5 on every relevant input, variant, or enum value (e.g., every `TaskStatus` variant); if BEFORE and AFTER produce the same result for all inputs (a behavioral no-op, redundant branch, or tautology), return `goal_satisfied=false` and `model_review_passed=false` and show the equivalence proof in `rationale`. (2) Check whether Section 7's proposed regression test would ALREADY pass on the unpatched `[READ_OK]` code; if it already passes today, return `goal_satisfied=false` and `model_review_passed=false`. (3) Reject if Section 4 hedges with contradictory outcomes ("X is returned or left Y"), requires closure/external manipulation not supported by the function signature, or if Section 2/3 claims the process hangs/stalls requiring timeout or manual intervention when `[READ_OK]` shows it exits with a terminal status on the next tick. (4) Require Section 5's diff to be inside a fenced ```diff block. Judge the halt's finding-level claims against session markers ([READ_OK], [SEARCH_*_OK], [CMD_OK], source quotes) as usual, and do NOT re-read files from disk. For absence claims ("no X exists", "no duplication found", "no orphaned files"), require a session [SEARCH_*_OK] or [CMD_OK] marker covering the relevant scope; without it the claim is unsupported, so reject the halt and name the missing search. Do not require the strategist to run the same search twice.
Reply with a single JSON object and nothing else. The first character of your reply must be an opening curly brace.
OUTPUT ONLY VALID JSON matching this schema:
{{"rationale": "<reasoning and exact source quotes>", "goal_satisfied": true, "evidence_confidence": 0.9, "model_review_passed": true}}"#,
            strategy,
            truncated_action,
            Self::number_read_bodies_for_prompt(&truncated_evidence)
        );

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {
                "temperature": 0.0,
                "responseMimeType": "application/json",
                "maxOutputTokens": 8192
            }
        });
        // Verification is the last gate before mission authorization: serve
        // it from the heavy tier. A lightweight verifier has been observed
        // rubber-stamping halt text that contradicts the source in evidence,
        // and the NVIDIA fallback tier is unreachable from this host, which
        // silently drops the cascade to its weakest member.
        // To restore Router routing, replace the line below with the former
        // `match nexus_algorithms::Router::select("verify") { ... }` block.
        let models: Vec<String> = match std::env::var("NEXUS_VERIFIER_MODEL") {
            Ok(v) if !v.trim().is_empty() => {
                v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
            }
            _ => crate::model_config::get_heavy_models(),
        };
        eprintln!("[VERIFIER] model cascade: {:?}", models);
        let mut stripped = String::new();
        let attempt_slices = Self::verifier_attempt_slices(&models);
        let total_attempts = attempt_slices.len().max(1);
        for (attempt_idx, slice) in attempt_slices.into_iter().enumerate() {
            let text = Self::safe_api_call(client, api_key, slice, &payload).await?;
            stripped = Self::strip_thought_tags(&text);
            if serde_json::from_str::<serde_json::Value>(extract_json_block(
                &sanitize_json_escapes(&stripped),
            ))
            .is_ok()
            {
                break;
            }
            if attempt_idx + 1 < total_attempts {
                eprintln!("[VERIFIER] non-JSON reply; advancing cascade and retrying");
            }
        }
        let clean_text = sanitize_json_escapes(&stripped);

        let json_str = extract_json_block(&clean_text);
        let parsed_val: serde_json::Value = match serde_json::from_str(json_str) {
            Ok(val) => val,
            Err(e) => {
                let preview: String = clean_text.chars().take(300).collect();
                eprintln!("[VERIFIER] JSON parse fallback after retry ({e}); preview={preview:?}");
                serde_json::json!({
                    "goal_satisfied": false,
                    "evidence_confidence": 0.0,
                    "model_review_passed": false,
                    "rationale": clean_text.trim()
                })
            }
        };

        Ok(crate::cognition_graph::VerificationReport {
            goal_satisfied: parsed_val
                .get("goal_satisfied")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            evidence_confidence: parsed_val
                .get("evidence_confidence")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32,
            model_review_passed: parsed_val
                .get("model_review_passed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            deterministic_checks_passed: false,
            rationale: parsed_val
                .get("rationale")
                .and_then(|v| v.as_str())
                .unwrap_or("Fallback parsing used")
                .to_string(),
        })
    }

    pub async fn reflect_on_failure(
        client: &Client,
        api_key: &str,
        strategy: &str,
        evidence: &str,
    ) -> Result<String> {
        let truncated_evidence: String = Self::compress_preserving_reads(evidence, 1000, 1500);
        let prompt = format!(
            r#"You are the Meta-Cognitive Reflector.
STRATEGY: {}
EVIDENCE (Failure/Anomaly):
{}
Analyze why the strategy failed to achieve the objective based on the evidence. Provide a concise 2-sentence reflection on the error and suggest a pivot. OUTPUT ONLY PLAIN TEXT."#,
            strategy, truncated_evidence
        );
        let payload = serde_json::json!({"contents": [{"role": "user", "parts": [{"text": prompt}]}], "generationConfig": { "temperature": 0.3, "maxOutputTokens": 8192 }});
        let models = match nexus_algorithms::Router::select("reflect") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        Self::safe_api_call(client, api_key, &models, &payload).await
    }
}

pub const CRITIC_GROUNDING_PREAMBLE: &str = r#"
[GROUNDING]
You are the Adversarial Critic for the CURRENT mission only.
- Evaluate ONLY the proposal against the ORIGINAL DIRECTIVE and the EVIDENCE block below.
- IGNORE any prior missions, calibration, video-recording, or buffer-size topics unless they appear in the current directive or evidence.
- Do NOT invent quantitative claims. File paths, line/column numbers, error codes, and exit statuses appearing in [READ_OK], [SEARCH_*_OK], [CMD_OK], or [CMD_ERR] blocks are verified physical evidence; for other quantitative or performance claims not backed by [Measured] (or one of those blocks), veto it.
- Prefer constructive vetoes that name the exact next tool call.

ACTION IDENTITY (MANDATORY):
- The PROPOSED ACTION is the JSON object supplied between <STRATEGIST_PROPOSAL> tags. Judge the `type` field of that object.
- The `reasoning` field is narrative. It may describe what a PRIOR action did, what a NEXT action should do, or the rationale for the CURRENT action. It is not a restatement of the action type.
- Do NOT infer action type from reasoning. A `read_file` whose reasoning starts "Write the corrected report..." is still a `read_file`, not a `write_file`.

CITATION DISCIPLINE (MANDATORY):
- Assert line numbers or symbol spans ONLY when those exact numbers are visible in one of: (a) a READ_OK / READ_CHUNK_OK body already in evidence; (b) a SEARCH_CODE_OK / SEARCH_CHECKED_OK match list naming the file and line; (c) a [CMD_OK] stdout block from a `grep -n` or `rg -n` command that names the file and line; or (d) a [CMD_ERR] stdout/stderr diagnostic block naming the file, line, column, or error code.
- READ_OK and READ_CHUNK_OK bodies carry a line-range header (for example "Lines 1130-1379 of 1975") but do NOT number individual body lines, so a specific line number cannot be obtained by counting inside the body. A `grep -n` block in [CMD_OK] or a `[CMD_ERR]` diagnostic block IS valid pairing evidence. Do NOT reject a citation whose file, line, column, or error code appears in a [CMD_OK] `grep -n` or [CMD_ERR] diagnostic block (never demand `[CMD_OK] grep -n` when `[CMD_ERR]` already supplies that file:line:col diagnostic).
- If a span is not visible in any of the sources above, write unverified. Never invent lines N-M and never fill a replacement report with guessed ranges.
- When rejecting a halt or report for bad citations, name the unsupported claim and demand re-derivation from an existing READ_OK/READ_CHUNK_OK body, a SEARCH_*_OK list, a [CMD_OK] `grep -n` block, or a [CMD_ERR] diagnostic block. Do not hand the strategist a full replacement body unless every line number in it appears in one of those sources.

NO_DEFECT POLICY (MANDATORY):
- For defect/bug audits, `NO_DEFECT` is a VALID conclusion when every evaluated candidate is mitigated and backed by exact `file:line` and `#[test]` proof. Do NOT veto a well-evidenced `NO_DEFECT` report merely because the objective asks to find a defect.
- Veto `NO_DEFECT` only if it omits concrete proof ruling out the evaluated candidates, or a genuine defect is visible in read source.

HALT REJECTION RESPECT (MANDATORY):
- If the most recent `[HALT_REJECTED]` block (ignore `[HALT_REJECTED_VERIFY_READ]` and `[HALT_REJECTED_SYMBOLS]`) rejects the current deliverable and NO newer `[WRITE_OK]`, `[WRITE_NOOP]`, `[WRITE_ACCEPTED]` or `[CMD_OK]` appears after it, do NOT approve `halt`; veto and direct a substantive rewrite addressing the rejection (or a fully evidenced `NO_DEFECT`).
"#;

#[cfg(test)]
mod tests {
    use super::EpistemicEngine;
    use reqwest::Client;

    #[tokio::test]
    async fn compound_patch_mission_prefers_patch_function_over_verification_command() {
        let directive = r#"Patch `apps/math_utils/src/lib.rs` function `add` so that it returns exactly `a + b`.

You MUST verify the mutation by running `cargo check -p math_utils`."#;

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("compound patch mission should produce a deterministic strategy");

        assert_eq!(
            strategies,
            vec![
                "patch_function:apps/math_utils/src/lib.rs:add".to_string(),
                "read_file:apps/math_utils/src/lib.rs".to_string(),
                "replace_lines:apps/math_utils/src/lib.rs".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn command_only_mission_still_prefers_execute_command() {
        let directive = "Execute cargo check -p math_utils to verify the package.";

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("command-only mission should produce a deterministic strategy");

        assert_eq!(strategies, vec!["execute_command:cargo check -p math_utils".to_string()]);
    }

    #[tokio::test]
    async fn explicit_read_ok_criterion_binds_to_named_file() {
        let directive = r#"OBJECTIVE: Inspect crates/runtime_core/src/cortical_loop.rs
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/cortical_loop.rs

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced before this node can be considered complete."#;

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("READ_OK directive should produce a deterministic strategy");

        assert_eq!(
            strategies,
            vec!["read_file:crates/runtime_core/src/cortical_loop.rs".to_string()]
        );
    }

    #[tokio::test]
    async fn read_function_ok_still_wins_over_read_ok() {
        let directive = r#"OBJECTIVE: Inspect the route function
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/router.rs
READ_FUNCTION_OK:crates/runtime_core/src/router.rs:route"#;

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("compound read directive should produce a deterministic strategy");

        assert_eq!(
            strategies,
            vec!["read_function:crates/runtime_core/src/router.rs:route".to_string()]
        );
    }

    #[tokio::test]
    async fn explicit_search_memory_directive_is_authoritative() {
        let directive = "Use the SearchMemory tool to recall prior memory specifically about host observations involving uptime, filesystem or disk capacity, available memory/RAM, and load average.";

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("explicit SearchMemory directive should produce a deterministic strategy");

        assert_eq!(strategies.len(), 1);
        assert_eq!(strategies[0], format!("search_memory:{}", directive));
    }

    #[tokio::test]
    async fn compound_read_plus_memory_pushes_search_memory_first() {
        let directive = r#"OBJECTIVE: Inspect the compiler-critic failure branch.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/cortical_loop.rs
SEARCH_MEMORY_OK:compiler_critic_prior_lessons

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced."#;

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("compound READ + MEMORY mission should produce strategies");

        assert_eq!(
            strategies[0], "search_memory:compiler_critic_prior_lessons",
            "search_memory must be selected before read_file; got {:?}",
            strategies
        );
        assert!(
            strategies.iter().any(|s| s == "read_file:crates/runtime_core/src/cortical_loop.rs"),
            "read_file must still be present as a fallback"
        );
    }

    // Source-inspection guard
    // The verifier's claim-check depends on BOTH the untruncated halt text
    // and the grounding instruction; losing either silently reverts the
    // verifier to rubber-stamping.
    #[test]
    fn verifier_claim_check_needs_full_claims_and_grounded_quotes() {
        let source = include_str!("epistemic_engine.rs");

        // Both patterns are constructed at runtime from fragments so that
        // `include_str!("epistemic_engine.rs")` does NOT capture them as
        // contiguous strings. If the full pattern appeared in this test
        // body, `source.contains(pattern)` would self-match and both the
        // positive and negative assertions would pass or fail for the
        // wrong reason. Fragmenting the literal prevents that.
        let good_truncation = ["action.chars().take(4", "0_000)"].concat();
        let bad_truncation = ["take(6", "000", ").collect"].concat();
        assert!(
            source.contains(&good_truncation),
            "halt claims must be truncated at 40,000 chars (raised from 6000); a comprehensive audit report exceeds 6000 chars before its findings section even begins"
        );
        assert!(
            !source.contains(&bad_truncation),
            "6000-char halt truncation is the bug this test guards against; it must not reappear"
        );
        assert!(
            source.contains("quote the exact source lines from EVIDENCE"),
            "claim-check must require grounded quotes before the verdict"
        );
        assert!(
            source.contains("eprintln!(\"[VERIFIER] model cascade"),
            "verify model cascade must be logged"
        );
    }

    #[test]
    fn critic_prompt_carries_grounded_claim_check() {
        let source = include_str!("epistemic_engine.rs");
        assert!(
            source.contains("CRITICAL RULE 6 [CLAIM CHECK]"),
            "critic must verify halt claims against source before approving"
        );
    }

    #[test]
    fn safe_api_call_logs_every_attempt() {
        let source = include_str!("epistemic_engine.rs");
        assert!(
            source.contains("[MODEL TRACE] -> attempt model="),
            "each cascade attempt must be logged for serving-model attribution"
        );
    }

    #[test]
    fn number_read_bodies_for_prompt_prefixes_reads_and_chunks() {
        let raw = concat!(
            "[READ_OK] a.rs\nFULL FILE CONTENT:\nuse std;\n\nfn f() {}\n",
            "[PROPOSITION] a.rs\n",
            "[READ_CHUNK_OK] File: b.rs | Lines 10-11 of 20\n",
            "CONTENT:\nlet x = 1;\nlet y = 2;\n"
        );
        let numbered = EpistemicEngine::number_read_bodies_for_prompt(raw);
        assert!(numbered.contains("L1: use std;\nL2: \nL3: fn f() {}"));
        assert!(numbered.contains("L10: let x = 1;\nL11: let y = 2;"));
        assert!(numbered.contains("[PROPOSITION] a.rs"));
        assert_eq!(EpistemicEngine::number_read_bodies_for_prompt(&numbered), numbered);
    }

    #[test]
    fn compress_preserving_reads_keeps_whole_file_content() {
        let body: String =
            (0..200).map(|i| format!("fn line_{}() {{}}", i)).collect::<Vec<_>>().join("\n");
        let read = format!("[READ_OK] x.rs\nFULL FILE CONTENT:\n{}\n", body);
        let noise: String = (0..120).map(|i| format!("noise {}", i)).collect::<Vec<_>>().join("\n");
        let evidence =
            format!("line_a\nline_b\n{}\n[PROPOSITION] end-of-read\n{}\ntail_marker", read, noise);

        let out = EpistemicEngine::compress_preserving_reads(&evidence, 64, 64);
        assert!(out.contains("FULL FILE CONTENT:"), "read record must survive");
        assert!(out.contains("fn line_199() {}"), "end of the file body must survive");
        assert!(out.contains("line_a"), "head must survive");
        assert!(out.contains("tail_marker"), "tail must survive");
        assert!(out.contains("[... MIDDLE EVIDENCE COMPRESSED ...]"), "elision must be marked");
        assert!(!out.contains("noise 100"), "middle non-read noise must be elided");
    }

    #[test]
    fn compress_preserving_reads_keeps_short_evidence_verbatim() {
        let evidence = "[READ_OK] x.rs\nFULL FILE CONTENT:\nfn main() {}";
        let out = EpistemicEngine::compress_preserving_reads(evidence, 64, 64);
        assert_eq!(out, evidence);
    }

    #[test]
    fn compress_preserving_reads_caps_oversized_reads_visibly() {
        let body: String =
            (0..2000).map(|i| format!("fn line_{}() {{}}", i)).collect::<Vec<_>>().join("\n");
        let read = format!("[READ_OK] big.rs\nFULL FILE CONTENT:\n{}\n", body);
        let out = EpistemicEngine::compress_preserving_reads(&read, 64, 64);
        assert!(
            out.contains("[... READ BODY CAPPED AT 30000 CHARS IN JUDGE WINDOW ...]"),
            "oversized reads must be capped with a visible marker"
        );
        assert!(out.contains("fn line_0() {}"), "the head of the read must survive");
    }

    #[test]
    fn bracketed_source_lines_do_not_end_a_pinned_read() {
        let read = "[READ_OK] s.rs\nFULL FILE CONTENT:\n[ERROR] marker-shaped source line\nfn after() {}\n";
        let out = EpistemicEngine::compress_preserving_reads(read, 8, 8);
        assert!(
            out.contains("fn after() {}"),
            "unknown bracketed lines must not terminate the pinned read"
        );
    }

    #[test]
    fn critic_visible_history_preserves_glued_read_blank_lines_and_marker_text() {
        let ev = concat!(
            "[CRITIC_VETO] Missing reads.\n",
            "[MIRROR_DELEGATION_CONSUMED] audit.md\n",
            "[READ_OK] anti_loop.rs\n",
            "FULL FILE CONTENT:\n",
            "\n",
            "pub fn keep_me() {}\n",
            "[CMD_OK] this_is_source_text_not_a_command_marker\n",
            "\n",
            "[PROPOSITION] anti_loop.rs -> inspected\n",
            "[CMD_OK] Command: grep -n foo bar.rs\n",
            "Status: exit status: 0\n",
            "STDOUT:\n",
            "42: pub fn foo() {}\n",
        );

        let visible = EpistemicEngine::critic_visible_history(ev);

        assert!(!visible.contains("Missing reads."));
        assert!(visible.contains("[READ_OK] anti_loop.rs"));
        assert!(visible.contains("pub fn keep_me() {}"));
        assert!(visible.contains("[CMD_OK] this_is_source_text_not_a_command_marker"));
        assert!(visible.contains("42: pub fn foo() {}"));

        let veto_gap = concat!(
            "[CRITIC_VETO] Missing reads.\n",
            "This is explanatory critic feedback.\n",
            "More feedback that must not reach the critic.\n",
            "[READ_OK] required.rs\n",
            "FULL FILE CONTENT:\n",
            "pub fn required() {}\n",
        );

        let filtered = EpistemicEngine::critic_visible_history(veto_gap);

        assert!(!filtered.contains("This is explanatory critic feedback."));
        assert!(!filtered.contains("More feedback that must not reach the critic."));
        assert!(filtered.contains("[READ_OK] required.rs"));
        assert!(filtered.contains("pub fn required() {}"));
    }

    #[test]
    fn compress_preserving_reads_pins_compound_grep_cmd_ok() {
        let cmd = concat!(
            "[CMD_OK] Command: cd /root/AthenaFusionX && grep -rn foo crates | head -n 5\n",
            "Status: exit status: 0\n",
            "STDOUT:\n",
            "crates/a.rs:17: pub fn foo() {}\n",
            "[READ_OK] other.rs\n",
            "FULL FILE CONTENT:\n",
            "fn other() {}\n",
        );

        let noise = (0..120).map(|i| format!("noise {}", i)).collect::<Vec<_>>().join("\n");

        let big = format!("head\n{cmd}{noise}\ntail");
        let windowed = EpistemicEngine::compress_preserving_reads(&big, 32, 32);

        assert!(
            windowed.contains("crates/a.rs:17: pub fn foo() {}"),
            "compound grep -rn stdout must stay pinned"
        );
    }

    #[test]
    fn critic_visible_history_drops_echo_chunks_and_keeps_reads() {
        let read = "[READ_OK] x.rs\nFULL FILE CONTENT:\nfn target() {}\n";
        let history = format!(
            "{}\n\n[CRITIC_VETO]\nold verdict text\n\n[HALT_REJECTED]\nold rejection text\n\ntail_line",
            read
        );
        let visible = EpistemicEngine::critic_visible_history(&history);
        assert!(!visible.contains("old verdict text"), "echo veto must be filtered");
        assert!(!visible.contains("old rejection text"), "old halt rejections must be filtered");
        assert!(visible.contains("fn target() {}"), "physically read source must remain visible");
        let windowed = EpistemicEngine::compress_preserving_reads(&visible, 64, 64);
        assert!(windowed.contains("fn target() {}"), "judge window must keep the read whole");
    }

    #[tokio::test]
    async fn compound_read_plus_search_code_pushes_search_first() {
        let directive = r#"OBJECTIVE: Inspect the compiler-critic failure branch.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/cortical_loop.rs
SEARCH_CODE_OK:compiler_critic

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced."#;

        let strategies =
            EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
                .await
                .expect("compound READ + SEARCH_CODE mission should produce strategies");

        assert!(
            strategies[0].starts_with("search_code:"),
            "search_code must be selected before read_file; got {:?}",
            strategies
        );
        assert!(
            strategies.iter().any(|s| s == "read_file:crates/runtime_core/src/cortical_loop.rs"),
            "read_file must still be present as a fallback"
        );
    }

    #[test]
    fn critic_json_approval_with_empty_critique_stays_approved() {
        let raw = r#"{"approved":true,"critique":"","confidence_modifier":0.15}"#;
        let (resp, retry) = EpistemicEngine::parse_critic_response_json(raw);
        assert!(!retry);
        assert!(resp.approved);
        assert!((resp.confidence_modifier - 0.15).abs() < 1e-6);
        assert!(!resp.critique.is_empty());
    }

    #[test]
    fn critic_empty_rejection_and_blank_text_still_fail_closed() {
        let rej = r#"{"approved":false,"critique":"","confidence_modifier":-0.1}"#;
        for raw in [rej, "   "] {
            let (resp, retry) =
                EpistemicEngine::parse_critic_response_json(raw);
            assert!(retry);
            assert!(!resp.approved);
            assert!(resp.confidence_modifier <= -0.30);
            assert!(resp.critique.contains("failing closed"));
        }
    }

}

#[cfg(test)]
mod batched_read_window_tests {
    use super::EpistemicEngine;

    #[test]
    fn back_to_back_read_chunks_are_windowed_separately() {
        let mut ev = String::new();
        for i in 0..9 {
            ev.push_str(&format!(
                "[READ_CHUNK_OK] File: x.rs | Lines {}-{} of 900\nCONTENT:\nmarker_{}\n",
                i * 100 + 1,
                (i + 1) * 100,
                i
            ));
            ev.push_str(&"line\n".repeat(8000));
        }
        let out = EpistemicEngine::compress_preserving_reads(&ev, 64, 64);
        for i in 0..9 {
            assert!(out.contains(&format!("marker_{}", i)), "chunk {} was dropped", i);
        }
    }
}

#[cfg(test)]
mod judge_budget_tests {
    use super::EpistemicEngine;

    #[test]
    fn larger_budget_keeps_chunk_tails() {
        let mut ev = String::new();
        for i in 0..10 {
            ev.push_str(&format!(
                "[READ_CHUNK_OK] File: x.rs | Lines {}-{} of 4000\nCONTENT:\n",
                i * 400 + 1,
                (i + 1) * 400
            ));
            ev.push_str(&"line\n".repeat(3000));
            ev.push_str(&format!("tail_marker_{}\n", i));
        }
        let small = EpistemicEngine::compress_preserving_reads(&ev, 64, 64);
        let big = EpistemicEngine::compress_preserving_reads_budget(&ev, 64, 64, 200_000);
        assert!(!small.contains("tail_marker_9"), "default budget should cap tails");
        for i in 0..10 {
            assert!(big.contains(&format!("tail_marker_{}", i)), "tail {} lost", i);
        }
    }
}

/// Providers reject an empty tool list (NVIDIA NIM: HTTP 400 "`tools` must not be an
/// empty array"). When there are no declarations, drop `tools` and any forced choice.
fn strip_empty_tools(payload: &Value) -> Option<Value> {
    let empty_decls = payload
        .pointer("/tools/0/functionDeclarations")
        .and_then(|v| v.as_array())
        .is_some_and(|a| a.is_empty());
    let empty_tools = payload.get("tools").and_then(|v| v.as_array()).is_some_and(|a| a.is_empty());
    if !(empty_decls || empty_tools) {
        return None;
    }
    let mut p = payload.clone();
    if let Some(o) = p.as_object_mut() {
        o.remove("tools");
        o.remove("forced_tool_choice");
    }
    Some(p)
}

#[cfg(test)]
mod verifier_cascade_tests {
    use super::EpistemicEngine;

    #[test]
    fn halt_evidence_up_to_12k_is_not_elided_for_evaluator() {
        let body = format!("[HALT] {}", "a".repeat(3200));
        let out = EpistemicEngine::truncate_evidence_for_evaluator("halt", &body);
        assert_eq!(out, body);
        assert!(!out.contains("EVIDENCE ELIDED FOR EVALUATOR"));
    }

    #[test]
    fn verifier_attempt_slices_advance_past_first_model_on_non_json() {
        let models = vec!["m1".to_string(), "m2".to_string()];
        let slices = EpistemicEngine::verifier_attempt_slices(&models);
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0], &["m1".to_string(), "m2".to_string()]);
        assert_eq!(slices[1], &["m2".to_string()]);
    }
}

#[cfg(test)]
mod empty_tools_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_declarations_are_stripped_before_any_provider_branch() {
        let payload = json!({"contents": [], "tools": [{"functionDeclarations": []}], "forced_tool_choice": "read_file"});
        let fixed = strip_empty_tools(&payload).expect("should strip");
        assert!(fixed.get("tools").is_none() && fixed.get("forced_tool_choice").is_none());
        assert!(fixed.get("contents").is_some());
    }

    #[test]
    fn empty_top_level_tools_array_is_stripped_too() {
        let fixed = strip_empty_tools(&json!({"tools": [], "contents": []})).unwrap();
        assert!(fixed.get("tools").is_none());
    }

    #[test]
    fn real_and_absent_tools_are_untouched() {
        let real = json!({"tools": [{"functionDeclarations": [{"name": "read_file"}]}], "forced_tool_choice": "read_file"});
        assert!(strip_empty_tools(&real).is_none());
        assert!(strip_empty_tools(&json!({"contents": []})).is_none());
    }
}

#[cfg(test)]
mod extract_json_block_tests {
    use super::*;

    #[test]
    fn extract_json_block_handles_whitespace_and_braces_in_strings() {
        let raw = "```json\n{ \"rationale\": \"fn f() { let x = 1; // unmatched } }\", \"goal_satisfied\": true, \"evidence_confidence\": 0.9, \"model_review_passed\": true }\n```";
        let extracted = extract_json_block(raw);
        let v: serde_json::Value = serde_json::from_str(extracted).expect("valid json");
        assert_eq!(v["goal_satisfied"], true);
    }

    #[test]
    fn strip_thought_tags_handles_thought_and_think() {
        let raw = "<think>reasoning {\"bad\": 1}</think>\n{\"goal_satisfied\": true}";
        assert_eq!(EpistemicEngine::strip_thought_tags(raw), "{\"goal_satisfied\": true}");
    }

    #[test]
    fn inline_analysis_skips_write_ok_deliverable_nodes() {
        let write_node =
            concat!("ANALYSIS_OK\nWRITE_OK: audit_report.md\n", "Inspect fn evaluate_contract().");
        assert!(!super::is_inline_analysis_hypothesis(write_node));
        let inline_node =
            concat!("ANALYSIS_OK\nAnalyze this snippet:\n", "fn add(a: i32) -> i32 { a + 1 }");
        assert!(super::is_inline_analysis_hypothesis(inline_node));
    }
}

pub(crate) fn is_inline_analysis_hypothesis(scoped_problem: &str) -> bool {
    let has_inline_code = scoped_problem.contains("fn ")
        || scoped_problem.contains("```")
        || scoped_problem.contains("struct ")
        || scoped_problem.contains("enum ")
        || scoped_problem.contains("impl ");
    let has_tool_criterion = scoped_problem.contains("READ_OK:")
        || scoped_problem.contains("SEARCH_CODE_OK:")
        || scoped_problem.contains("SEARCH_CHECKED_OK:")
        || scoped_problem.contains("WRITE_OK:")
        || scoped_problem.contains("PATCH_FUNCTION_OK:")
        || scoped_problem.contains("DIFF_PATCH_OK:")
        || scoped_problem.contains("REPLACE_LINES_OK:");
    scoped_problem.contains("ANALYSIS_OK") && has_inline_code && !has_tool_criterion
}
