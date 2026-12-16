//! agent.rs
//!
//! Hollowed-out Code Analysis Agent that bridges the standalone Code Auditor
//! into the Nexus Singularity Executive Cortex.
//!
//! Bypasses local inference entirely to enforce Zero Fragmentation across ARM64.

use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{debug, info};
use walkdir::WalkDir;

// Import Nexus Substrate primitives
use nexus_model_hub::neural_agent::ContextPacket;
use nexus_runtime_core::orchestrator::Orchestrator;

/// The structured output expected by the Code Auditor's main reporting loop.
/// The Epistemic Engine will be instructed to yield exactly this schema.
#[derive(Debug, Deserialize, Serialize)]
pub struct ReportedIssue {
    pub file_path: String,
    pub line_number: u32,
    pub severity: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub suggestion: String,
}

pub struct CodeAnalysisAgent {
    orchestrator: Arc<Orchestrator>,
    client: Client,
    api_key: String,
    repo_path: PathBuf,
    model_name: String, // Dynamically pulled from config, NEVER hardwired.
    max_iterations: u32,
}

impl CodeAnalysisAgent {
    pub fn new(
        #[allow(dead_code)] orchestrator: Arc<Orchestrator>,
        client: Client,
        api_key: String,
        repo_path: PathBuf,
        model_name: String,
        #[allow(dead_code)] max_iterations: u32,
    ) -> Self {
        Self { orchestrator, client, api_key, repo_path, model_name, max_iterations }
    }

    /// Compiles the cognitive context for the sub-agent, locking it to the target directory.
    fn compile_system_prompt(&self) -> String {
        format!(
            "You are the Nexus Autonomous Code Auditor.\n\
STRICT DIRECTORY BOUNDARY: Your analysis is strictly scoped to the repository mounted at '{}'.\n\n\
Analyze the codebase for security vulnerabilities, logical flaws, and performance bottlenecks.\n\
You MUST synthesize your final findings strictly as a JSON array of objects.",
            self.repo_path.display()
        )
    }

    /// Triggers the cognitive loop via the Orchestrator and parses the LLM's final response.
    pub async fn run_analysis(&mut self) -> Result<Vec<ReportedIssue>> {
        info!("Dispatching code audit mission to Nexus Orchestrator...");
        debug!("Target path: {}", self.repo_path.display());
        debug!("Dynamic model override: {}", self.model_name);

        // Formulate the mission directive for the Executive Cortex
        let mut repo_contents = String::new();
        for entry in WalkDir::new(&self.repo_path).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file() {
                let path_str = path.to_string_lossy();
                if path_str.contains("/.git/")
                    || path_str.contains("/target/")
                    || path_str.contains("__pycache__")
                {
                    continue;
                }
                if let Ok(file_content) = std::fs::read_to_string(path) {
                    repo_contents
                        .push_str(&format!("\n--- FILE: {} ---\n{}\n", path_str, file_content));
                }
            }
        }

        let mission_prompt = format!(
            "Execute an end-to-end read-only audit of the repository located at {}.\n\n\
1. Read the provided source files and explore the architecture.\n\
2. Identify high-priority issues, categorizing severity as critical, high, medium, or low.\n\
3. Output your final report as a RAW JSON array.\n\n\
REPOSITORY SOURCE CODE:\n\
{}\n\n\
EXPECTED JSON SCHEMA:\n\
[\n\
  {{\n\
    \"file_path\": \"src/main.rs\",\n\
    \"line_number\": 42,\n\
    \"severity\": \"high\",\n\
    \"category\": \"Security\",\n\
    \"title\": \"Unsafe memory access\",\n\
    \"description\": \"Detailed explanation here.\",\n\
    \"suggestion\": \"Use safe Rust idioms.\"\n\
  }}\n\
]\n\
Do NOT wrap the final JSON array in markdown formatting like ```json.",
            self.repo_path.display(),
            repo_contents
        );

        // Execute the audit through the Nexus Orchestrator.
        // Retry malformed model output, bounded by max_iterations.
        if self.max_iterations == 0 {
            anyhow::bail!("max_iterations must be greater than zero");
        }

        let mut current_prompt = mission_prompt.clone();
        let mut last_parse_error = None;

        for attempt in 1..=self.max_iterations {
            let ctx = ContextPacket {
                system_prompt: Some(self.compile_system_prompt()),
                model_override: Some(self.model_name.clone()),
                ..Default::default()
            };

            debug!(
                "Orchestrator audit attempt {}/{}",
                attempt,
                self.max_iterations
            );

            let raw_response = self
                .orchestrator
                .run(
                    current_prompt,
                    ctx,
                    &self.client,
                    &self.api_key,
                    None,
                )
                .await
                .map_err(anyhow::Error::msg)
                .context("Nexus Orchestrator audit execution failed")?;

            println!("\n=== [DEBUG] RAW ORCHESTRATOR RESPONSE ===");
            println!("{}", raw_response);
            println!("===========================================\n");

            let clean_json = self.extract_json(&raw_response);

            match serde_json::from_str::<Vec<ReportedIssue>>(&clean_json)
                .context("Model response did not match the ReportedIssue JSON schema")
            {
                Ok(issues) => return Ok(issues),
                Err(error) => {
                    let error_message = error.to_string();
                    last_parse_error = Some(error_message.clone());

                    if attempt == self.max_iterations {
                        break;
                    }

                    // Bound the feedback size so repeated retries cannot
                    // grow the prompt without limit.
                    let previous_response: String =
                        raw_response.chars().take(4000).collect();

                    current_prompt = format!(
                        "{}\n\n\
                         RETRY REQUIREMENT:\n\
                         Your previous response was invalid.\n\
                         Parsing error: {}\n\
                         Return ONLY a valid JSON array matching the \
                         required ReportedIssue schema.\n\
                         Previous response (truncated if necessary):\n{}",
                        mission_prompt,
                        error_message,
                        previous_response
                    );
                }
            }
        }

        anyhow::bail!(
            "Audit failed after {} attempts. Last JSON parsing error: {}",
            self.max_iterations,
            last_parse_error.unwrap_or_else(|| "unknown error".to_string())
        );
    }

    /// Strips markdown fences if the model aggressively formats the JSON output.
    fn extract_json(&self, raw: &str) -> String {
        if let (Some(start), Some(end)) = (raw.find('['), raw.rfind(']')) {
            if start <= end {
                return raw[start..=end].to_string();
            }
        }
        // Fallback in case it's completely malformed
        raw.trim().to_string()
    }
}
