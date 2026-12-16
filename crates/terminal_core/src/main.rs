use anyhow::Result;
use terminal_core::tui::{
    parse_tui_args, print_tui_help, run_tui, TuiArgResult,
};

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    match parse_tui_args(std::env::args().skip(1)) {
        TuiArgResult::Help => {
            print_tui_help();
            Ok(())
        }
        TuiArgResult::Version => {
            println!("nexus-tui {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        TuiArgResult::Run(cfg) => run_tui(cfg).await,
    }
}
