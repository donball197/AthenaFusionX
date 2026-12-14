pub mod config;
pub mod parser;
pub mod report;
pub mod scanner;

pub use config::{IntelError, ScanConfig, SymlinkPolicy};
pub use scanner::{scan_repo, scan_root_directory, IntelligenceIndex, RepoReport};

pub fn run_intelligence(cfg: &ScanConfig) -> Result<IntelligenceIndex, IntelError> {
    let idx = scan_root_directory(cfg)?;
    if let Some(json_path) = &cfg.out_json {
        if let Some(parent) = json_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| IntelError::Io(format!("create_dir_all `{}`: {e}", parent.display())))?;
            }
        }
        std::fs::write(json_path, report::to_json(&idx))
            .map_err(|e| IntelError::Io(format!("write `{}`: {e}", json_path.display())))?;
    }
    if let Some(md_path) = &cfg.out_md {
        if let Some(parent) = md_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| IntelError::Io(format!("create_dir_all `{}`: {e}", parent.display())))?;
            }
        }
        std::fs::write(md_path, report::to_markdown(&idx))
            .map_err(|e| IntelError::Io(format!("write `{}`: {e}", md_path.display())))?;
    }
    Ok(idx)
}
