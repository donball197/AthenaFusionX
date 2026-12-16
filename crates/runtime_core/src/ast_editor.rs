use anyhow::Result;
#[cfg(feature = "ast-mutation")]
use anyhow::Context;
#[cfg(feature = "ast-mutation")]
use nexus_ast_tool::mutation::{MutationStrategy, ReplaceFunctionBody};
#[cfg(feature = "ast-mutation")]
use nexus_ast_tool::polyglot::SupportedLanguage;

pub struct AstEditor;

impl AstEditor {
    #[cfg(feature = "ast-mutation")]
    pub fn update_function(
        path: &str,
        function_name: &str,
        new_body: &str,
    ) -> Result<String> {
        let source = std::fs::read_to_string(path).with_context(|| {
            format!("AstEditor failed to read source at '{}'", path)
        })?;
        let target_path = std::path::Path::new(path);
        let patched = if SupportedLanguage::from_path(target_path).is_some() {
            ReplaceFunctionBody::apply_for_path(
                target_path, &source, function_name, new_body,
            )
        } else {
            ReplaceFunctionBody.apply(&source, function_name, new_body)
        }
        .map_err(|e| {
            anyhow::anyhow!(
                "AstEditor failed '{}' in '{}': {}",
                function_name, path, e,
            )
        })?;
        Ok(patched)
    }

    #[cfg(not(feature = "ast-mutation"))]
    pub fn update_function(
        _path: &str,
        _function_name: &str,
        _new_body: &str,
    ) -> Result<String> {
        anyhow::bail!("AstEditor requires ast-mutation feature")
    }
}

#[cfg(all(test, feature = "ast-mutation"))]
mod tests {
    use super::AstEditor;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn patches_free_function_body() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(
            file,
            "// Header comment
fn calculate(x: i32) -> i32 {{
    x * 2
}}
"
        )
        .unwrap();

        let patched =
            AstEditor::update_function(file.path().to_str().unwrap(), "calculate", "x * 10 + 5")
                .unwrap();

        assert!(patched.contains("// Header comment"));
        assert!(patched.contains("fn calculate(x: i32) -> i32"));
        assert!(patched.contains("x * 10 + 5"));
        assert!(!patched.contains("x * 2"));
    }

    #[test]
    fn patches_impl_method_body() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(
            file,
            "struct Math;
impl Math {{
    pub fn evaluate(&self) -> bool {{
        false
    }}
}}
"
        )
        .unwrap();

        let patched =
            AstEditor::update_function(file.path().to_str().unwrap(), "evaluate", "true").unwrap();

        assert!(patched.contains("struct Math;"));
        assert!(patched.contains("pub fn evaluate(&self) -> bool"));
        assert!(patched.contains("true"));
        assert!(!patched.contains("false"));
    }

    #[test]
    fn accepts_full_fn_declaration_payload_gracefully() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(
            file,
            "fn answer() -> i32 {{
    0
}}"
        )
        .unwrap();

        // Model sometimes outputs the full fn signature inside new_body
        let patched = AstEditor::update_function(
            file.path().to_str().unwrap(),
            "answer",
            "fn answer() -> i32 { 42 }",
        )
        .unwrap();

        assert!(patched.contains("42"));
        assert!(!patched.contains("0"));
    }
}
