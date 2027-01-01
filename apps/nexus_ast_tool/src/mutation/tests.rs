pub use crate::polyglot::SupportedLanguage;
pub use super::*;

#[cfg(test)]
mod python_upsert_tests {
    use super::ReplaceFunctionBody;
    use std::path::Path;

    #[test]
    fn python_upsert_inserts_missing_ref_helper_before_tests() {
        let src = "import torch\n\n\ndef test_one():\n    assert True\n";
        let payload = "def _ref_scale(x):\n    return x * 2\n";
        let out = ReplaceFunctionBody::apply_for_path(
            Path::new("tests/test_vision_unit.py"),
            src,
            "_ref_scale",
            payload,
        )
        .expect("should upsert missing helper");
        let ref_pos = out.find("def _ref_scale(x):").unwrap();
        let test_pos = out.find("def test_one():").unwrap();
        assert!(ref_pos < test_pos, "helper should precede first test:\n{out}");
        assert!(out.contains("return x * 2"));
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;

    #[test]
    fn replace_function_body_uses_tree_sitter_byte_range() {
        let source = r#"
fn target(value: i32) -> i32 {
    let nested = {
        let text = "{ not a Rust block }";
        value + 1
    };
    nested
}

fn unrelated() -> &'static str {
    "UNCHANGED"
}
"#;

        let strategy = ReplaceFunctionBody;

        let mutated = strategy
            .apply(
                source,
                "target",
                r#"
let nested = {
    let text = "{ still not a block }";
    value + 41
};
nested
"#,
            )
            .expect("Tree-sitter mutation should succeed");

        assert!(mutated.contains("value + 41"));
        assert!(!mutated.contains("value + 1"));
        assert!(mutated.contains(
            r#"fn unrelated() -> &'static str {
    "UNCHANGED"
}"#
        ));

        assert!(
            SupportedLanguage::Rust.parses_cleanly(&mutated),
            "mutated source must remain valid Rust"
        );
    }

    #[test]
    fn replace_impl_method_body() {
        let source = r#"
struct Calculator;

impl Calculator {
    fn calculate(&self, value: i32) -> i32 {
        value + 10
    }

    fn unrelated(&self) -> &'static str {
        "UNCHANGED"
    }
}
"#;

        let strategy = ReplaceFunctionBody;

        let mutated = strategy
            .apply(source, "calculate", "value + 99")
            .expect("Tree-sitter should locate impl method");

        assert!(mutated.contains("value + 99"));
        assert!(!mutated.contains("value + 10"));
        assert!(mutated.contains(
            r#"fn unrelated(&self) -> &'static str {
        "UNCHANGED"
    }"#
        ));

        assert!(SupportedLanguage::Rust.parses_cleanly(&mutated));
    }

    #[test]
    fn unicode_before_target_does_not_corrupt_byte_range() {
        let source = r#"
const DESCRIPTION: &str = "日本語 — AthenaFusionX 🚀";

fn target() -> &'static str {
    "OLD"
}

