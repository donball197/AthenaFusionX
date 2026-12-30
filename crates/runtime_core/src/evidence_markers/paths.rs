use super::tag;
use super::{own_evidence, WRITE_OR_PATCH_TAGS};

/// True when `evidence` holds a line-anchored success record for writing `path`:
///   [WRITE_OK] <path>
///   [WRITE_OK] Successfully synthesized and wrote report to <path>
///   [WRITE_NOOP] <path> -- content identical to existing file
/// A no-op means the file already holds exactly the requested content, so the
/// end state the directive asked for is true. It is accepted here only: it is
/// not a mutation (`has_mutation_marker` still rejects it).
pub fn write_path_satisfied(evidence: &str, path: &str) -> bool {
    let target = path.trim();
    let synthesized = format!("Successfully synthesized and wrote report to {}", target);
    evidence.lines().any(|l| {
        if let Some(rest) = l.strip_prefix(tag::WRITE_OK) {
            let rest = rest.trim();
            // Accept exact match OR the shared absolute/relative equivalence,
            // mirroring ReadPathAcquired so the two cannot diverge again.
            rest == target
                || rest == synthesized
                || crate::evidence_paths::paths_equivalent(rest, target)
        } else if let Some(rest) = l.strip_prefix(tag::WRITE_NOOP) {
            let rest = rest.trim();
            let rest = rest
                .strip_suffix("-- content identical to existing file")
                .map(str::trim_end)
                .unwrap_or(rest);
            rest == target || crate::evidence_paths::paths_equivalent(rest, target)
        } else if let Some(rest) = l.strip_prefix(tag::DIFF_PATCH_OK) {
            let rest = rest.trim();
            let p = rest.strip_prefix("Applied changes to ").unwrap_or(rest).trim();
            p == target || crate::evidence_paths::paths_equivalent(p, target)
        } else if let Some(rest) = l.strip_prefix(tag::REPLACE_LINES_OK) {
            let rest = rest.trim();
            let p = rest.rsplit_once(" in ").map(|(_, after)| after).unwrap_or(rest).trim();
            p == target || crate::evidence_paths::paths_equivalent(p, target)
        } else if let Some(rest) = l.strip_prefix(tag::PATCH_FUNCTION_OK) {
            let rest = rest.trim();
            let p = if let Some((_, after)) = rest.rsplit_once(" in ") {
                after.trim()
            } else if let Some((before, _)) = rest.rsplit_once(':') {
                before.trim()
            } else {
                rest
            };
            p == target || crate::evidence_paths::paths_equivalent(p, target)
        } else {
            false
        }
    })
}
/// Successful recon / read / search / command markers.
/// True when `evidence` contains a [SEARCH_CODE_OK] block whose recorded
/// `Query:` field satisfies the `path:term` (or bare `term`) expectation.
///
/// The searched-for term lives in the `Query:` field of the marker header,
/// not in the lines below `MATCHES:`. The executor records the query in the
/// header and may truncate the result body. Matching is scoped to one marker
/// block so an unrelated inherited search cannot satisfy this criterion.
/// A criterion prefix is treated as a workspace-relative search root only
/// when it resembles one (absolute path, contains a separator, or names a
/// known top-level root). This keeps `path:term` parsing unambiguous for
/// terms that themselves contain colons, such as Rust module paths.
pub(crate) fn looks_like_workspace_path(s: &str) -> bool {
    // DOT_ROOT: "." / "./" is the workspace root.
    s == "."
        || s == "./"
        || s.starts_with('/')
        || s.contains('/')
        || matches!(
            s,
            "crates"
                | "bins"
                | "src"
                | "vendor"
                | "apps"
                | "drones"
                | "scripts"
                | "mirror"
                | "algorithms"
                | "docs"
                | "tests"
                | "examples"
                | "benches"
        )
        || looks_like_file_name(s)
}
/// True when `s` is a bare file name of the form `<stem>.<ext>`.
///
/// Search criteria may name a specific file as the search root, e.g.
/// `SEARCH_CHECKED_OK:Cargo.toml:workspace`. That form must be split
/// into path = "Cargo.toml" and term = "workspace"; without this arm,
/// `looks_like_workspace_path("Cargo.toml")` returns false and the
/// entire `"Cargo.toml:workspace"` string is treated as the search
/// term, which no evidence block can ever contain.
///
/// Conservative by design: rejects empty strings and strings
/// containing `:` or whitespace; requires non-empty stem and
/// extension; caps the extension at 8 characters and requires it to
/// be alphanumeric.
pub(super) fn looks_like_file_name(s: &str) -> bool {
    if s.is_empty() || s.contains(':') || s.chars().any(char::is_whitespace) {
        return false;
    }
    match s.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 8
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        }
        None => false,
    }
}
/// Returns true only when one physical READ_FUNCTION_OK marker record
/// identifies the requested path and function together.
///
/// The path comparison uses the shared absolute/workspace-relative
/// equivalence policy. The function name is an exact match. Evidence from
/// separate records must never be combined to satisfy this predicate.
pub fn read_function_marker_satisfies(
    evidence: &str,
    expected_path: &str,
    expected_function: &str,
) -> bool {
    let expected_path = expected_path.trim();
    let expected_function = expected_function.trim();

    if expected_path.is_empty() || expected_function.is_empty() {
        return false;
    }

    evidence.lines().any(|line| {
        let Some(record) = line.trim_start().strip_prefix(tag::READ_FUNCTION_OK) else {
            return false;
        };

        let record = record.trim();
        let Some((record_path, record_function)) = record.rsplit_once(':') else {
            return false;
        };

        crate::evidence_paths::paths_equivalent(record_path.trim(), expected_path)
            && record_function.trim() == expected_function
    })
}
/// Record-scoped, kind-specific patch evidence check.
///
/// Each kind of patch marker has its own wire format emitted by the
/// executor:
///   `[DIFF_PATCH_OK] Applied changes to <path>`
///   `[REPLACE_LINES_OK] Replaced lines N-M in <path>`
///   `[PATCH_FUNCTION_OK] <path>:<fn>` (first line; body carries a
///       human-readable summary referencing the same path/fn)
///   `[PATCH_IDEMPOTENT_OK] <path>:<fn>` (first line; body is
///       "PatchFunction already satisfied; source unchanged.")
///
/// A `PatchPathAcquired { kind: "DIFF_PATCH_OK", .. }` criterion must NOT
/// be satisfied by `[PATCH_FUNCTION_OK]` (or vice versa). Path binding is
/// exact after trim, so an unrelated path that merely *contains* the
/// target is rejected.
pub fn patch_path_satisfied(
    evidence: &str,
    kind: &str,
    path: &str,
    function_name: Option<&str>,
) -> bool {
    fn norm_path(p: &str) -> String {
        let p = p.trim().trim_start_matches("./");
        if let Ok(cwd) = std::env::current_dir() {
            if let Ok(rel) = std::path::Path::new(p).strip_prefix(&cwd) {
                return rel.to_string_lossy().to_string();
            }
        }
        p.to_string()
    }
    let target = norm_path(path);
    if target.is_empty() {
        return false;
    }

    match kind {
        "DIFF_PATCH_OK" => evidence.lines().any(|l| {
            if let Some(rest) = l.strip_prefix(tag::DIFF_PATCH_OK) {
                let rest = rest.trim();
                let path_part = rest.strip_prefix("Applied changes to ").unwrap_or(rest).trim();
                norm_path(path_part) == target
            } else if let Some(rest) = l.strip_prefix(tag::PATCH_IDEMPOTENT_OK) {
                match rest.trim().split_once(':') {
                    Some((rec_path, rec_fn)) => {
                        norm_path(rec_path) == target && rec_fn.trim() == "diff_patch"
                    }
                    None => false,
                }
            } else {
                false
            }
        }),
        "REPLACE_LINES_OK" => evidence.lines().any(|l| {
            if let Some(rest) = l.strip_prefix(tag::REPLACE_LINES_OK) {
                let rest = rest.trim();
                match rest.rfind(" in ") {
                    Some(i) => norm_path(&rest[i + 4..]) == target,
                    None => false,
                }
            } else {
                false
            }
        }),
        "PATCH_FUNCTION_OK" => evidence.lines().any(|l| {
            let rest = if let Some(r) = l.strip_prefix(tag::PATCH_FUNCTION_OK) {
                r
            } else if let Some(r) = l.strip_prefix(tag::PATCH_IDEMPOTENT_OK) {
                r
            } else {
                return false;
            };
            let rest = rest.trim();
            match rest.split_once(':') {
                Some((rec_path, rec_fn)) => {
                    if norm_path(rec_path) != target {
                        return false;
                    }
                    function_name.is_none_or(|f| rec_fn.trim() == f)
                }
                None => false,
            }
        }),
        "ANY_PATCH" => {
            patch_path_satisfied(evidence, "DIFF_PATCH_OK", path, None)
                || patch_path_satisfied(evidence, "REPLACE_LINES_OK", path, None)
                || patch_path_satisfied(evidence, "PATCH_FUNCTION_OK", path, None)
        }
        _ => false,
    }
}
/// PATCH 1a: Returns true if `evidence` contains a successful write marker
/// for a path matching `target_path_substr`. Matches by full path, `/`-suffix,
/// or basename.
///
/// The basename comparison is component-wise, not a raw substring test:
/// target `bar.rs` does NOT match a write of `foobar.rs`, and target
/// `report.md` does NOT match `final_report.md`.
///
/// Basename matching is applied ONLY when the target is itself a bare name.
/// A target carrying directory components must match the written path as a
/// whole (full path or `/`-delimited suffix), so a write of
/// `crates/other/src/foo.rs` does NOT satisfy a required
/// `crates/runtime_core/src/foo.rs`.
pub fn has_artifact_write(evidence: &str, target_path_substr: &str) -> bool {
    let target = target_path_substr.trim().trim_start_matches("./");
    if target.is_empty() {
        return false;
    }
    let target_lower = target.to_lowercase();
    let target_basename = std::path::Path::new(&target_lower)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(&target_lower);

    // Line-anchored marker gate. The prior check used `line_lower.contains(m)`,
    // which matched marker strings anywhere in a line -- including the body of
    // a [READ_OK] whose file content contained a literal "[WRITE_OK] target.md".
    // Requiring the marker at the start of the trimmed line closes that
    // spoofing vector. The SynthesizeReport emission shape
    // ("[WRITE_OK] Successfully synthesized and wrote report to <path>")
    // still starts with "[WRITE_OK]", so it is unaffected.
    let own = own_evidence(evidence);
    for line in own.lines() {
        let raw_trimmed = line.trim_start();
        let has_marker =
            WRITE_OR_PATCH_TAGS.iter().chain(std::iter::once(&tag::PATCH_IDEMPOTENT_OK)).any(|m| {
                raw_trimmed.get(..m.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(m))
            });
        if !has_marker {
            continue;
        }
        let t = raw_trimmed.to_lowercase();
        if path_component_match(&t, &target_lower, target_basename) {
            return true;
        }
    }
    false
}
/// True when `line_lower` contains a path-shaped token that matches the
/// target by full path, `/`-suffix, or (for bare targets) basename.
fn path_component_match(line_lower: &str, target: &str, target_basename: &str) -> bool {
    let mut token = String::new();
    for ch in line_lower.chars().chain(std::iter::once(' ')) {
        let is_path_char =
            ch.is_ascii_alphanumeric() || ch == '/' || ch == '.' || ch == '_' || ch == '-';
        if is_path_char {
            token.push(ch);
        } else if !token.is_empty() {
            if path_token_matches(&token, target, target_basename) {
                return true;
            }
            token.clear();
        }
    }
    false
}
/// Compare one path-shaped token against the target.
fn path_token_matches(token: &str, target: &str, target_basename: &str) -> bool {
    let token = token.trim_end_matches(['.', '/']);
    let token = token.trim_start_matches("./");
    if token.is_empty() {
        return false;
    }
    if token == target {
        return true;
    }
    if token.ends_with(&format!("/{}", target)) {
        return true;
    }
    // Basename equality is sound only when the target is itself a bare
    // name. A target with directory components must match by path, so a
    // same-named file elsewhere cannot stand in for the required artifact.
    if !target.contains('/') {
        let token_basename =
            std::path::Path::new(token).file_name().and_then(|f| f.to_str()).unwrap_or(token);
        return token_basename == target_basename;
    }
    false
}
