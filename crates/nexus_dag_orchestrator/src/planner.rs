use nexus_runtime_core::provider::{get_planner_models, resolve_provider, AuthStyle};
use serde::Deserialize;
use serde_json::json;
use std::error::Error;
use std::time::Duration;

#[derive(Debug, Deserialize)]
pub struct PlannedTask {
    pub id: String,
    pub description: String,
    pub required_tier: String,
    pub dependencies: Vec<String>,
}

pub struct DagPlanner;

impl DagPlanner {
    pub fn generate_dag(objective: &str) -> Result<Vec<PlannedTask>, Box<dyn Error>> {
        let models = get_planner_models();
        if models.is_empty() {
            return Err("NEXUS_PLANNER_MODEL / NEXUS_PLANNER_CASCADE not configured in .env".into());
        }

        let mut system_prompt = String::from("You are the Nexus Executive Cortex. Break the user's objective into a Directed Acyclic Graph (DAG) of discrete micro-agent tasks. Output ONLY a raw JSON array of objects. Do not include markdown code fences or conversational text. If the user gives an exact shell command, copy it verbatim into the task description inside single backticks. Schema: [{\"id\": \"task_1\", \"description\": \"Action required...\", \"required_tier\": \"light\" or \"heavy\", \"dependencies\": [\"array_of_task_ids_this_waits_on\"]}]");

        let mentions_file_output = objective.contains(".md")
            || objective.contains(".json")
            || objective.contains(".txt")
            || objective.contains(".csv")
            || objective.to_lowercase().contains("write to")
            || objective.to_lowercase().contains("save to")
            || objective.to_lowercase().contains("output to");

        if mentions_file_output {
            system_prompt.push_str("\n\nCRITICAL RULE 1: You MUST preserve ALL specific file paths, output formats, and tool names requested by the user in your task descriptions! If the user asks to write to a specific .md or .json file, the final task description MUST explicitly state to write that exact file.");
        }

        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(45)).build();
        let mut last_err: String = "Planner failed across all configured models".to_string();

        for model in &models {
            let resolved = resolve_provider(model);
            if resolved.api_key.is_empty() && resolved.provider_name != "nexus" {
                last_err = format!(
                    "API key missing for planner model {} ({})",
                    model, resolved.provider_name
                );
                continue;
            }

            let mut strip_params = false;
            loop {
                let mut payload = json!({
                    "model": model,
                    "messages": [
                        { "role": "system", "content": system_prompt },
                        { "role": "user", "content": format!("Objective: {}", objective) }
                    ],
                    "temperature": 0.1,
                    "max_tokens": 4096
                });

                if !strip_params {
                    if resolved.provider_name == "google" {
                        if model.to_lowercase().contains("minimax") {
                            payload["reasoning_effort"] = json!("high");
                        } else {
                            payload["reasoning_effort"] = json!("none");
                        }
                      } else if resolved.provider_name == "nvidia" {
                          if model.to_ascii_lowercase().starts_with("qwen/") {
                              payload["chat_template_kwargs"] = json!({
                                  "enable_thinking": false
                              });
                          } else {
                              payload["chat_template_kwargs"] = json!({
                                  "enable_thinking": false,
                                  "clear_thinking": true
                              });
                          }
                      }
                }

                let mut req = agent
                    .post(&resolved.endpoint)
                    .set("Content-Type", "application/json");
                let (hdr, val) = auth_header(
                    resolved.auth,
                    &resolved.api_key,
                );
                req = req.set(hdr, &val);
                let resp = match req.send_json(payload) {
                    Ok(r) => r,
                    Err(ureq::Error::Status(code, r)) => {
                        let body = r.into_string().unwrap_or_default();
                        let snippet = truncate_chars(&body, 200);
                        last_err = format!(
                            "{} HTTP {}: {}",
                            model, code, snippet
                        );
                        if !strip_params && (code == 400 || code == 422) {
                            strip_params = true;
                            continue;
                        }
                        break;
                    }
                    Err(ureq::Error::Transport(t)) => {
                        last_err = format!("{} transport error: {}", model, t);
                        break;
                    }
                };

                let response_json: serde_json::Value = match resp.into_json() {
                    Ok(v) => v,
                    Err(e) => {
                        last_err = format!("{} invalid JSON response: {}", model, e);
                        break;
                    }
                };

                let Some(raw) = response_json["choices"][0]["message"]["content"].as_str() else {
                    last_err = format!("{}: missing choices[0].message.content", model);
                    break;
                };
                let mut text = raw.trim().to_string();
                if text.is_empty() {
                    last_err = format!("{}: empty content", model);
                    break;
                }

                // Sanitize LLM formatting drift
                text = {
                    let trimmed = text.trim();
                    trimmed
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
                                (last.trim() == "```")
                                    .then(|| body.trim())
                            } else {
                                (rest.trim() == "```").then_some("")
                            }
                        })
                        .unwrap_or(trimmed)
                        .to_string()
                };
                match serde_json::from_str::<Vec<PlannedTask>>(&text) {
                    Ok(tasks) => return Ok(tasks),
                    Err(e) => {
                        last_err = format!("{} DAG JSON parse error: {}", model, e);
                        break;
                    }
                }
            }
        }

        Err(last_err.into())
    }
}

fn auth_header(auth: AuthStyle, api_key: &str) -> (&'static str, String) {
    match auth {
        AuthStyle::Bearer => {
            ("Authorization", format!("Bearer {}", api_key))
        }
        AuthStyle::GoogleApiKey => {
            ("x-goog-api-key", api_key.to_string())
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_header_dispatches_google_and_bearer() {
        assert_eq!(
            auth_header(AuthStyle::GoogleApiKey, "gk"),
            ("x-goog-api-key", "gk".to_string())
        );
        assert_eq!(
            auth_header(AuthStyle::Bearer, "bk"),
            ("Authorization", "Bearer bk".to_string())
        );
    }

    #[test]
    fn truncate_chars_is_utf8_safe() {
        let s = "🚀".repeat(250);
        let out = truncate_chars(&s, 200);
        assert_eq!(out.chars().count(), 200);
    }
}
