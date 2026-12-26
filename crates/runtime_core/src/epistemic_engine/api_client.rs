use super::EpistemicEngine;
use crate::provider::{resolve_provider, AuthStyle};
use crate::tools::schema::extract_tool_calls_from_response;
use anyhow::{anyhow, Result};
use reqwest::Client;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use tokio::time::Duration;

enum AttemptControl {
    Retry,
    NextModel(anyhow::Error),
}

struct ResponsePacket {
    status: reqwest::StatusCode,
    body: Value,
}

fn build_google_request(
    model_endpoint: &str,
    api_key: &str,
    payload: &Value,
    max_tokens_override: Option<u64>,
    strip_reasoning_params: bool,
) -> (String, Value) {
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
        model_endpoint.replace("models/", ""),
        api_key
    );

    // Gemini's generateContent endpoint rejects unknown top-level fields with
    // 400 INVALID_ARGUMENT. forced_tool_choice is translated to tool_config when
    // declared, or dropped otherwise so it never leaks into the Gemini payload.
    let mut p = payload.clone();
    if let Some(ftc) = p.as_object_mut().and_then(|o| o.remove("forced_tool_choice")) {
        let fname = ftc.pointer("/function/name").and_then(|v| v.as_str()).or_else(|| ftc.as_str());
        let declared = p
            .pointer("/tools/0/functionDeclarations")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|t| t.get("name").and_then(|v| v.as_str()) == fname));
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
        if let Some(gen) = p.pointer_mut("/generationConfig").and_then(|v| v.as_object_mut()) {
            gen.entry("thinkingConfig").or_insert(tc);
        } else if let Some(obj) = p.as_object_mut() {
            obj.insert("generationConfig".into(), serde_json::json!({ "thinkingConfig": tc }));
        }
    }
    if let Some(override_tokens) = max_tokens_override {
        if let Some(gen) = p.pointer_mut("/generationConfig").and_then(|v| v.as_object_mut()) {
            gen.insert("maxOutputTokens".into(), serde_json::json!(override_tokens));
        } else if let Some(obj) = p.as_object_mut() {
            obj.insert(
                "generationConfig".into(),
                serde_json::json!({ "maxOutputTokens": override_tokens }),
            );
        }
    }
    (url, p)
}

