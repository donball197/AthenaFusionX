use std::process::ExitCode;

use external_code_intelligence::{run_intelligence, ScanConfig};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match ScanConfig::parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    match run_intelligence(&cfg) {
        Ok(idx) => {
            println!(
                "Scanned {} repositories ({} .rs files, {} code lines) under {}",
                idx.total_repos, idx.total_rs_files, idx.total_code_lines, idx.scan_root
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("scan failed: {e}");
            ExitCode::from(1)
        }
    }
}
