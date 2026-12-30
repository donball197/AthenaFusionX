//! Reject proposals that target files never seen in the current plan's evidence.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PathEvidence {
    seen: HashSet<String>,
}

impl PathEvidence {
    pub fn record_ok(&mut self, path: &str) {
        self.seen.insert(path.to_string());
    }

    /// Returns true only if the path has already appeared in a successful READ_OK
    /// or directory listing for this plan, or the path exists on disk.
    pub fn is_known(&self, path: &str) -> bool {
        self.seen.contains(path) || Path::new(path).exists()
    }

    pub fn reject_unknown(path: &str) -> String {
        format!("PATH_NOT_FOUND – do not retry non-existent file: {}", path)
    }
}
