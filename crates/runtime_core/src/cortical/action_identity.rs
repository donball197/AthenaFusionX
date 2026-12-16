use crate::agent_protocol::AgentAction;
use nexus_action_identity_algorithms::{
    action_key as calculate_action_key, ActionIdentityInput,
};

pub(crate) fn action_key(action: &AgentAction) -> String {
    let input = match action {
        AgentAction::ReadFile { path, .. } => {
            Some(ActionIdentityInput::ReadFile { path })
        }
        AgentAction::ReadFunction {
            path,
            function_name,
            ..
        } => Some(ActionIdentityInput::ReadFunction {
            path,
            function_name,
        }),
        AgentAction::ReadFileChunk {
            path,
            start_line,
            max_lines,
            ..
        } => Some(ActionIdentityInput::ReadFileChunk {
            path,
            start_line: *start_line,
            max_lines: *max_lines,
        }),
        AgentAction::SearchCode { path, query, .. } => {
            Some(ActionIdentityInput::SearchCode { path, query })
        }
        AgentAction::SearchMemory { query, .. } => {
            Some(ActionIdentityInput::SearchMemory { query })
        }
        AgentAction::WriteFile { path, content, .. } => {
            Some(ActionIdentityInput::WriteFile { path, content })
        }
        AgentAction::DiffPatch {
            path,
            search,
            replace,
            ..
        } => Some(ActionIdentityInput::DiffPatch {
            path,
            search,
            replace,
        }),
        AgentAction::ReplaceLines {
            path,
            start_line,
            end_line,
            replacement,
            ..
        } => Some(ActionIdentityInput::ReplaceLines {
            path,
            start_line: *start_line,
            end_line: *end_line,
            replacement,
        }),
        AgentAction::PatchFunction {
            path,
            function_name,
            new_body,
            ..
        } => Some(ActionIdentityInput::PatchFunction {
            path,
            function_name,
            new_body,
        }),
        AgentAction::SynthesizeReport { output_path, .. } => {
            Some(ActionIdentityInput::SynthesizeReport { output_path })
        }
        AgentAction::ExecuteCommand { command, .. } => {
            Some(ActionIdentityInput::ExecuteCommand { command })
        }
        AgentAction::Halt { reasoning, .. } => {
            Some(ActionIdentityInput::Halt { reasoning })
        }
        _ => None,
    };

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
