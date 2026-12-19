use crate::routing::resolve_provider;
use anyhow::{anyhow, Result};
use reqwest::Client;
use serde_json::{json, Value};
use std::env;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderKind {
    Google,
    Nvidia,
    OpenAiCompatible,
}

impl ProviderKind {
    pub fn detect(model_or_provider: &str) -> Self {
        let env_p = env::var("NEXUS_PROVIDER")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if env_p == "nvidia" {
            return ProviderKind::Nvidia;
        }
        if matches!(env_p.as_str(), "openai" | "ollama" | "nexus" | "local") {
            return ProviderKind::OpenAiCompatible;
        }
        match resolve_provider(model_or_provider).provider_name {
            "google" => ProviderKind::Google,
            "nvidia" => ProviderKind::Nvidia,
            _ => ProviderKind::OpenAiCompatible,
        }
    }
}

pub struct UniversalProvider;

impl UniversalProvider {
    pub async fn generate(
        client: &Client,
        api_key: &str,
        model: &str,
        system_prompt: Option<&str>,
        user_prompt: &str,
        temperature: f32,
        max_tokens: u32,
    ) -> Result<String> {
        let kind = ProviderKind::detect(model);
        let resolved = resolve_provider(model);

        let url = if resolved.provider_name == "nexus" {
            if let Ok(base) = env::var("OPENAI_BASE_URL")
                .or_else(|_| env::var("NEXUS_OPENAI_GATEWAY"))
                .or_else(|_| env::var("NVIDIA_API_GATEWAY"))
            {
                let c = base.trim_end_matches('/');
                if c.ends_with("/chat/completions") {
                    c.to_string()
                } else {
                    format!("{}/chat/completions", c)
                }
            } else {
                resolved.endpoint.clone()
            }
        } else {
            resolved.endpoint.clone()
        };

        let mut messages = Vec::new();
        if let Some(sys) = system_prompt {
            messages.push(json!({"role": "system", "content": sys}));
        }
        messages.push(json!({"role": "user", "content": user_prompt}));

        let mut payload = json!({
            "model": model,
            "messages": messages,
            "temperature": temperature,
            "max_tokens": max_tokens
        });

        if kind == ProviderKind::Nvidia {
            let ml = model.to_ascii_lowercase();
            if ml.starts_with("qwen/") {
                payload["chat_template_kwargs"] = json!({
                    "enable_thinking": false
                });
            } else if ml.starts_with("z-ai/") {
                payload["reasoning_effort"] = json!("low");
            } else if ml.starts_with("minimaxai/") {
                payload["reasoning_effort"] = json!("high");
            } else if ml.starts_with("poolside/") {
                let eff = if ml.contains("minimax") { "high" } else { "none" };
                payload["reasoning_effort"] = json!(eff);
                payload["chat_template_kwargs"] = json!({
                    "enable_thinking": false,
                    "clear_thinking": true,
                    "thinking": false
                });
            } else {
                payload["chat_template_kwargs"] = json!({
                    "enable_thinking": false,
                    "clear_thinking": true,
                    "thinking": false
                });
            }
        }

        let auth_key = if !api_key.trim().is_empty() {
            api_key.trim().to_string()
        } else {
            resolved.api_key
        };

        let res = client
            .post(&url)
            .header("Authorization", format!("Bearer {}", auth_key))
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .await?;

        let status = res.status();
        let raw = res.text().await?;
        let body: Value = serde_json::from_str(&raw).map_err(|e| {
            anyhow!("API returned HTTP {} with invalid JSON: {}", status, e)
        })?;

        if !status.is_success() {
            let msg = body
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown API error");
            return Err(anyhow!("API HTTP {}: {}", status, msg));
        }
        if let Some(err) = body.pointer("/error/message").and_then(|v| v.as_str()) {
            return Err(anyhow!("API Error: {}", err));
        }

        let text = body
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("API HTTP {} returned no content", status))?;

        let trimmed = text.trim();
        let cleaned = trimmed
            .split_once('\n')
            .and_then(|(first, rest)| {
                let fl = first.trim();
                if fl != "```"
                    && !fl.eq_ignore_ascii_case("```json")
                {
                    return None;
                }
                if let Some((body, last)) =
                    rest.rsplit_once('\n')
                {
                    (last.trim() == "```").then(|| body.trim())
                } else {
                    (rest.trim() == "```").then_some("")
                }
            })
            .unwrap_or(trimmed);
        Ok(cleaned.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::ProviderKind;

    #[test]
    fn detect_follows_canonical_routing() {
        assert_eq!(ProviderKind::detect("gemma-4-26b"), ProviderKind::Google);
        assert_eq!(ProviderKind::detect("google/gemma-2"), ProviderKind::Nvidia);
        assert_eq!(
            ProviderKind::detect("gemma-3-31b-e4b"),
            ProviderKind::OpenAiCompatible
        );
        assert_eq!(
            ProviderKind::detect("Beam-501B"),
            ProviderKind::OpenAiCompatible
        );
    }
}
