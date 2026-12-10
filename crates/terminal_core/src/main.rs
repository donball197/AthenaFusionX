use anyhow::Result;
use std::path::PathBuf;
use terminal_core::tui::{run_tui, TuiConfig};

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    let mut cfg = TuiConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("nexus-tui — AthenaFusionX Operational Terminal");
                println!("Usage: nexus-tui [--cwd DIR] [--api-url URL] [--shell PATH]");
                return Ok(());
            }
            "--version" | "-V" => {
                println!("nexus-tui {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--cwd" => {
                if let Some(v) = args.next() {
                    cfg.cwd = Some(PathBuf::from(v));
                }
            }
            "--api-url" => {
                if let Some(v) = args.next() {
                    cfg.api_url = Some(v);
                }
            }
            "--shell" => {
                if let Some(v) = args.next() {
                    cfg.shell = Some(v);
                }
            }
            _ => {}
        }
    }

    run_tui(cfg).await
}