fn unrelated() -> &'static str {
    "UNCHANGED"
}
"#;

        let strategy = ReplaceFunctionBody;

        let mutated = strategy
            .apply(source, "target", r#""NEW""#)
            .expect("Unicode before target must not break byte offsets");

        assert!(mutated.contains(
            r#"fn target() -> &'static str {
    "NEW"
}"#
        ));
        assert!(mutated.contains(
            r#"fn unrelated() -> &'static str {
    "UNCHANGED"
}"#
        ));
        assert!(mutated.contains("日本語 — AthenaFusionX 🚀"));

        assert!(SupportedLanguage::Rust.parses_cleanly(&mutated));
    }

    #[test]
    fn complete_function_payload_is_supported() {
        let source = r#"
fn target(value: i32) -> i32 {
    value + 1
}
"#;

        let strategy = ReplaceFunctionBody;

        let mutated = strategy
            .apply(
                source,
                "target",
                r#"
fn target(value: i32) -> i32 {
    value * 2
}
"#,
            )
            .expect("complete function payload should be accepted");

        assert!(mutated.contains("value * 2"));
        assert!(!mutated.contains("value + 1"));
        assert!(SupportedLanguage::Rust.parses_cleanly(&mutated));
    }

    #[test]
    fn apply_and_apply_for_path_agree_on_flush_left_payload() {
        use std::path::Path;

        let source = r#"
fn target(value: i32) -> i32 {
    value + 1
}
"#;

        let path = Path::new("dummy.rs");
        let payload = "value * 2";

        let via_apply =
            ReplaceFunctionBody.apply(source, "target", payload).expect("apply must succeed");

        let via_for_path = ReplaceFunctionBody::apply_for_path(path, source, "target", payload)
            .expect("apply_for_path must succeed");

        assert_eq!(
            via_apply, via_for_path,
            "flush-left payload must produce identical output on both paths"
        );
    }

    #[test]
    fn apply_for_path_normalizes_pre_indented_payload() {
        use std::path::Path;

        let source = r#"
fn target(value: i32) -> i32 {
    value + 1
}
"#;

        let path = Path::new("dummy.rs");

        // Mimics the body-shaped payloads emitted by the pipeline LLM.
        let payload = "// doubled\n    value * 2";

        let mutated = ReplaceFunctionBody::apply_for_path(path, source, "target", payload)
            .expect("apply_for_path must succeed");

        let expected = r#"
fn target(value: i32) -> i32 {
    // doubled
    value * 2
}
"#;

        assert_eq!(mutated, expected, "apply_for_path must normalize model-provided indentation");
    }

    #[test]
    fn apply_for_path_extracts_full_function_payload() {
        use std::path::Path;

        let source = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
        let path = Path::new("dummy.rs");

        // A complete function definition, as produced by the pipeline LLM.
        // apply_for_path must extract its body and re-indent to match the
        // target, NOT re-nest the function inside itself.
        let payload = "pub fn add(a: i32, b: i32) -> i32 { a + b }";

        let mutated = ReplaceFunctionBody::apply_for_path(path, source, "add", payload)
            .expect("apply_for_path must accept a full function payload");

        assert_eq!(mutated, source, "applying the canonical body must be a byte-level no-op");
        assert!(
            !mutated.contains("pub fn add(a: i32, b: i32) -> i32 {\n    pub fn add"),
            "apply_for_path must not nest the function inside itself"
        );
    }

    #[test]
    fn apply_for_path_extracts_documented_function_payload() {
        use std::path::Path;

        let source = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
        let path = Path::new("dummy.rs");

        let payload =
            "pub fn add(a: i32, b: i32) -> i32 {\n    // Doubles as documentation.\n    a + b\n}";

        let mutated = ReplaceFunctionBody::apply_for_path(path, source, "add", payload)
            .expect("apply_for_path must accept a documented function payload");

        let expected =
            "pub fn add(a: i32, b: i32) -> i32 {\n    // Doubles as documentation.\n    a + b\n}\n";

        assert_eq!(
            mutated, expected,
            "documented payload must produce exactly one function-body indent level"
        );
    }

    #[test]
    fn apply_for_path_reapplying_same_body_is_idempotent() {
        use std::path::Path;

        let source = r#"
fn target(value: i32) -> i32 {
    value + 1
}
"#;

        let payload = "// doubled\n    value * 2";
        let path = Path::new("dummy.rs");

        let first = ReplaceFunctionBody::apply_for_path(path, source, "target", payload)
            .expect("first application must succeed");

        assert_ne!(first, source, "first application must mutate the source");

        let second = ReplaceFunctionBody::apply_for_path(path, &first, "target", payload)
            .expect("second application must succeed");

        assert_eq!(first, second, "reapplying the same function body must be idempotent");

        assert!(
            SupportedLanguage::Rust.parses_cleanly(&second),
            "idempotent result must remain valid Rust"
        );
    }

    #[test]
    fn apply_for_path_handles_impl_method_indent() {
        use std::path::Path;

        let source = r#"
struct Calculator;

impl Calculator {
    fn calculate(&self, value: i32) -> i32 {
        value + 10
    }
}
"#;

        let path = Path::new("dummy.rs");
        let payload = "value * 2";

        let mutated = ReplaceFunctionBody::apply_for_path(path, source, "calculate", payload)
            .expect("apply_for_path must succeed for impl methods");

        let expected = r#"
struct Calculator;

impl Calculator {
    fn calculate(&self, value: i32) -> i32 {
        value * 2
    }
}
"#;

        assert_eq!(
            mutated, expected,
            "apply_for_path must preserve the impl method's 8-space body indent"
        );
    }

    #[test]
    fn invalid_payload_is_rejected_by_tree_sitter() {
        let strategy = ReplaceFunctionBody;

        let result = strategy.validate_payload("let value = ;");

        assert!(result.is_err());
    }

    #[test]
    fn missing_symbol_is_rejected() {
        let source = r#"
fn existing() {
    let value = 1;
}
"#;

        let strategy = ReplaceFunctionBody;

        let result = strategy.apply(source, "missing", "let value = 2;");

        assert!(matches!(
            result,
            Err(MutationError::SymbolNotFound { symbol })
                if symbol == "missing"
        ));
    }

    #[test]
    fn duplicate_function_names_are_rejected_as_ambiguous() {
        let source = r#"
fn duplicate() {
    let value = 1;
}

mod nested {
    fn duplicate() {
        let value = 2;
    }
}
"#;

        let strategy = ReplaceFunctionBody;

        let result = strategy.apply(source, "duplicate", "let value = 3;");

        assert!(matches!(
            result,
            Err(MutationError::InvalidPayload(message))
                if message.contains("ambiguous")
        ));
    }

    #[test]
    fn braces_inside_strings_and_comments_are_safe() {
        let source = r#"
fn target() {
    let first = "{";
    let second = "}";
    // { this is not the function boundary }
    if true {
        println!("nested {{ braces }}");
    }
}

fn unrelated() {
    println!("UNCHANGED");
}
"#;

        let strategy = ReplaceFunctionBody;

        let mutated = strategy
            .apply(
                source,
                "target",
                r#"
let message = "{ replacement }";
if true {
    println!("still nested");
}
"#,
            )
            .expect("Tree-sitter should identify the actual body");

        assert!(mutated.contains(r#"let message = "{ replacement }";"#));
        assert!(mutated.contains(r#"println!("still nested");"#));
        assert!(!mutated.contains(r#"let first = "{";"#));
        assert!(mutated.contains(r#"println!("UNCHANGED");"#));

        assert!(SupportedLanguage::Rust.parses_cleanly(&mutated));
    }
}

#[cfg(test)]
mod python_patch_regression {
    use super::*;
    use std::path::Path;

    #[test]
    fn python_full_def_payload_preserves_nested_indent() {
        let source = "def divide(a, b):\n    return a / b\n";
        let path = Path::new("math_ops.py");
        let payload = "def divide(a, b):\n    if b == 0:\n        return 0\n    return a / b\n";

        let mutated = ReplaceFunctionBody::apply_for_path(path, source, "divide", payload)
            .expect("Python apply_for_path must succeed");

        eprintln!("=== MUTATED ===\n{mutated}=== END ===");

        let expected = "def divide(a, b):\n    if b == 0:\n        return 0\n    return a / b\n";
        assert_eq!(
            mutated, expected,
            "nested indent under `if` must be preserved; got:\n{mutated}"
        );
    }

    #[test]
    fn python_full_def_payload_updates_signature_and_parameters() {
        let source = "def _ref_conv(x, w):\n    return x @ w\n";
        let path = Path::new("tests/test_vision_unit.py");
        let payload =
            "def _ref_conv(x, w, patch_size: int = 4) -> object:\n    return (x, w, patch_size)\n";

        let mutated = ReplaceFunctionBody::apply_for_path(path, source, "_ref_conv", payload)
            .expect("Python signature update must succeed");

        assert!(mutated.contains("patch_size: int = 4"), "got:\n{mutated}");
        assert!(mutated.contains("return (x, w, patch_size)"), "got:\n{mutated}");
    }
}
