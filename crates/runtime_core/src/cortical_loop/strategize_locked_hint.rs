use super::*;

/// Prompt hint for a `patch_function:` locked target; empty otherwise.
pub(super) fn locked_target_hint(
    active_strategy: &str,
    conf_feedback: &str,
    local_evidence: &str,
) -> String {
    if let Some(rest) = active_strategy.strip_prefix("patch_function:") {
        let mut parts = rest.splitn(2, ':');
        let lpath = parts.next().unwrap_or("").trim();
        let lfn = parts.next().unwrap_or("").trim();
        if !lpath.is_empty() && !lfn.is_empty() {
            let fail_syms = failing_python_repair_symbols(local_evidence, Some(lpath));
            let mut hint = if fail_syms.len() > 1 {
                let preview: Vec<&str> = fail_syms.iter().take(6).map(|s| s.as_str()).collect();
                format!(
                        "\n[ACTIVE LOCKED TARGET] Strategy is pinned to `patch_function:{}:{}`. Fix `{}` (or batch up to 5 failing `patch_function` / `diff_patch` fixes on `{}` in one JSON array from: {}). Do NOT edit passing tests!",
                        lpath,
                        lfn,
                        lfn,
                        lpath,
                        preview.join(", ")
                    )
            } else {
                format!(
                        "\n[ACTIVE LOCKED TARGET] Strategy is pinned to `patch_function:{}:{}`. Edit ONLY `{}` (or a non-`test_` `_ref_*` helper that `{}` calls — `patch_function` permits helper edits under a locked test target). Do NOT inspect or edit skipped earlier tests!",
                        lpath, lfn, lfn, lfn
                    )
            };
            if conf_feedback.contains("NameError:")
                || conf_feedback.contains("ImportError:")
                || conf_feedback.contains("ModuleNotFoundError:")
            {
                hint.push_str(&format!(
                        "\n[MISSING IMPORT HINT] If pytest failed with NameError/ImportError for a missing symbol or stdlib module (e.g. `ast`), either add the import inside the locked test function or use `diff_patch` on the top-level imports of `{}`.",
                        lpath
                    ));
            }
            if !conf_feedback.contains(&format!("def {}(", lfn))
                && !conf_feedback.contains(&format!("async def {}(", lfn))
            {
                if let Ok(src) = std::fs::read_to_string(lpath) {
                    let lines: Vec<&str> = src.lines().collect();
                    let p_sync = format!("def {}(", lfn);
                    let p_async = format!("async def {}(", lfn);
                    if let Some(def_idx) = lines.iter().position(|l| {
                        let tr = l.trim_start();
                        tr.starts_with(&p_sync) || tr.starts_with(&p_async)
                    }) {
                        let base_indent = lines[def_idx].len() - lines[def_idx].trim_start().len();
                        let mut end_idx = def_idx + 1;
                        while end_idx < lines.len() {
                            let l = lines[end_idx];
                            let tr = l.trim_start();
                            if !tr.is_empty()
                                && !tr.starts_with('#')
                                && (l.len() - tr.len()) <= base_indent
                            {
                                break;
                            }
                            end_idx += 1;
                        }
                        let rendered: Vec<String> = lines[def_idx..end_idx.min(def_idx + 80)]
                            .iter()
                            .enumerate()
                            .map(|(off, l)| format!("{:4} | {}", def_idx + off + 1, l))
                            .collect();
                        hint.push_str(&format!(
                            "\n[LOCKED_FUNCTION_SOURCE] {}:{}\n{}",
                            lpath,
                            lfn,
                            rendered.join("\n")
                        ));
                    }
                }
            }
            hint
        } else {
            String::new()
        }
    } else {
        String::new()
    }
}
