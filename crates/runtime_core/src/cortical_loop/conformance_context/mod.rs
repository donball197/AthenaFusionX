//! Conformance failure slicing, traceback extraction, and repair guidance helpers.

mod python_ast;
mod reason;
mod traceback;

pub(super) use reason::{
    build_write_conformance_repair_guidance, non_python_deliverable_defects,
    summarize_conf_reason,
};
pub(super) use traceback::enrich_conformance_slice_with_context;

pub(super) fn extract_numbered_failure_slices(content: &str, details: &str, path: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let total = lines.len();
    let basename = std::path::Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path);
    let mut hit_lines: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();

    for raw_line in details.lines() {
        let mut search_from = 0;
        while let Some(rel_idx) = raw_line[search_from..].find(basename) {
            let after = &raw_line[search_from + rel_idx + basename.len()..];
            if let Some(rest) = after.strip_prefix(':') {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(ln) = digits.parse::<usize>() {
                    if ln >= 1 && ln <= total {
                        hit_lines.insert(ln);
                    }
                }
            }
            search_from += rel_idx + basename.len();
        }
        let mut line_from = 0;
        while let Some(rel) = raw_line[line_from..].find("line ") {
            let pos = line_from + rel + 5;
            let digits: String =
                raw_line[pos..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(ln) = digits.parse::<usize>() {
                if ln >= 1 && ln <= total {
                    hit_lines.insert(ln);
                }
            }
            line_from = pos;
        }
        if hit_lines.len() >= 5 {
            break;
        }
    }

    if hit_lines.is_empty() {
        for seg in details.split('|') {
            let needle = seg.trim();
            if needle.len() < 12
                || needle.starts_with("^^^")
                || needle.contains("SyntaxError:")
                || needle.contains("IndentationError:")
                || needle.contains("pytest check failed:")
            {
                continue;
            }
            for (idx, line) in lines.iter().enumerate() {
                if line.contains(needle) {
                    hit_lines.insert(idx + 1);
                    if hit_lines.len() >= 5 {
                        break;
                    }
                }
            }
            if hit_lines.len() >= 5 {
                break;
            }
        }
    }

    let mut windows: Vec<(usize, usize)> = if hit_lines.is_empty() {
        vec![(1, total.min(35))]
    } else {
        hit_lines
            .into_iter()
            .take(4)
            .map(|ln| (ln.saturating_sub(4).max(1), (ln + 4).min(total)))
            .collect()
    };

    windows.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in windows {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    let mut out = Vec::new();
    let mut emitted = 0usize;
    for (idx, (s, e)) in merged.iter().enumerate() {
        if idx > 0 {
            out.push("...".to_string());
        }
        for ln in *s..=*e {
            if emitted >= 55 {
                out.push("... [truncated]".to_string());
                return out.join("\n");
            }
            out.push(format!("{:>4} | {}", ln, lines[ln - 1]));
            emitted += 1;
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod conformance_context_enrichment_tests {
    use super::python_ast::extract_enclosing_failing_tests;
    use super::reason::summarize_conf_reason;
    use super::traceback::{
        enrich_conformance_slice_with_context, extract_traceback_source_slices,
    };

    #[test]
    fn summarize_conf_reason_keeps_assertion_and_location_on_one_line() {
        let details = "tests/test_a.py: FAILED tests/test_a.py::test_fwd
E   ValueError: expected [B, 3, 32, 32]
glm53_flash/vision.py:330: ValueError
";
        let r = summarize_conf_reason(details);
        assert!(!r.contains('\n'));
        assert!(!r.contains(']'));
        assert!(r.contains("test_fwd"));
        assert!(r.contains("ValueError"));
        assert!(r.contains("glm53_flash/vision.py:330"));
    }

    #[test]
    fn summarize_conf_reason_keeps_tensor_diff_detail() {
        let details = concat!(
            "FAILED tests/t.py::test_proj\n",
            "E   AssertionError: Tensor-likes are not close!\n",
            "E   Greatest absolute difference: 0.42 at index (0, 3)\n",
            "tests/t.py:42: AssertionError\n",
        );
        let r = summarize_conf_reason(details);
        assert!(r.contains("0.42 at index (0, 3)"), "got: {r}");
        assert!(r.contains("tests/t.py:42"), "got: {r}");
    }

    #[test]
    fn enclosing_failing_tests_brackets_long_functions_and_multi_failures() {
        let mut src = String::new();
        src.push_str(
            "def _helper_cfg():
    return 16

",
        );
        src.push_str(
            "def test_one():
    cfg = _helper_cfg()
",
        );
        for i in 0..90 {
            src.push_str(&format!(
                "    v_{} = {}
",
                i, i
            ));
        }
        src.push_str(
            "    assert cfg == 999

",
        );
        src.push_str(
            "def test_two():
    assert False
",
        );

        let details = "FAILED tests/test_u.py::test_one - AssertionError
FAILED tests/test_u.py::test_two - AssertionError
tests/test_u.py:96: AssertionError
tests/test_u.py:99: AssertionError
";
        let sliced = extract_enclosing_failing_tests(&src, details, "tests/test_u.py");
        assert!(sliced.contains("def test_one():"), "missing test_one header");
        assert!(sliced.contains("assert cfg == 999"), "missing deep failing assertion");
        assert!(sliced.contains("def test_two():"), "missing second failing test");

        let enriched = enrich_conformance_slice_with_context(&src, details, "tests/test_u.py", "");
        assert!(enriched.contains("def _helper_cfg():"), "missing ordinary helper");
    }

    #[test]
    fn traceback_source_slices_resolves_imported_module_relative_to_test_root() {
        let dir = std::env::temp_dir().join(format!("athena_tb_slice_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(
            dir.join("pkg/vision.py"),
            "line1 = 1
line2 = 2
raise ValueError('bad shape')
line4 = 4
",
        )
        .unwrap();
        std::fs::write(
            dir.join("tests/test_u.py"),
            "def test_x():
    pass
",
        )
        .unwrap();

        let details = "pkg/vision.py:3: ValueError: bad shape
";
        let test_path = dir.join("tests/test_u.py").to_string_lossy().to_string();
        let blocks = extract_traceback_source_slices(details, &test_path);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("[TRACEBACK_SOURCE]"));
        assert!(blocks[0].contains(">   3 | raise ValueError('bad shape')"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enclosing_failing_tests_includes_multiline_parametrize_decorator() {
        let src = concat!(
            "@pytest.mark.parametrize(\n",
            "    \"x,y\",\n",
            "    [\n",
            "        (1, 2),\n",
            "    ],\n",
            ")\n",
            "def test_param_case(x, y):\n",
            "    assert x == y\n"
        );
        let details = concat!(
            "FAILED tests/test_p.py::test_param_case[1-2]\n",
            "tests/test_p.py:8: AssertionError\n"
        );
        let sliced = extract_enclosing_failing_tests(src, details, "tests/test_p.py");
        assert!(sliced.contains("@pytest.mark.parametrize("), "got: {sliced}");
        assert!(sliced.contains("(1, 2)"), "got: {sliced}");
    }

    #[test]
    fn import_export_hints_locate_submodule_definition() {
        let dir = std::env::temp_dir().join(format!("athena_imp_hint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mypkg")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("mypkg/__init__.py"), "from .sub import A\n").unwrap();
        std::fs::write(dir.join("mypkg/sub.py"), "class B:\n    pass\n").unwrap();
        let init_p = dir.join("mypkg/__init__.py").to_string_lossy().into_owned();
        let test_p = dir.join("tests/test_x.py").to_string_lossy().into_owned();
        let details = format!("E   ImportError: cannot import name 'B' from 'mypkg' ({init_p})");
        let hints = super::traceback::extract_import_export_hints(&details, &test_p);
        let joined = hints.join("\n");
        assert!(joined.contains("from mypkg.sub import B"), "got: {joined}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conformance_slice_includes_module_import_header_when_present() {
        let mut src = String::from("from __future__ import annotations\nimport torch\n\n");
        for i in 0..10 {
            src.push_str(&format!("def _pad_{}():\n    pass\n\n", i));
        }
        src.push_str("def test_target():\n    assert answer_only_labels is not None\n");
        let details = "FAILED tests/test_u.py::test_target - NameError: name 'answer_only_labels' is not defined\ntests/test_u.py:25: NameError\n";
        let enriched = enrich_conformance_slice_with_context(&src, details, "tests/test_u.py", "");
        assert!(enriched.contains("# Module header & imports:"), "missing import header");
        assert!(enriched.contains("   2 | import torch"), "missing numbered import line");
        assert!(enriched.contains("def test_target():"), "missing failing test");
    }

    #[test]
    fn non_python_stub_check_allows_minimal_rust_and_flags_stubs() {
        assert!(super::non_python_deliverable_defects("fn a() -> i32 { 2 }").is_empty());
        assert!(!super::non_python_deliverable_defects("").is_empty());
        assert!(!super::non_python_deliverable_defects("todo!()").is_empty());
    }

    #[test]
    fn repair_guidance_scopes_torch_rule_to_python_tests_only() {
        let rs_fail = vec!["`pivot_test.rs`: bad".to_string()];
        let rs_msg = super::build_write_conformance_repair_guidance(&rs_fail, &rs_fail[0], false);
        assert!(!rs_msg.contains("gate_proj"));
        assert!(!rs_msg.contains("torch.randn"));
        let py_fail = vec!["`tests/test_u.py`: pytest check failed: err".to_string()];
        let py_msg = super::build_write_conformance_repair_guidance(&py_fail, &py_fail[0], true);
        assert!(!py_msg.contains("gate_proj"));
        let torch_fail =
            vec!["`tests/test_u.py`: pytest check failed: torch.nn error".to_string()];
        let torch_msg =
            super::build_write_conformance_repair_guidance(&torch_fail, &torch_fail[0], true);
        assert!(torch_msg.contains("gate_proj"));
    }
}
