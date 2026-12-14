use std::fmt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntelError {
    InvalidInput(String),
    SecurityViolation(String),
    Io(String),
}

impl fmt::Display for IntelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::SecurityViolation(msg) => write!(f, "security boundary violation: {msg}"),
            Self::Io(msg) => write!(f, "io error: {msg}"),
        }
    }
}

impl std::error::Error for IntelError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymlinkPolicy {
    RejectOutsideRoot,
    SkipOutsideRoot,
}

#[derive(Debug, Clone)]
pub struct ScanConfig {
    pub root: PathBuf,
    pub out_json: Option<PathBuf>,
    pub out_md: Option<PathBuf>,
    pub max_file_bytes: usize,
    pub max_files_per_repo: usize,
    pub symlink_policy: SymlinkPolicy,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/root/athena-research/external-frameworks"),
            out_json: None,
            out_md: None,
            max_file_bytes: 1_048_576,
            max_files_per_repo: 10_000,
            symlink_policy: SymlinkPolicy::RejectOutsideRoot,
        }
    }
}

pub fn validate_no_parent_traversal(path: &Path) -> Result<(), IntelError> {
    if path.as_os_str().is_empty() {
        return Err(IntelError::InvalidInput("path must not be empty".to_string()));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(IntelError::SecurityViolation(format!(
            "parent directory traversal (`..`) rejected in path `{}`",
            path.display()
        )));
    }
    Ok(())
}

impl ScanConfig {
    pub fn parse_args(args: &[String]) -> Result<Self, IntelError> {
        let mut cfg = Self::default();
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--root" => {
                    i += 1;
                    let val = args.get(i).ok_or_else(|| {
                        IntelError::InvalidInput("--root requires a directory path".to_string())
                    })?;
                    let p = PathBuf::from(val);
                    validate_no_parent_traversal(&p)?;
                    cfg.root = p;
                }
                "--out-json" => {
                    i += 1;
                    let val = args.get(i).ok_or_else(|| {
                        IntelError::InvalidInput("--out-json requires a file path".to_string())
                    })?;
                    let p = PathBuf::from(val);
                    validate_no_parent_traversal(&p)?;
                    cfg.out_json = Some(p);
                }
                "--out-md" => {
                    i += 1;
                    let val = args.get(i).ok_or_else(|| {
                        IntelError::InvalidInput("--out-md requires a file path".to_string())
                    })?;
                    let p = PathBuf::from(val);
                    validate_no_parent_traversal(&p)?;
                    cfg.out_md = Some(p);
                }
                "--max-file-bytes" => {
                    i += 1;
                    let val = args.get(i).ok_or_else(|| {
                        IntelError::InvalidInput("--max-file-bytes requires a positive integer".to_string())
                    })?;
                    let n: usize = val.parse().map_err(|_| {
                        IntelError::InvalidInput(format!("invalid --max-file-bytes value `{val}`"))
                    })?;
                    if n == 0 {
                        return Err(IntelError::InvalidInput(
                            "--max-file-bytes must be > 0".to_string(),
                        ));
                    }
                    cfg.max_file_bytes = n;
                }
                "--max-files" => {
                    i += 1;
                    let val = args.get(i).ok_or_else(|| {
                        IntelError::InvalidInput("--max-files requires a positive integer".to_string())
                    })?;
                    let n: usize = val.parse().map_err(|_| {
                        IntelError::InvalidInput(format!("invalid --max-files value `{val}`"))
                    })?;
                    if n == 0 {
                        return Err(IntelError::InvalidInput(
                            "--max-files must be > 0".to_string(),
                        ));
                    }
                    cfg.max_files_per_repo = n;
                }
                "--skip-outside-symlinks" => {
                    cfg.symlink_policy = SymlinkPolicy::SkipOutsideRoot;
                }
                other => {
                    return Err(IntelError::InvalidInput(format!("unknown argument `{other}`")));
                }
            }
            i += 1;
        }
        validate_no_parent_traversal(&cfg.root)?;
        Ok(cfg)
    }
}
