use reqwest::Client;
use serde_json::json;

pub struct GraphOfThoughts;

impl GraphOfThoughts {
    pub async fn explore_strategies(client: &Client, api_key: &str, directive: &str) -> String {
        let prompt = format!(
            "You are the GraphOfThoughts Engine. Explore 3 distinct strategies for the following directive.\n\
             Evaluate the pros and cons of each, then select the optimal path and execute it conceptually.\n\
             DIRECTIVE: {}\n\n\
             CRITICAL: After detailing Phase 3, you MUST output a JSON array of AgentAction commands to physically execute your selected strategy.\n\
             MANDATORY SCHEMA:\n\
             [\n\
               {{ \"type\": \"execute_command\", \"command\": \"...\", \"reasoning\": \"...\" }},\n\
               {{ \"type\": \"read_file\", \"path\": \"...\", \"reasoning\": \"...\" }},\n\
               {{ \"type\": \"write_file\", \"path\": \"...\", \"content\": \"...\", \"reasoning\": \"...\" }},\n\
               {{ \"type\": \"diff_patch\", \"path\": \"...\", \"search\": \"...\", \"replace\": \"...\", \"reasoning\": \"...\" }},\n\
               {{ \"type\": \"patch_function\", \"path\": \"...\", \"function_name\": \"...\", \"new_body\": \"...\", \"reasoning\": \"...\" }},\n\
               {{ \"type\": \"halt\", \"reasoning\": \"...\" }}\n\
             ]\n\
             Output the JSON array at the very end of your response.", directive
        );

        let payload = json!({
            "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
            "generationConfig": { "temperature": 0.1, "maxOutputTokens": 8192 }
        });

        let mut models = crate::model_config::get_heavy_models();
        for m in crate::model_config::get_light_models() {
            if !models.contains(&m) {
                models.push(m);
            }
        }

        match crate::epistemic_engine::EpistemicEngine::safe_api_call(
            client, api_key, &models, &payload,
        )
        .await
        {
            Ok(text) if !text.trim().is_empty() => text,
            Ok(_) => "GraphOfThoughts execution returned empty output.".to_string(),
            Err(e) => {
                println!("\x1b[31m>> [GOT ENGINE] Cascade fault: {}\x1b[0m", e);
                "GraphOfThoughts execution failed. All models in the cascade returned errors or timed out."
                    .to_string()
            }
        }
    }
}
