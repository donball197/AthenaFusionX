//! Runtime adapter for the independent action-identity algorithm.
//!
//! AgentAction remains owned by runtime_core. The extracted algorithm
//! receives only the fields that define canonical identity. Variants that
//! historically used the Debug fallback preserve that exact behavior.

use crate::agent_protocol::AgentAction;
use nexus_action_identity_algorithms::{action_key as calculate_action_key, ActionIdentityInput};

/// Canonical anti-loop key for an action.
///
/// Two actions with the same key are treated as duplicates. For
/// `PatchFunction`, the key includes a hash of `new_body` so a
/// corrective retry on the same symbol with a different body is not
/// filtered as a repeat of an already-executed attempt.
///
/// `reasoning` is excluded from identity for every variant except
/// `Halt`, whose answer text IS its content: a revised halt after a
/// rejection must not be filtered as a duplicate, so halt identity is
/// a hash of its full Debug text (which includes `reasoning`). This
/// exception is deliberate.
pub(crate) fn action_key(action: &AgentAction) -> String {
    let input = match action {
        AgentAction::ReadFile { path, .. } => Some(ActionIdentityInput::ReadFile { path }),
        AgentAction::ReadFunction { path, function_name, .. } => {
            Some(ActionIdentityInput::ReadFunction { path, function_name })
        }
        AgentAction::ReadFileChunk { path, start_line, .. } => {
            Some(ActionIdentityInput::ReadFileChunk { path, start_line: *start_line })
        }
        AgentAction::SearchCode { path, query, .. } => {
            Some(ActionIdentityInput::SearchCode { path, query })
        }
        AgentAction::SearchMemory { query, .. } => {
            Some(ActionIdentityInput::SearchMemory { query })
        }
        AgentAction::WriteFile { path, content, .. } => {
            Some(ActionIdentityInput::WriteFile { path, content })
        }
        AgentAction::DiffPatch { path, .. } => Some(ActionIdentityInput::DiffPatch { path }),
        AgentAction::PatchFunction { path, function_name, new_body, .. } => {
            Some(ActionIdentityInput::PatchFunction { path, function_name, new_body })
        }
        AgentAction::SynthesizeReport { output_path, .. } => {
            Some(ActionIdentityInput::SynthesizeReport { output_path })
        }
        AgentAction::ExecuteCommand { command, .. } => {
            Some(ActionIdentityInput::ExecuteCommand { command })
        }
        _ => None,
    };

    // A halt carries its answer in `reasoning`. Key on a hash of the
    // text so a revised halt after a rejection is not a "duplicate".
    if let AgentAction::Halt { .. } = action {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{:?}", action).hash(&mut h);
        return format!("halt:{:016x}", h.finish());
    }

    if let AgentAction::DiffPatch { path, search, replace, .. } = action {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let norm = |s: &str, hasher: &mut std::collections::hash_map::DefaultHasher| {
            for line in s.lines() {
                let t = line.trim();
                if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
                    continue;
                }
                let code = t.split('#').next().unwrap_or(t).trim_end();
                if !code.is_empty() {
                    code.hash(hasher);
                }
            }
        };
        norm(search, &mut h);
        "|".hash(&mut h);
        norm(replace, &mut h);
        return format!("diff_patch:{}:{:016x}", path, h.finish());
    }

    if let AgentAction::ReadFileChunk { path, start_line, max_lines, .. } = action {
        return format!("read_file_chunk:{}:{}:{}", path, start_line, max_lines);
    }

    if let AgentAction::ReplaceLines { path, start_line, end_line, replacement, .. } = action {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        start_line.hash(&mut h);
        end_line.hash(&mut h);
        replacement.hash(&mut h);
        return format!("replace_lines:{}:{}-{}:{:016x}", path, start_line, end_line, h.finish());
    }

    match input {
        Some(input) => calculate_action_key(input),
        None => format!("{:?}", action),
    }
}

/// FIX BUG-17: canonical "does this action touch `path`" predicate, used by
/// the code-shift listener to distinguish self-inflicted mutations from
/// external ones. Prefer this over substring matching on `local_evidence`,
/// which also matches inherited DAG lineage and critic text.
pub(crate) fn action_touches_path(action: &crate::agent_protocol::AgentAction, path: &str) -> bool {
    use crate::agent_protocol::AgentAction as A;
    match action {
        A::PatchFile { path: p, .. }
        | A::ReadFunction { path: p, .. }
        | A::ReadFile { path: p, .. }
        | A::ReadFileChunk { path: p, .. }
        | A::SearchCode { path: p, .. }
        | A::WriteFile { path: p, .. }
        | A::ReplaceLines { path: p, .. }
        | A::DiffPatch { path: p, .. }
        | A::SynthesizeReport { output_path: p, .. }
        | A::PatchFunction { path: p, .. } => p == path,
        A::AtomicPatch { patches, .. } => patches.iter().any(|fp| fp.path == path),
        _ => false,
    }
}

#[cfg(test)]
mod diff_patch_comment_normalization_tests {
    use super::action_key;
    use crate::agent_protocol::AgentAction;

    #[test]
    fn comment_and_blank_line_tweaks_share_diff_patch_key() {
        let a = AgentAction::DiffPatch {
            _thought_process: None,
            path: "tests/test_vision_unit.py".into(),
            search: "images = torch.randn(1, 3, 16, 16)".into(),
            replace: "# first comment\nimages = torch.randn(1, 3, 32, 32)\n".into(),
            reasoning: "try 32".into(),
        };
        let b = AgentAction::DiffPatch {
            _thought_process: None,
            path: "tests/test_vision_unit.py".into(),
            search: "images = torch.randn(1, 3, 16, 16)  ".into(),
            replace:
                "\n# completely different comment\nimages = torch.randn(1, 3, 32, 32)  # inline\n"
                    .into(),
            reasoning: "retry 32".into(),
        };
        assert_eq!(action_key(&a), action_key(&b));
    }
}

#[cfg(test)]
mod diff_patch_identity_tests {
    use super::action_key;
    use crate::agent_protocol::AgentAction;

    #[test]
    fn diff_patch_key_distinguishes_distinct_patches_on_same_path() {
        let p1 = AgentAction::DiffPatch {
            _thought_process: None,
            path: "tests/test_vision_unit.py".into(),
            search: "old_a".into(),
            replace: "new_a".into(),
            reasoning: "r1".into(),
        };
        let p1_same = AgentAction::DiffPatch {
            _thought_process: None,
            path: "tests/test_vision_unit.py".into(),
            search: "old_a".into(),
            replace: "new_a".into(),
            reasoning: "r2".into(),
        };
        let p2 = AgentAction::DiffPatch {
            _thought_process: None,
            path: "tests/test_vision_unit.py".into(),
            search: "old_b".into(),
            replace: "new_b".into(),
            reasoning: "r3".into(),
        };
        assert_eq!(action_key(&p1), action_key(&p1_same));
        assert_ne!(action_key(&p1), action_key(&p2));
    }

    #[test]
    fn read_file_chunk_key_includes_max_lines() {
        let short = AgentAction::ReadFileChunk {
            _thought_process: None,
            path: "tests/test_model_correctness.py".into(),
            start_line: 601,
            max_lines: 1,
            reasoning: "r1".into(),
        };
        let wider = AgentAction::ReadFileChunk {
            _thought_process: None,
            path: "tests/test_model_correctness.py".into(),
            start_line: 601,
            max_lines: 18,
            reasoning: "r2".into(),
        };
        assert_ne!(action_key(&short), action_key(&wider));
    }
}
