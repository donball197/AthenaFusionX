//! Python delta-batch merging, test deduplication, and prompt formatting helpers for `preflight`.

use super::latest_pytest_pass_fail;
#[cfg(test)]
use super::{
    has_multi_name_or_import_fault, has_shared_pytest_failure_reason, is_deliverable_alias,
    next_failing_python_repair_symbol,
};

fn normalized_py_test_signature(block: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut in_def = false;
    let mut seen_def = false;
    for raw in block.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if !seen_def && (t.starts_with("def ") || t.starts_with("async def ")) {
            seen_def = true;
            in_def = true;
            let after = t.trim_start_matches("async ").trim_start_matches("def ");
            if let Some(p) = after.find('(') {
                tokens.push(format!("def {}", &after[p..]));
            } else {
                tokens.push("def ()".to_string());
            }
            if t.contains(':') {
                in_def = false;
            }
            continue;
        }
        if in_def {
            tokens.push(t.to_string());
            if t.contains(':') {
                in_def = false;
            }
            continue;
        }
        tokens.push(t.to_string());
    }
    tokens.join(" ")
}

fn test_clone_base_stem(name: &str) -> &str {
    if !name.starts_with("test_") {
        return name;
    }
    const CLONE_SUFFIXES: &[&str] = &[
        "_fixed",
        "_fix",
        "_recheck",
        "_retry",
        "_verified",
        "_verify",
        "_updated",
        "_math_check",
        "_check",
        "_logic",
        "_extended",
        "_extra",
        "_duplicate",
        "_dup",
        "_copy",
        "_alt",
        "_new",
        "_v2",
        "_v3",
        "_v4",
    ];
    let mut cur = name;
    loop {
        let mut stripped = false;
        for suf in CLONE_SUFFIXES {
            if let Some(head) = cur.strip_suffix(suf) {
                if head.len() > "test_".len() {
                    cur = head;
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            if let Some(head) = cur.strip_suffix("_errors") {
                if head.ends_with("_validation") || head.ends_with("_invalid") {
                    cur = head;
                    stripped = true;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    cur
}

/// Merge coder_write output with the on-disk file.
/// Any `def test_*` or `def _ref_*` that exists on disk but was dropped
/// by the model is re-appended so passing tests are not silently deleted.

pub(in crate::cortical_loop) fn merge_preserving_passing_tests_with_evidence(
    path: &str,
    new_code: &str,
    evidence: &str,
) -> String {
    use std::collections::{BTreeMap, BTreeSet};

    fn extract_py_functions(src: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        let lines: Vec<&str> = src.lines().collect();
        let mut i = 0usize;
        while i < lines.len() {
            let t = lines[i].trim_start();
            if t.starts_with("def ") || t.starts_with("async def ") {
                let name = t
                    .split('(')
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("def ")
                    .trim_start_matches("async def ")
                    .trim()
                    .to_string();
                let base_indent = lines[i].len() - lines[i].trim_start().len();
                let mut end = i + 1;
                while end < lines.len() {
                    let l = lines[end];
                    let lt = l.trim_start();
                    if !lt.is_empty() && !lt.starts_with('#') && (l.len() - lt.len()) <= base_indent
                    {
                        break;
                    }
                    end += 1;
                }
                map.insert(name, lines[i..end].join("\n"));
                i = end;
            } else {
                i += 1;
            }
        }
        map
    }

    let disk = std::fs::read_to_string(path).unwrap_or_default();
    let disk_fns = extract_py_functions(&disk);
    let new_fns = extract_py_functions(new_code);

    let cleaned = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let mut failing_set: BTreeSet<String> = BTreeSet::new();
    if !evidence.is_empty() {
        for s in super::failing_python_repair_symbols(evidence, Some(path)) {
            failing_set.insert(s);
        }
        for s in super::stalled_python_repair_symbols(evidence, Some(path)) {
            failing_set.insert(s);
        }
    }
    let protect_passing = !failing_set.is_empty()
        && latest_pytest_pass_fail(&cleaned).is_some_and(|(failed, passed)| failed > 0 && passed > 0);

    let mut result = new_code.to_string();
    if protect_passing {
        for (name, disk_body) in &disk_fns {
            if name.starts_with("test_") && !failing_set.contains(name) {
                if let Some(new_body) = new_fns.get(name) {
                    if new_body != disk_body && result.matches(new_body).count() == 1 {
                        result = result.replacen(new_body, disk_body, 1);
                    }
                }
            }
        }
    }

    let merged_fns = extract_py_functions(&result);
    let new_sigs: BTreeSet<String> = merged_fns
        .iter()
        .filter(|(n, _)| n.starts_with("test_"))
        .map(|(_, b)| normalized_py_test_signature(b))
        .collect();
    for (name, body) in &disk_fns {
        if !merged_fns.contains_key(name) && (name.starts_with("test_") || name.starts_with("_ref_")) {
            if name.starts_with("test_") {
                let sig = normalized_py_test_signature(body);
                if !sig.is_empty() && new_sigs.contains(&sig) {
                    continue;
                }
            }
            result.push('\n');
            result.push_str(body);
            result.push('\n');
        }
    }
    result
}

/// Drop strategist-only wire-format instructions from text that will be shown
/// to the coder. The coder must emit raw source, not JSON action lists.
pub(in crate::cortical_loop) fn strip_output_format_rules(mission: &str) -> String {
    mission
        .lines()
        .filter(|l| {
            let t = l.to_ascii_lowercase();
            !(t.contains("valid json")
                || t.contains("json action")
                || t.contains("free-text outside")
                || t.contains("emit only valid json")
                || t.contains("no free-text outside the json"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_py_top_imports(src: &str) -> (Vec<String>, usize) {
    let mut imps = Vec::new();
    let mut last_imp_line = 0usize;
    let mut in_imp = false;
    let mut bal: i32 = 0;
    let mut buf = String::new();
    for (idx, line) in src.lines().enumerate() {
        let ts = line.trim();
        if in_imp {
            buf.push('\n');
            buf.push_str(line);
            bal += line.matches('(').count() as i32 - line.matches(')').count() as i32;
            last_imp_line = idx + 1;
            if bal <= 0 {
                imps.push(std::mem::take(&mut buf));
                in_imp = false;
            }
            continue;
        }
        let top = !line.starts_with(' ') && !line.starts_with('\t');
        if top && (ts.starts_with("import ") || ts.starts_with("from ")) {
            bal = line.matches('(').count() as i32 - line.matches(')').count() as i32;
            last_imp_line = idx + 1;
            if bal > 0 {
                buf = line.to_string();
                in_imp = true;
            } else {
                imps.push(line.to_string());
            }
        }
    }
    if !buf.is_empty() {
        imps.push(buf);
    }
    (imps, last_imp_line)
}

fn extract_py_top_blocks(src: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut decos: Vec<usize> = Vec::new();
    while i < lines.len() {
        let raw = lines[i];
        let ts = raw.trim_start();
        let indent = raw.len() - ts.len();
        if indent == 0 && ts.starts_with('@') {
            decos.push(i);
            let mut p: i32 = raw.matches('(').count() as i32 - raw.matches(')').count() as i32;
            while p > 0 && i + 1 < lines.len() {
                i += 1;
                p += lines[i].matches('(').count() as i32 - lines[i].matches(')').count() as i32;
            }
            i += 1;
            continue;
        }
        if indent == 0
            && (ts.starts_with("def ") || ts.starts_with("async def ") || ts.starts_with("class "))
        {
            let start = decos.first().copied().unwrap_or(i);
            decos.clear();
            let name = ts
                .trim_start_matches("async ")
                .trim_start_matches("def ")
                .trim_start_matches("class ")
                .split(['(', ':'])
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let mut sig_end = i;
            let mut pd: i32 = ts.matches('(').count() as i32 - ts.matches(')').count() as i32;
            while pd > 0 && sig_end + 1 < lines.len() {
                sig_end += 1;
                pd += lines[sig_end].matches('(').count() as i32
                    - lines[sig_end].matches(')').count() as i32;
            }
            let mut end = sig_end + 1;
            let mut in_doc: Option<&str> = None;
            while end < lines.len() {
                let b = lines[end];
                let bt = b.trim();
                if bt.is_empty() {
                    end += 1;
                    continue;
                }
                if let Some(d) = in_doc {
                    if bt.contains(d) {
                        in_doc = None;
                    }
                    end += 1;
                    continue;
                }
                if !bt.starts_with('#') && (b.len() - b.trim_start().len()) == 0 {
                    break;
                }
                let d3 = "\"\"\"";
                let s3 = concat!("'", "''");
                if let Some(d) = [d3, s3].into_iter().find(|q| bt.contains(q)) {
                    if let Some(p) = bt.find(d) {
                        if !bt[p + 3..].contains(d) {
                            in_doc = Some(d);
                        }
                    }
                }
                end += 1;
            }
            while end > start && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            if !name.is_empty() {
                out.push((name, lines[start..end].join("\n")));
            }
            i = end;
            continue;
        }
        if !ts.is_empty() && !ts.starts_with('#') {
            decos.clear();
        }
        i += 1;
    }
    out
}

pub(in crate::cortical_loop) fn extract_py_preamble_and_names(
    src: &str,
) -> (String, String, String) {
    let (imps, _) = extract_py_top_imports(src);
    let blocks = extract_py_top_blocks(src);
    let mut helpers = Vec::new();
    let mut tests = Vec::new();
    let mut helper_chars = 0usize;
    for (name, body) in blocks {
        if name.starts_with("test_") {
            tests.push(name);
        } else if !name.starts_with("_ref_")
            && body.lines().count() <= 30
            && helper_chars + body.len() <= 6000
        {
            let trimmed = body.trim_end().to_string();
            helper_chars += trimmed.len();
            helpers.push(trimmed);
        } else if let Some(sig) = body.lines().find(|l| !l.trim_start().starts_with('@')) {
            let s = sig.trim().to_string();
            helper_chars += s.len();
            helpers.push(s);
        }
    }
    (imps.join("\n"), helpers.join("\n\n"), tests.join(", "))
}

pub(in crate::cortical_loop) fn merge_python_delta_batch(base: &str, delta: &str) -> String {
    use std::collections::BTreeSet;
    let (base_imps, imp_end) = extract_py_top_imports(base);
    let (delta_imps, _) = extract_py_top_imports(delta);
    let norm = |s: &str| -> String { s.split_whitespace().collect::<Vec<_>>().join(" ") };
    let mut seen_imps: BTreeSet<String> = base_imps.iter().map(|s| norm(s)).collect();
    let mut add_imps = Vec::new();
    for imp in delta_imps {
        if seen_imps.insert(norm(&imp)) {
            add_imps.push(imp);
        }
    }
    let mut out_lines: Vec<String> = base.lines().map(|l| l.to_string()).collect();
    if !add_imps.is_empty() {
        let pos = imp_end.min(out_lines.len());
        for (k, imp) in add_imps.into_iter().enumerate() {
            out_lines.insert(pos + k, imp);
        }
    }
    let mut result = out_lines.join("\n");
    let base_blocks = extract_py_top_blocks(base);
    let mut seen_names: BTreeSet<String> = base_blocks.iter().map(|(n, _)| n.clone()).collect();
    let mut seen_stems: BTreeSet<String> = base_blocks
        .iter()
        .filter(|(n, _)| n.starts_with("test_"))
        .flat_map(|(n, _)| [n.clone(), test_clone_base_stem(n).to_string()])
        .collect();
    let mut seen_sigs: BTreeSet<String> = base_blocks
        .iter()
        .filter(|(n, _)| n.starts_with("test_"))
        .map(|(_, b)| normalized_py_test_signature(b))
        .collect();
    for (name, body) in extract_py_top_blocks(delta) {
        if !seen_names.insert(name.clone()) {
            continue;
        }
        if name.starts_with("test_") {
            let stem = test_clone_base_stem(&name).to_string();
            if stem != name && seen_stems.contains(&stem) {
                continue;
            }
            let sig = normalized_py_test_signature(&body);
            if !sig.is_empty() && !seen_sigs.insert(sig) {
                continue;
            }
            seen_stems.insert(stem);
            seen_stems.insert(name);
        }
        if !result.ends_with("\n\n") {
            if !result.ends_with('\n') {
                result.push('\n');
            }
            result.push('\n');
        }
        result.push_str(&body);
        result.push('\n');
    }
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

pub(in crate::cortical_loop) fn extract_min_test_target(defects: &[String]) -> usize {
    for d in defects {
        if let Some(pos) = d.find("at least ") {
            let rest = &d[pos + "at least ".len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<usize>() {
                return n;
            }
        }
    }
    0
}

#[cfg(test)]
mod strip_output_format_rules_tests {
    use super::strip_output_format_rules;

    #[test]
    fn drops_json_format_rules_and_keeps_requirements() {
        let m = "STRICT RULES\n- Emit only valid JSON action lists. No free-text outside the JSON.\n- Prefer small, incremental writes.\nGroup A: MiniVisionConfig (defaults, custom)";
        let out = strip_output_format_rules(m);
        assert!(!out.to_ascii_lowercase().contains("json"));
        assert!(out.contains("Group A: MiniVisionConfig"));
        assert!(out.contains("incremental writes"));
    }
}

#[cfg(test)]
mod delta_batch_tests {
    use super::{extract_py_preamble_and_names, merge_python_delta_batch};

    #[test]
    fn merges_new_imports_decorators_and_dedups_tests() {
        let base = concat!(
            "import torch\n\n",
            "def _h():\n    return 1\n\n",
            "def test_one():\n    assert _h() == 1\n",
        );
        let delta = concat!(
            "import torch\nimport pytest\n\n",
            "def test_one():\n    assert False\n\n",
            "@pytest.mark.parametrize(\"x\", [1, 2])\n",
            "def test_two(x):\n    assert x > 0\n",
        );
        let merged = merge_python_delta_batch(base, delta);
        assert!(merged.contains("import pytest"));
        assert_eq!(merged.matches("import torch").count(), 1);
        assert_eq!(merged.matches("def test_one").count(), 1);
        assert!(merged.contains("@pytest.mark.parametrize"));
        assert!(merged.contains("def test_two(x):"));
        let (_, helpers, names) = extract_py_preamble_and_names(&merged);
        assert!(helpers.contains("def _h():"));
        assert!(helpers.contains("return 1"));
        assert!(names.contains("test_two"));
    }

    #[test]
    fn delta_batch_drops_clones_and_keeps_distinct_tests() {
        let base = concat!(
            "def test_attention_masking():\n    assert 1 + 1 == 2\n\n",
            "def test_vision_validation():\n    assert 2 + 2 == 4\n",
        );
        let delta = concat!(
            "def test_attention_masking_fixed():\n    assert 2 == 2\n\n",
            "def test_vision_validation_errors():\n    assert 3 == 3\n\n",
            "def test_renamed_clone():\n    assert 1 + 1 == 2\n\n",
            "def test_mlp_gradients():\n    assert 4 * 4 == 16\n",
        );
        let merged = merge_python_delta_batch(base, delta);
        assert!(!merged.contains("test_attention_masking_fixed"));
        assert!(!merged.contains("test_vision_validation_errors"));
        assert!(!merged.contains("test_renamed_clone"));
        assert!(merged.contains("def test_mlp_gradients():"));
    }

    #[test]
    fn phase4_fault_and_alias_helpers_work() {
        assert!(super::is_deliverable_alias(
            "tests/test_vision_unit.py",
            "glm-5.3-flash-from-scratch/tests/test_vision_unit.py",
        ));
        assert!(!super::is_deliverable_alias(
            "glm53_flash/vision.py",
            "glm-5.3-flash-from-scratch/tests/test_vision_unit.py",
        ));
        let boilerplate_only = concat!(
            "[WRITE_CONFORMANCE_FAILED] t.py: pytest check failed:\n",
            "___ test_a ___\n",
            "E   assert 1 == 2\n",
            "___ test_b ___\n",
            "E   Failed: DID NOT RAISE ValueError\n",
            "Only inspect if pytest failed with ImportError: or ",
            "For ImportError: replace imports.\n",
        );
        assert!(!super::has_multi_name_or_import_fault(boilerplate_only));
        assert!(!super::has_shared_pytest_failure_reason(boilerplate_only));
        let shared = concat!(
            "[WRITE_CONFORMANCE_FAILED] t.py: pytest check failed:\n",
            "___ test_a ___\n",
            "E   AssertionError: Regex pattern did not match.\n",
            "E     Actual message: 'same err'\n",
            "___ test_b ___\n",
            "E   AssertionError: Regex pattern did not match.\n",
            "E     Actual message: 'same err'\n",
        );
        assert!(super::has_shared_pytest_failure_reason(shared));
    }

    #[test]
    fn stalls_after_two_unproductive_edits_and_parses_summary() {
        let ev = "\
[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `tests/test_a.py` (patched: test_a)
[PRIOR_CONFORMANCE_FAILED] `tests/test_a.py`: 2 failed, 10 passed
[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `tests/test_a.py` (patched: test_a)
[CONF_STATE_REASON:tests/test_a.py:abc:err_b]
[WRITE_CONFORMANCE_FAILED] `tests/test_a.py`:
FAILED tests/test_a.py::test_a - AssertionError
FAILED tests/test_a.py::test_b - AssertionError
====== 2 failed, 91 passed in 1.2s ======
";
        let nxt = super::next_failing_python_repair_symbol(ev, Some("tests/test_a.py"));
        assert_eq!(nxt.as_deref(), Some("test_b"));
        assert_eq!(super::latest_pytest_pass_fail(ev), Some((2, 91)));
    }

    #[test]
    fn merge_with_evidence_keeps_passing_body_over_broken_regeneration() {
        let p = std::env::temp_dir().join(format!("merge_ev_{}.py", std::process::id()));
        std::fs::write(
            &p,
            "def test_good():\n    assert 1 == 1\n\ndef test_bad():\n    assert False\n",
        )
        .unwrap();
        let p_str = p.to_str().unwrap();
        let ev = format!(
            "[WRITE_CONFORMANCE_FAILED] `{p_str}`:\nFAILED {p_str}::test_bad - AssertionError\n====== 1 failed, 1 passed in 0.1s ======\n"
        );
        let regen = "def test_good():\n    assert 999 == 1\n\ndef test_bad():\n    assert True\n";
        let merged = super::merge_preserving_passing_tests_with_evidence(p_str, regen, &ev);
        assert!(merged.contains("def test_good():\n    assert 1 == 1"));
        assert!(merged.contains("def test_bad():\n    assert True"));
        let _ = std::fs::remove_file(&p);
    }
}
