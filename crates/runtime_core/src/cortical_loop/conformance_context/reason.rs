//! Reason summarization, non-Python defect checks, and repair guidance.

fn sanitize_single_line(s: &str, max_chars: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ").replace(']', ")");
    collapsed.chars().take(max_chars).collect()
}

pub(crate) fn summarize_conf_reason(details: &str) -> String {
    let mut failed_test: Option<String> = None;
    let mut assertion_or_err: Option<String> = None;
    let mut extra_detail: Option<String> = None;
    let mut tb_loc: Option<String> = None;
    let mut saw_header_block = false;

    for raw in details.lines() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
            if saw_header_block {
                break;
            }
            saw_header_block = true;
            if failed_test.is_none() {
                failed_test = Some(format!("FAILED {}", t.trim_matches('_').trim()));
            }
            continue;
        }
        if t.starts_with("===") && (t.contains("short test summary") || assertion_or_err.is_some())
        {
            break;
        }
        if failed_test.is_some() && assertion_or_err.is_some() && t.starts_with("FAILED ") {
            break;
        }
        if failed_test.is_none() {
            if let Some(fpos) = t.find("FAILED ") {
                failed_test = Some(t[fpos..].to_string());
            }
        }
        if assertion_or_err.is_none()
            && (t.starts_with("E   ")
                || t.contains("AssertionError")
                || t.contains("ValueError:")
                || t.contains("TypeError:")
                || t.contains("AttributeError:")
                || t.contains("ImportError:")
                || t.contains("NameError:")
                || t.contains("RuntimeError:"))
        {
            assertion_or_err = Some(t.to_string());
        } else if assertion_or_err.is_some() && extra_detail.is_none() {
            if let Some(rest) = t.strip_prefix("E   ") {
                let r = rest.trim();
                if r.starts_with("Greatest absolute difference:")
                    || r.starts_with("Mismatched elements:")
                    || r.starts_with("Actual message:")
                    || r.starts_with("+  where ")
                    || r.starts_with("+ where ")
                {
                    extra_detail = Some(r.to_string());
                }
            }
        }
        if let Some(pos) = t.find(".py:") {
            let start =
                t[..pos].rfind(|c: char| c.is_whitespace() || c == '"').map(|i| i + 1).unwrap_or(0);
            let after = &t[pos + 4..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                tb_loc = Some(format!("{}:{}", &t[start..pos + 3], digits));
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some(ft) = failed_test {
        parts.push(ft);
    }
    if let Some(ae) = assertion_or_err {
        if let Some(ed) = extra_detail {
            parts.push(format!("{} ({})", ae, ed));
        } else {
            parts.push(ae);
        }
    }
    if let Some(loc) = tb_loc {
        parts.push(format!("at {}", loc));
    }
    if !parts.is_empty() {
        return sanitize_single_line(&parts.join(" | "), 240);
    }
    let fallback = details.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or(details);
    sanitize_single_line(fallback, 240)
}

pub(crate) fn non_python_deliverable_defects(content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    let trimmed = content.trim();
    if trimmed.len() < 8 {
        defects
            .push(format!("source deliverable too short ({} bytes); likely a stub", trimmed.len()));
    }
    let todo_only = trimmed.lines().filter(|l| !l.trim().is_empty()).all(|l| {
        let t = l.trim().to_ascii_lowercase();
        t.starts_with("// todo")
            || t.starts_with("# todo")
            || t.starts_with("/* todo")
            || t == "pass"
            || t.starts_with("unimplemented!")
            || t.starts_with("todo!")
    });
    if todo_only && !trimmed.is_empty() {
        defects.push("source deliverable is only TODO/unimplemented placeholders".into());
    }
    defects
}

fn torch_in_play(failures: &[String], joined_failures: &str) -> bool {
    let imports_torch = |s: &str| {
        s.lines().map(str::trim_start).any(|l| {
            l.starts_with("import torch") || l.starts_with("from torch")
        })
    };
    joined_failures.contains("torch.")
        || imports_torch(joined_failures)
        || failures.iter().any(|fail| {
            let p = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            std::fs::read_to_string(p).is_ok_and(|s| imports_torch(&s))
        })
}

pub(crate) fn build_write_conformance_repair_guidance(
    failures: &[String],
    joined_failures: &str,
    any_existing_multiline: bool,
) -> String {
    let is_py_test = joined_failures.contains("pytest check failed:")
        || failures.iter().any(|fail| {
            let p = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            crate::cortical::python_conformance::is_python_test_file(p)
        });
    let ref_rule = if is_py_test && torch_in_play(failures, joined_failures) {
        " CRITICAL: Reference implementations MUST use the module's actual weights (e.g. module.gate_proj.weight) not torch.randn(). Only torch.manual_seed and module instantiation is allowed for setup."
    } else {
        ""
    };
    if any_existing_multiline && is_py_test {
        format!(
            "The file already exists on disk (see [CONFORMANCE_FILE_SLICE]). Fix the failing test in the setup lines of the enclosing function. Never change a mission-specified assertion to match observed output; only correct assertions the mission does not specify. If a prior edit on the same range was vetoed as duplicate, widen the range or target the setup region. For ImportError: replace the entire import block with only symbols that exist in the module source. For shape errors: read the module source for expected input dimensions. For assertion off-by-one: trace the exact index computation. Do NOT rewrite with `write_file` unless all surgical approaches failed.{}",
            ref_rule
        )
    } else if any_existing_multiline {
        "The file already exists on disk (see [CONFORMANCE_FILE_SLICE]). Fix the reported defect cleanly using surgical `diff_patch`, `replace_lines`, or `patch_function` edits rather than an empty or placeholder rewrite."
            .to_string()
    } else {
        format!(
            "Fix the existing file cleanly using surgical `diff_patch` or `replace_lines` edits (or `write_file` only if a full rewrite is simpler) so every requirement is met.{}",
            ref_rule
        )
    }
}

