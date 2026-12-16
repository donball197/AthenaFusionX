use reqwest::Client;
use serde_json::json;
use std::env;
use std::error::Error;

pub async fn dispatch_to_planner(system_prompt: String) -> Result<String, Box<dyn Error>> {
    let planner_model = env::var("NEXUS_PLANNER_MODEL")
        .map_err(|_| ">> [FATAL] NEXUS_PLANNER_MODEL not set in .env -- no hardcoded default")?;

    println!(">> [NETWORK] Connecting to Nexus Mesh via API...");
    println!(">> [NETWORK] Dispatching payload to Planner: {}", planner_model);

    let client = Client::new();
    let res = nexus_model_hub::routing::resolve_provider(&planner_model);
    if res.api_key.is_empty() && res.provider_name != "nexus" {
        return Err(format!(
            ">> [FATAL] API key missing for {} ({})",
            planner_model, res.provider_name
        ).into());
    }
    let payload = json!({
        "model": planner_model,
        "messages": [{"role": "user", "content": system_prompt}],
        "max_tokens": 2048
    });
    let response = client
        .post(&res.endpoint)
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {}", res.api_key))
        .json(&payload)
        .send()
        .await?;
    if response.status().is_success() {
        let res_json: serde_json::Value = response.json().await?;
        if let Some(text) = res_json["choices"][0]["message"]
            ["content"].as_str()
        {
            let bar = "=".repeat(54);
            let hdr = concat!(
                "\n================ [ EVOLUTION REPORT ] ",
                "================\n",
            );
            println!("{hdr}");
            println!("{}", text);
            println!("\n{}\n", bar);
            return Ok(text.to_string());
        }
    } else {
        eprintln!(">> [NETWORK ERROR] {} API: {}",
            res.provider_name, response.text().await?);
    }

    Ok("API Call Completed but failed to parse standard response.".to_string())
}
