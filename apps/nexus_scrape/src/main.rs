use clap::Parser;
use serde_json::json;

#[derive(Parser)]
#[command(name = "nexus-scrape", about = "AthenaFusionX CLI Web Scraper & Extractor")]
struct Args {
    /// The URL to scrape
    url: String,

    /// Optional LLM prompt to extract specific data from the HTML
    #[arg(short, long)]
    extract: Option<String>,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let client = reqwest::Client::new();

    let base = scraper_base_from_env(
        std::env::var("NEXUS_SCRAPER_URL").ok().as_deref(),
        std::env::var("NEXUS_SCRAPER_BIND").ok().as_deref(),
    );
    let (endpoint, payload) = if let Some(prompt) = args.extract {
        (
            format!("{}/extract", base),
            json!({"url": args.url, "prompt": prompt}),
        )
    } else {
        (format!("{}/scrape", base), json!({"url": args.url}))
    };

    println!("\x1b[36m>> Sending request to Nexus Drone...\x1b[0m");
    let mut req = client.post(&endpoint).json(&payload);
    if let Ok(tok) = std::env::var("NEXUS_SCRAPER_AUTH_TOKEN") {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            req = req.bearer_auth(trimmed);
        }
    }
    let res = req.send().await;

    match res {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();

            if let Ok(json_resp) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(content) = json_resp.get("content").and_then(|c| c.as_str()) {
                    println!(
                        "\n\x1b[1;32m================ EXTRACTION RESULT ================\x1b[0m\n"
                    );
                    println!("{}", content);
                    println!(
                        "\n\x1b[1;32m===================================================\x1b[0m"
                    );
                    return;
                }
            }
            // If we make it here, the JSON parse failed OR there was no 'content' field
            println!("\x1b[33m[DEBUG] Drone returned HTTP {}\x1b[0m", status);
            println!("\x1b[31m[RAW DRONE OUTPUT]:\n{}\x1b[0m", text);
        }
        Err(e) => println!(
            "\x1b[31m[ERROR] Could not connect to drone: {}. Is the drone running?\x1b[0m",
            e
        ),
    }
}

fn scraper_base_from_env(
    url: Option<&str>,
    bind: Option<&str>,
) -> String {
    if let Some(u) = url.map(str::trim).filter(|s| !s.is_empty()) {
        return u.trim_end_matches('/').to_string();
    }
    let b = bind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:5000");
    if let Some(port) = b.strip_prefix("0.0.0.0:") {
        format!("http://127.0.0.1:{}", port)
    } else {
        format!("http://{}", b)
    }
}

#[cfg(test)]
mod tests {
    use super::scraper_base_from_env;

    #[test]
    fn resolves_default_url_and_bind() {
        assert_eq!(
            scraper_base_from_env(None, None),
            "http://127.0.0.1:5000"
        );
        assert_eq!(
            scraper_base_from_env(None, Some("0.0.0.0:5005")),
            "http://127.0.0.1:5005"
        );
        assert_eq!(
            scraper_base_from_env(Some("http://10.0.0.2:5000/"), None),
            "http://10.0.0.2:5000"
        );
    }
}
