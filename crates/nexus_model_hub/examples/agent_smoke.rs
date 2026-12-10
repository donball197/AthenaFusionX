use nexus_model_hub::neural_agent::{ContextPacket, MicroAgent};
use tokio::sync::broadcast;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let key = std::env::var("NVIDIA_API_KEY").unwrap_or_default();
    let client = reqwest::Client::new();
    let models: Vec<String> = {
        let cli: Vec<String> = std::env::args().skip(1).collect();
        if !cli.is_empty() {
            cli
        } else {
            std::env::var("NEXUS_HEAVY_CASCADE")
                .or_else(|_| std::env::var("NEXUS_LIGHT_CASCADE"))
                .unwrap_or_default()
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        }
    };
    anyhow::ensure!(
        !models.is_empty(),
        "Pass model IDs as CLI args or set NEXUS_HEAVY_CASCADE / NEXUS_LIGHT_CASCADE"
    );
    for model in models {
        let (tx, mut rx) = broadcast::channel::<String>(4096);
        let agent = MicroAgent::init(tx)?;
        let ctx = ContextPacket {
            system_prompt: Some("You are terse.".into()),
            model_override: Some(model.clone()),
            ..Default::default()
        };
        let res = agent
            .prepare_and_run(&client, &key, "Write a Rust fn that reverses a string.", ctx)
            .await;
        let (mut s, mut t) = (0, 0);
        while let Ok(m) = rx.try_recv() {
            if m.contains("NEURAL_STREAM") {
                s += 1;
            }
            if m.contains("NEURAL_THOUGHT") {
                t += 1;
            }
        }
        match res {
            Ok((text, ms)) => {
                println!("{model}: {} chars, {ms}ms, stream={s}, thought={t}", text.len())
            }
            Err(e) => println!("{model}: ERROR {e:#}"),
        }
    }
    Ok(())
}
