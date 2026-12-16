use crate::agent_protocol::AgentAction;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PatchClass {
    Mutation { path: String, function_name: String },
    Idempotent { path: String, function_name: String },
    NotPatch,
}

pub(crate) async fn classify_patch_action(action: &AgentAction) -> anyhow::Result<PatchClass> {
    let AgentAction::PatchFunction {
        _thought_process: None, path, function_name, new_body, ..
    } = action
    else {
        return Ok(PatchClass::NotPatch);
    };

    #[cfg(not(feature = "ast-mutation"))]
    {
        let original = tokio::fs::read_to_string(path).await?;
        Ok(if original == *new_body {
            PatchClass::Idempotent {
                path: path.clone(),
                function_name: function_name.clone(),
            }
        } else {
            PatchClass::Mutation {
                path: path.clone(),
                function_name: function_name.clone(),
            }
        })
    }
    #[cfg(feature = "ast-mutation")]
    {
    let original = tokio::fs::read_to_string(path).await?;
    let patched = nexus_ast_tool::mutation::ReplaceFunctionBody::apply_for_path(
        std::path::Path::new(path),
        &original,
        function_name,
        new_body,
    )?;

    Ok(if patched != original {
        PatchClass::Mutation {
            path: path.clone(),
            function_name: function_name.clone(),
        }
    } else {
        PatchClass::Idempotent {
            path: path.clone(),
            function_name: function_name.clone(),
        }
    })
    }
}

pub(crate) fn normalized_code_eq(a: &str, b: &str) -> bool {
    fn norm_lines(s: &str) -> impl Iterator<Item = &str> {
        s.lines().filter_map(|l| {
            let te = l.trim_end();
            let ts = te.trim_start();
            if ts.is_empty() || ts.starts_with('#') || ts.starts_with("//") {
                None
            } else {
                Some(te)
            }
        })
    }
    norm_lines(a).eq(norm_lines(b))
}

pub(crate) async fn patch_action_changes_only_comments(action: &AgentAction) -> bool {
    let AgentAction::PatchFunction {
        _thought_process: None, path, function_name, new_body, ..
    } = action
    else {
        return false;
    };
    #[cfg(not(feature = "ast-mutation"))]
    {
        let _ = (path, function_name, new_body);
        false
    }
    #[cfg(feature = "ast-mutation")]
    {
        let Ok(original) = tokio::fs::read_to_string(path).await else {
            return false;
        };
        let Ok(patched) = nexus_ast_tool::mutation::ReplaceFunctionBody::apply_for_path(
            std::path::Path::new(path),
            &original,
            function_name,
            new_body,
        ) else {
            return false;
        };
        patched != original && normalized_code_eq(&original, &patched)
    }
}

#[cfg(test)]
mod patch_classification_tests {
    use super::normalized_code_eq;

    #[test]
    fn normalized_code_eq_ignores_comments_and_blank_lines() {
        let a = "def f():\n    assert 1 == 2\n";
        let b = "def f():\n    # note\n\n    assert 1 == 2  \n";
        let c = "def f():\n    assert 1 == 1\n";
        assert!(normalized_code_eq(a, b));
        assert!(!normalized_code_eq(a, c));
    }
}