fn build_openai_request(
    model_endpoint: &str,
    provider_name: &str,
    endpoint: &str,
    payload: &Value,
    max_tokens_override: Option<u64>,
    strip_reasoning_params: bool,
    retries: usize,
) -> (String, Value) {
    let text = payload.pointer("/contents/0/parts/0/text").and_then(|v| v.as_str()).unwrap_or("");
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

    if let Some(funcs) = payload.pointer("/tools/0/functionDeclarations").and_then(|v| v.as_array())
    {
        let oai_tools: Vec<Value> =
            funcs.iter().map(|f| serde_json::json!({"type": "function", "function": f})).collect();
        p.as_object_mut().unwrap().insert("tools".to_string(), Value::Array(oai_tools));
    }

    if let Some(tool_choice) = payload.get("forced_tool_choice") {
        let forced_name = tool_choice
            .pointer("/function/name")
            .and_then(|v| v.as_str())
            .or_else(|| tool_choice.as_str());
        let declared = p
            .get("tools")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .any(|t| t.pointer("/function/name").and_then(|v| v.as_str()) == forced_name)
            })
            .unwrap_or(false);
        if declared || forced_name.is_none() {
            p.as_object_mut().unwrap().insert("tool_choice".to_string(), tool_choice.clone());
        }
    }

    if payload
        .pointer("/generationConfig/responseMimeType")
        .and_then(|v| v.as_str())
        .is_some_and(|mime| mime == "application/json")
    {
        let msg = format!(
            "{}\n\nCRITICAL: You must return a valid JSON object. Do NOT wrap it in markdown blockquotes.",
            text
        );
        p["messages"][0]["content"] = serde_json::json!(msg);
    }

    if !strip_reasoning_params && provider_name == "nvidia" {
        if ep_lower.starts_with("z-ai/") || ep_lower.starts_with("poolside/") {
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
    (endpoint.to_string(), p)
}

async fn send_provider_request(
    client: &Client,
    provider_name: &str,
    api_key: &str,
    auth: AuthStyle,
    model_endpoint: &str,
    model_idx: usize,
    total_models: usize,
    url: &str,
    req_payload: &Value,
    retries: &mut usize,
) -> std::result::Result<ResponsePacket, AttemptControl> {
    tokio::time::sleep(Duration::from_millis(500)).await;
    let timeout_secs = std::env::var("NEXUS_API_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s >= 10)
        .unwrap_or(60);
    let mut req = client.post(url).json(req_payload).timeout(Duration::from_secs(timeout_secs));
    if provider_name == "google" {
        req = req.header("x-goog-api-key", api_key);
    } else {
        match auth {
            AuthStyle::Bearer => {
                req = req.header("Authorization", format!("Bearer {}", api_key));
            }
            AuthStyle::GoogleApiKey => {
                req = req.header("x-goog-api-key", api_key);
            }
        }
    }

    let res = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let timed_out = e.is_timeout();
            let err = anyhow!("Network timeout/error: {}", e);
            *retries += 1;
            eprintln!(
                "[RETRY] {} connection-error attempt {}/2: {}",
                model_endpoint, *retries, err
            );
            EpistemicEngine::note_model_overload(model_endpoint);
            if (timed_out && model_idx + 1 < total_models) || *retries >= 2 {
                return Err(AttemptControl::NextModel(err));
            }
            let delay = std::cmp::min(2_u64.pow(*retries as u32), 5);
            tokio::time::sleep(Duration::from_secs(delay)).await;
            return Err(AttemptControl::Retry);
        }
    };

    let status = res.status();
    if status.is_server_error()
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status.as_u16() == 529
        || status.as_u16() == 500
    {
        let err = anyhow!("API Overloaded ({}). Retrying...", status);
        *retries += 1;
        eprintln!("[RETRY] {} server-overload attempt {}/2: {}", model_endpoint, *retries, err);
        EpistemicEngine::note_model_overload(model_endpoint);
        if model_idx + 1 < total_models || *retries >= 2 {
            return Err(AttemptControl::NextModel(err));
        }
        let backoff = std::cmp::min(2_u64.pow(*retries as u32) * 2, 8);
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        return Err(AttemptControl::Retry);
    }

    match res.json().await {
        Ok(body) => {
            eprintln!("[MODEL TRACE] <- ok model={} status={}", model_endpoint, status);
            Ok(ResponsePacket { status, body })
        }
        Err(e) => {
            let err = anyhow!("JSON Parse Error: {}", e);
            *retries += 1;
            eprintln!(
                "[RETRY] {} json-parse-error attempt {}/3: {}",
                model_endpoint, *retries, err
            );
            if *retries > 3 {
                return Err(AttemptControl::NextModel(err));
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            Err(AttemptControl::Retry)
        }
    }
}

async fn check_provider_body_error(
    body: &Value,
    status: reqwest::StatusCode,
    provider_name: &str,
    model_endpoint: &str,
    model_idx: usize,
    total_models: usize,
    retries: &mut usize,
    strip_reasoning_params: &mut bool,
) -> Option<AttemptControl> {
    match provider_name {
        "google" => {
            let err = body
                .pointer("/error/message")
                .or_else(|| body.pointer("/0/error/message"))
                .and_then(|v| v.as_str())?;
            eprintln!(
                "[MODEL TRACE] <- err model={} provider=google status={} msg={}",
                model_endpoint, status, err
            );
            let out_err = anyhow!("Gemini API Error: {}", err);
            if err.contains("quota")
                || err.contains("rate limit")
                || err.contains("RESOURCE_EXHAUSTED")
            {
                crate::model_config::report_rate_limit(model_endpoint);
                return Some(AttemptControl::NextModel(out_err));
            }
            if err.contains("Internal error")
                || err.contains("503")
                || err.contains("500")
                || err.contains("Internal server error")
            {
                *retries += 1;
                if model_idx + 1 < total_models || *retries >= 2 {
                    return Some(AttemptControl::NextModel(out_err));
                }
                let backoff = std::cmp::min(2_u64.pow(*retries as u32) * 2, 8);
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                return Some(AttemptControl::Retry);
            }
            let err_l = err.to_ascii_lowercase();
            if !*strip_reasoning_params
                && (status == reqwest::StatusCode::BAD_REQUEST || status.as_u16() == 422)
                && (err_l.contains("thinking")
                    || err_l.contains("budget")
                    || err_l.contains("reasoning")
                    || err_l.contains("invalid_argument"))
            {
                eprintln!(
                    "[MODEL TRACE] stripping thinkingConfig after {} on {}",
                    status, model_endpoint
                );
                *strip_reasoning_params = true;
                return Some(AttemptControl::Retry);
            }
            Some(AttemptControl::NextModel(out_err))
        }
        "nvidia" | "nexus" | "bob" if body.get("error").is_some() => {
            eprintln!(
                "[MODEL TRACE] <- err model={} provider={} status={} body={:?}",
                model_endpoint,
                provider_name,
                status,
                body.get("error")
            );
            let out_err = anyhow!("NVIDIA/Nexus API Error: {:?}", body);
            if !*strip_reasoning_params
                && provider_name == "nvidia"
                && (status == reqwest::StatusCode::BAD_REQUEST || status.as_u16() == 422)
            {
                eprintln!(
                    "[MODEL TRACE] stripping reasoning_effort/chat_template_kwargs after {} on {}",
                    status, model_endpoint
                );
                *strip_reasoning_params = true;
                return Some(AttemptControl::Retry);
            }
            Some(AttemptControl::NextModel(out_err))
        }
        _ => None,
    }
}

fn extract_response_text(body: &Value, provider_name: &str, model_endpoint: &str) -> String {
    let mut final_text = String::new();
    match provider_name {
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
            if final_text.trim().is_empty() {
                if let Some(calls) =
                    body.pointer("/choices/0/message/tool_calls").and_then(|v| v.as_array())
                {
                    let actions: Vec<Value> = calls
                        .iter()
                        .filter_map(|c| {
                            let name = c.pointer("/function/name")?.as_str()?;
                            let args_str = c.pointer("/function/arguments")?.as_str()?;
                            let mut args: Value = serde_json::from_str(args_str).ok()?;
                            args.as_object_mut()?
                                .insert("type".to_string(), Value::String(name.to_string()));
                            Some(args)
                        })
                        .collect();
                    if !actions.is_empty() {
                        final_text = serde_json::to_string(&actions).unwrap_or_default();
                    }
                }
            }
            if final_text.trim().is_empty() {
                eprintln!(
                    "[EMPTY_CONTENT] model={} finish_reason={} rc_len={} has_tool_calls={}",
                    model_endpoint,
                    body.pointer("/choices/0/finish_reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("?"),
                    body.pointer("/choices/0/message/reasoning_content")
                        .and_then(|v| v.as_str())
                        .map(str::len)
                        .unwrap_or(0),
                    body.pointer("/choices/0/message/tool_calls").is_some()
                );
            }
        }
        _ => {}
    }
    final_text
}

fn trim_code_fence(s: &str) -> &str {
    let t = s.trim();
    t.split_once('\n')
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
        .unwrap_or(t)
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
                    "google" => build_google_request(
                        model_endpoint,
                        &resolved.api_key,
                        payload,
                        max_tokens_override,
                        strip_reasoning_params,
                    ),
                    "nvidia" | "nexus" | "reflection" => build_openai_request(
                        model_endpoint,
                        resolved.provider_name,
                        &resolved.endpoint,
                        payload,
                        max_tokens_override,
                        strip_reasoning_params,
                        retries,
                    ),
                    _ => {
                        return Err(anyhow!(
                            "Unknown provider configured: {}",
                            resolved.provider_name
                        ))
                    }
                };

                let pkt = match send_provider_request(
                    client,
                    resolved.provider_name,
                    &resolved.api_key,
                    resolved.auth,
                    model_endpoint,
                    model_idx,
                    total_models,
                    &url,
                    &req_payload,
                    &mut retries,
                )
                .await
                {
                    Ok(p) => p,
                    Err(AttemptControl::Retry) => continue,
                    Err(AttemptControl::NextModel(e)) => {
                        last_err = e;
                        break;
                    }
                };

                if let Some(ctrl) = check_provider_body_error(
                    &pkt.body,
                    pkt.status,
                    resolved.provider_name,
                    model_endpoint,
                    model_idx,
                    total_models,
                    &mut retries,
                    &mut strip_reasoning_params,
                )
                .await
                {
                    match ctrl {
                        AttemptControl::Retry => continue,
                        AttemptControl::NextModel(e) => {
                            last_err = e;
                            break;
                        }
                    }
                }

                match extract_tool_calls_from_response(&pkt.body) {
                    Ok(actions) => {
                        if let Ok(json_str) = serde_json::to_string(&actions) {
                            return Ok(json_str);
                        }
                    }
                    Err(e) => {
                        let had_native_call = pkt
                            .body
                            .pointer("/choices/0/message/tool_calls")
                            .and_then(|v| v.as_array())
                            .is_some_and(|a| !a.is_empty())
                            || pkt
                                .body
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

                let final_text =
                    extract_response_text(&pkt.body, resolved.provider_name, model_endpoint);
                let finish_reason = match resolved.provider_name {
                    "google" => pkt.body.pointer("/candidates/0/finishReason"),
                    _ => pkt.body.pointer("/choices/0/finish_reason"),
                }
                .and_then(|v| v.as_str())
                .unwrap_or("");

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
                let out = if cleaned.trim().is_empty() { final_text } else { cleaned };
                Self::note_model_ok(model_endpoint);
                return Ok(trim_code_fence(&out).to_string());
            }
        }
        Err(anyhow!("Model Cascade Exhausted. Final error: {}", last_err))
    }

    fn overload_state() -> &'static Mutex<HashMap<String, (u32, Instant)>> {
        static S: OnceLock<Mutex<HashMap<String, (u32, Instant)>>> = OnceLock::new();
        S.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Record an overload (5xx/429). After 2 in a row the model is skipped for 120s.
    pub(crate) fn note_model_overload(model: &str) {
        if let Ok(mut m) = Self::overload_state().lock() {
            let e = m.entry(model.to_string()).or_insert((0, Instant::now()));
            e.0 += 1;
            if e.0 >= 2 {
                e.1 = Instant::now() + std::time::Duration::from_secs(120);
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
            .and_then(|m| m.get(model).map(|(f, u)| *f >= 2 && Instant::now() < *u))
            .unwrap_or(false)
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
