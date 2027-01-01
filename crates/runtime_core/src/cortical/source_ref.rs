//! Language-agnostic source reference extraction and resolution.
//!
//! Resolves source files referenced in a mission/objective (direct slash paths,
//! extension-split dotted paths like `src.config.zig`, module/namespace paths
//! like `glm53_flash.vision` or `runtime_core::cortical::path_grounding`, bare
//! filenames like `vision.py`, and monorepo subproject suffixes) so the
//! cortical loop can enforce reading referenced modules before generating or
//! mutating code.

use std::collections::HashSet;
use std::path::{Component, Path};

const SOURCE_EXTS: &[&str] = &[
    "rs", "py", "pyi", "ts", "tsx", "js", "jsx", "mjs", "cjs", "zig", "go", "c", "h", "cpp", "hpp",
    "cc", "hh", "java", "kt", "kts", "swift", "rb", "lua", "sh", "bash", "toml", "json", "yaml",
    "yml", "svelte", "vue", "mts", "cts",
];

const MODULE_EXTS: &[&str] =
    &["py", "pyi", "rs", "ts", "tsx", "js", "jsx", "zig", "go", "java", "kt", "swift", "rb", "lua"];

const CODE_OR_TEST_EXTS: &[&str] = &[
    "rs", "py", "pyi", "ts", "tsx", "js", "jsx", "mjs", "cjs", "zig", "go", "c", "h", "cpp", "hpp",
    "cc", "hh", "java", "kt", "kts", "swift", "rb", "lua", "sh", "bash", "svelte", "vue", "mts",
    "cts",
];

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "dist",
    "build",
    ".cargo",
    ".svelte-kit",
    ".lazarus",
    "attic",
    ".athena",
    ".nexus_debug",
    ".nexus_memory",
    ".patch_backups",
    ".athena_vision_audit_backups",
];

const MAX_WALK_DEPTH: usize = 7;
const MAX_REFERENCED_SOURCES: usize = 8;

pub(crate) fn is_code_or_test_path(path: &str) -> bool {
    let lower = path.trim().trim_matches(['`', '"', '\'']).to_ascii_lowercase();
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    CODE_OR_TEST_EXTS.contains(&ext)
}

/// Restrict extraction to the current node's own directive so inherited lineage
/// logs or sibling DAG instructions cannot inject unrelated file references.
pub(crate) fn scope_node_objective(objective: &str) -> &str {
    let markers = [
        "\nLINEAGE CONTEXT:",
        "\nROOT DIRECTIVE CONTEXT:",
        "\nMANDATORY NODE SUCCESS CRITERIA:",
        "\n[NODE PHASE]",
        "\n[CONFORMANCE",
        "\n[WRITE_CONFORMANCE_FAILED]",
    ];
    let cutoff = markers.iter().filter_map(|m| objective.find(m)).min().unwrap_or(objective.len());
    &objective[..cutoff]
}

fn clean_token(raw: &str) -> Option<String> {
    let mut s = raw;
    loop {
        let next = s
            .trim_start_matches(|c: char| {
                matches!(c, '`' | '\'' | '"' | '(' | '[' | '{' | '<' | ',' | ';')
            })
            .trim_end_matches(|c: char| {
                matches!(
                    c,
                    '`' | '\'' | '"' | ')' | ']' | '}' | '>' | ',' | ';' | '!' | '?' | '.' | ':'
                )
            });
        if next.len() == s.len() {
            break;
        }
        s = next;
    }

    if s.len() < 3 {
        return None;
    }
    if s.starts_with('-')
        || s.starts_with('$')
        || s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("file://")
        || s.starts_with("mailto:")
    {
        return None;
    }

    // Strip `#L123` or `#L10-L20` anchors.
    if let Some(idx) = s.find("#L") {
        let tail = &s[idx + 2..];
        if tail.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            s = &s[..idx];
        }
    }

    // Strip `:42`, `:42:10`, `:42-60` suffixes (without disturbing `::`).
    if let Some(colon_idx) = s.rfind(':') {
        let prev_is_colon = colon_idx > 0 && s.as_bytes()[colon_idx - 1] == b':';
        if !prev_is_colon {
            let suffix = &s[colon_idx + 1..];
            if !suffix.is_empty()
                && suffix.chars().next().is_some_and(|c| c.is_ascii_digit())
                && suffix.chars().all(|c| c.is_ascii_digit() || c == ':' || c == '-')
            {
                s = &s[..colon_idx];
                if let Some(second_colon) = s.rfind(':') {
                    let prev2 = second_colon > 0 && s.as_bytes()[second_colon - 1] == b':';
                    let suf2 = &s[second_colon + 1..];
                    if !prev2 && !suf2.is_empty() && suf2.chars().all(|c| c.is_ascii_digit()) {
                        s = &s[..second_colon];
                    }
                }
            }
        }
    }

    let normalized = s.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    if trimmed.len() < 3 {
        return None;
    }
    if trimmed.contains("..") && trimmed.split('/').any(|seg| seg == "..") {
        return None;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '_' || c == '-') {
        return None;
    }
    Some(trimmed.to_string())
}

fn strip_workspace_prefix(tok: &str, workspace: &Path) -> Option<String> {
    if !tok.starts_with('/') {
        return Some(tok.to_string());
    }
    let tok_path = Path::new(tok);
    if let Ok(rel) = tok_path.strip_prefix(workspace) {
        return rel.to_str().map(|s| s.trim_start_matches("./").to_string());
    }
    if let (Ok(canon_ws), Ok(canon_tok)) = (workspace.canonicalize(), tok_path.canonicalize()) {
        if let Ok(rel) = canon_tok.strip_prefix(&canon_ws) {
            return rel.to_str().map(|s| s.trim_start_matches("./").to_string());
        }
    }
    None
}

fn is_skipped_dir_name(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
        || name.starts_with('.')
        || name.ends_with(".bak")
        || name.contains(".bak-")
}

fn is_readable_text_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 1024];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    let slice = &buf[..n];
    if slice.contains(&0) {
        return false;
    }
    match std::str::from_utf8(slice) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

fn has_skipped_dir_component(rel_path: &Path) -> bool {
    rel_path.parent().is_some_and(|parent| {
        parent.components().any(|c| match c {
            Component::Normal(s) => s.to_str().is_some_and(is_skipped_dir_name),
            _ => false,
        })
    })
}

fn is_safe_workspace_file(workspace: &Path, rel: &str) -> bool {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        || has_skipped_dir_component(rel_path)
    {
        return false;
    }
    let full = workspace.join(rel_path);
    let Ok(meta) = std::fs::symlink_metadata(&full) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        let Ok(ws_canon) = workspace.canonicalize() else {
            return false;
        };
        let Ok(target_canon) = full.canonicalize() else {
            return false;
        };
        return target_canon.starts_with(&ws_canon)
            && target_canon.is_file()
            && is_readable_text_file(&target_canon);
    }
    meta.is_file() && is_readable_text_file(&full)
}

fn collect_workspace_files(workspace: &Path, max_depth: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(workspace.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if ft.is_dir() {
                if depth < max_depth && !is_skipped_dir_name(name) {
                    stack.push((entry.path(), depth + 1));
                }
            } else if ft.is_file() {
                if let Ok(rel) = entry.path().strip_prefix(workspace) {
                    if let Some(rel_str) = rel.to_str() {
                        out.push(rel_str.replace('\\', "/"));
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn disambiguate_by_context(matches: &[&str], context_roots: &[String]) -> Option<String> {
    if matches.len() == 1 {
        return Some(matches[0].to_string());
    }
    if matches.is_empty() || context_roots.is_empty() {
        return None;
    }
    let scoped: Vec<&str> = matches
        .iter()
        .copied()
        .filter(|m| {
            context_roots
                .iter()
                .any(|root| *m == root.as_str() || m.starts_with(&format!("{}/", root)))
        })
        .collect();
    if scoped.len() == 1 {
        Some(scoped[0].to_string())
    } else {
        None
    }
}

fn resolve_suffix_candidate(
    candidate: &str,
    workspace: &Path,
    files: &[String],
    context_roots: &[String],
) -> Option<String> {
    if is_safe_workspace_file(workspace, candidate) {
        return Some(candidate.to_string());
    }
    let suffix = format!("/{}", candidate);
    let matches: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|f| *f == candidate || f.ends_with(&suffix))
        .collect();
    disambiguate_by_context(&matches, context_roots)
}

fn try_module_candidates(
    segs: &[&str],
    workspace: &Path,
    files: &[String],
    context_roots: &[String],
) -> Option<String> {
    if segs.is_empty() {
        return None;
    }
    if !segs
        .iter()
        .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    {
        return None;
    }
    if !segs.iter().any(|s| s.chars().any(|c| c.is_ascii_alphabetic())) {
        return None;
    }

    let base = segs.join("/");
    for ext in MODULE_EXTS {
        let cand = format!("{}.{}", base, ext);
        if let Some(hit) = resolve_suffix_candidate(&cand, workspace, files, context_roots) {
            return Some(hit);
        }
    }
    for index_name in ["__init__.py", "mod.rs", "index.ts", "index.js"] {
        let cand = format!("{}/{}", base, index_name);
        if let Some(hit) = resolve_suffix_candidate(&cand, workspace, files, context_roots) {
            return Some(hit);
        }
    }
    None
}

fn resolve_token(
    raw_tok: &str,
    workspace: &Path,
    files: &[String],
    context_roots: &[String],
) -> Option<String> {
    let cleaned = clean_token(raw_tok)?;
    let tok = strip_workspace_prefix(&cleaned, workspace)?;
    if tok.is_empty() {
        return None;
    }

    // Strategy 1: Direct slash path (`crates/foo/bar.rs`, `glm53_flash/vision`, etc.).
    if tok.contains('/') {
        let trimmed = tok.trim_end_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        if is_safe_workspace_file(workspace, trimmed) {
            return Some(trimmed.to_string());
        }
        if !trimmed.rsplit('/').next().unwrap_or("").contains('.') {
            for ext in MODULE_EXTS {
                let cand = format!("{}.{}", trimmed, ext);
                if is_safe_workspace_file(workspace, &cand) {
                    return Some(cand);
                }
            }
            for index_name in ["__init__.py", "mod.rs", "index.ts", "index.js"] {
                let cand = format!("{}/{}", trimmed, index_name);
                if is_safe_workspace_file(workspace, &cand) {
                    return Some(cand);
                }
            }
        }
        // Fallback: monorepo-prefixed slash path (e.g. `glm53_flash/vision.py`
        // under `glm-5.3-flash-from-scratch/glm53_flash/vision.py`).
        if let Some(hit) = resolve_suffix_candidate(trimmed, workspace, files, context_roots) {
            return Some(hit);
        }
        return None;
    }

    // Strategy 2: Extension-split dotted path (`src.config.zig` -> `src/config.zig`).
    if tok.contains('.') && !tok.contains("::") {
        let parts: Vec<&str> = tok.split('.').collect();
        if parts.len() >= 3 {
            let ext = parts[parts.len() - 1];
            if SOURCE_EXTS.contains(&ext)
                && parts[..parts.len() - 1].iter().all(|p| {
                    !p.is_empty()
                        && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                })
            {
                let cand = format!("{}.{}", parts[..parts.len() - 1].join("/"), ext);
                if let Some(hit) = resolve_suffix_candidate(&cand, workspace, files, context_roots)
                {
                    return Some(hit);
                }
            }
        }
    }

    // Strategy 3: Module / namespace hierarchy (`pkg.sub.mod`, `pkg.sub.Symbol`,
    // `runtime_core::cortical::path_grounding`, `crate::config::Settings`).
    if tok.contains("::") {
        let stripped = tok
            .strip_prefix("crate::")
            .or_else(|| tok.strip_prefix("super::"))
            .or_else(|| tok.strip_prefix("self::"))
            .unwrap_or(&tok);
        let segs: Vec<&str> = stripped.split("::").collect();
        if segs.len() >= 2 {
            if let Some(hit) = try_module_candidates(&segs, workspace, files, context_roots) {
                return Some(hit);
            }
            if segs.len() >= 3 {
                if let Some(hit) =
                    try_module_candidates(&segs[..segs.len() - 1], workspace, files, context_roots)
                {
                    return Some(hit);
                }
            }
            // Rust crate shortcut: `runtime_core::cortical::path_grounding` -> `crates/runtime_core/src/cortical/path_grounding.rs`
            let crate_src_cand = format!("crates/{}/src/{}", segs[0], segs[1..].join("/"));
            {
                let ext = "rs";
                let c = format!("{}.{}", crate_src_cand, ext);
                if is_safe_workspace_file(workspace, &c) {
                    return Some(c);
                }
                let mod_c = format!("{}/mod.rs", crate_src_cand);
                if is_safe_workspace_file(workspace, &mod_c) {
                    return Some(mod_c);
                }
            }
        }
        return None;
    }

    if tok.contains('.') {
        let parts: Vec<&str> = tok.split('.').collect();
        // Strategy 4: Bare filename (`vision.py`, `write_gate.rs`, `config.zig`).
        if parts.len() == 2 && SOURCE_EXTS.contains(&parts[1]) {
            let matches: Vec<&str> = files
                .iter()
                .map(String::as_str)
                .filter(|f| Path::new(f).file_name().and_then(|n| n.to_str()) == Some(tok.as_str()))
                .collect();
            return disambiguate_by_context(&matches, context_roots);
        }

        // Strategy 3b & 5: Dotted module (`glm53_flash.vision` or `glm53_flash.vision.VisionEmbed`).
        if parts.len() >= 2 {
            if let Some(hit) = try_module_candidates(&parts, workspace, files, context_roots) {
                return Some(hit);
            }
            if parts.len() >= 3 {
                if let Some(hit) = try_module_candidates(
                    &parts[..parts.len() - 1],
                    workspace,
                    files,
                    context_roots,
                ) {
                    return Some(hit);
                }
            }
        }
    }

    None
}

/// Resolve a single module/path token (e.g. `glm53_flash.tokenizer`) to a safe
/// workspace-relative file path using `target_paths` for monorepo disambiguation.
pub(crate) fn resolve_reference_path_in_dir(
    token: &str,
    workspace: &Path,
    target_paths: &[String],
) -> Option<String> {
    let mut context_roots: Vec<String> = Vec::new();
    let mut add_root = |path_like: &str| {
        let norm = path_like.trim().trim_start_matches("./");
        if let Some((first, _)) = norm.split_once('/') {
            if !first.is_empty() && !context_roots.iter().any(|r| r == first) {
                context_roots.push(first.to_string());
            }
        }
    };
    for t in target_paths {
        add_root(t);
    }
    if let Some(cleaned) = clean_token(token) {
        if let Some(rel) = strip_workspace_prefix(&cleaned, workspace) {
            add_root(&rel);
        }
    }
    let files = collect_workspace_files(workspace, MAX_WALK_DEPTH);
    resolve_token(token, workspace, &files, &context_roots)
}

pub(crate) fn resolve_reference_path(token: &str, target_paths: &[String]) -> Option<String> {
    resolve_reference_path_in_dir(token, Path::new("."), target_paths)
}

fn resolve_relative_module(base_dir: &Path, rel_no_ext: &str, workspace: &Path) -> Option<String> {
    let mut cleaned = base_dir.to_path_buf();
    for seg in rel_no_ext.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            cleaned.pop();
        } else {
            cleaned.push(seg);
        }
    }
    let rel = cleaned.to_string_lossy().replace('\\', "/");
    let rel = rel.trim_start_matches("./");
    if is_safe_workspace_file(workspace, rel) {
        return Some(rel.to_string());
    }
    for ext in MODULE_EXTS {
        let cand = if rel.is_empty() {
            continue;
        } else {
            format!("{}.{}", rel, ext)
        };
        if is_safe_workspace_file(workspace, &cand) {
            return Some(cand);
        }
    }
    for idx_name in ["__init__.py", "mod.rs", "index.ts", "index.tsx", "index.js"] {
        let cand =
            if rel.is_empty() { idx_name.to_string() } else { format!("{}/{}", rel, idx_name) };
        if is_safe_workspace_file(workspace, &cand) {
            return Some(cand);
        }
    }
    None
}

fn read_bodies_for_sources(evidence: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_body = String::new();
    for line in evidence.lines() {
        let ts = line.trim_start();
        if let Some(rest) = ts.strip_prefix(crate::evidence_markers::tag::READ_OK) {
            if let Some(p) = cur_path.take() {
                blocks.push((p, std::mem::take(&mut cur_body)));
            }
            let p = rest.trim();
            if !p.is_empty() {
                cur_path = Some(p.to_string());
            }
            continue;
        }
        if let Some(p) = crate::evidence_markers::parse_read_chunk_path(ts) {
            if let Some(prev) = cur_path.take() {
                blocks.push((prev, std::mem::take(&mut cur_body)));
            }
            cur_path = Some(p.to_string());
            continue;
        }
        if cur_path.is_some()
            && (ts.starts_with("=== END FILE ===")
                || ts.starts_with(crate::evidence_markers::tag::CONTENT_TRUNCATED_PREFIX)
                || ts.starts_with(crate::evidence_markers::tag::WRITE_OK)
                || ts.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                || ts.starts_with(crate::evidence_markers::tag::CMD_OK)
                || ts.starts_with(crate::evidence_markers::tag::DAG_LINEAGE_PREFIX)
                || ts.starts_with(crate::evidence_markers::tag::NODE_PHASE))
        {
            if let Some(p) = cur_path.take() {
                blocks.push((p, std::mem::take(&mut cur_body)));
            }
            continue;
        }
        if cur_path.is_some() {
            cur_body.push_str(line);
            cur_body.push('\n');
        }
    }
    if let Some(p) = cur_path.take() {
        blocks.push((p, cur_body));
    }
    blocks
}

fn extract_one_hop_local_imports(
    src_path: &str,
    body: &str,
    workspace: &Path,
    files: &[String],
    context_roots: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let src_dir = Path::new(src_path).parent().unwrap_or_else(|| Path::new(""));
    for raw_line in body.lines().take(200) {
        let t = raw_line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        // Python: `from .tasks import ...` / `from ..pkg.mod import ...` / `from pkg.mod import ...`
        if let Some(rest) = t.strip_prefix("from ") {
            let mod_spec = rest.split_whitespace().next().unwrap_or("");
            if mod_spec.starts_with('.') {
                let dots = mod_spec.chars().take_while(|c| *c == '.').count();
                let tail = &mod_spec[dots..];
                let mut rel_dir = src_dir.to_path_buf();
                for _ in 1..dots {
                    rel_dir.pop();
                }
                let sub = tail.replace('.', "/");
                if let Some(hit) = resolve_relative_module(&rel_dir, &sub, workspace) {
                    if !out.contains(&hit) {
                        out.push(hit);
                    }
                }
            } else if mod_spec.contains('.') {
                if let Some(hit) = resolve_token(mod_spec, workspace, files, context_roots) {
                    if !out.contains(&hit) {
                        out.push(hit);
                    }
                }
            } else if !mod_spec.is_empty()
                && mod_spec.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                let suffix = format!("/{}/__init__.py", mod_spec);
                let exact = format!("{}/__init__.py", mod_spec);
                let hit = context_roots
                    .iter()
                    .map(|r| format!("{}/{}/__init__.py", r.trim_end_matches('/'), mod_spec))
                    .find(|c| is_safe_workspace_file(workspace, c))
                    .or_else(|| {
                        files
                            .iter()
                            .find(|f| *f == &exact || f.ends_with(&suffix))
                            .filter(|c| is_safe_workspace_file(workspace, c))
                            .cloned()
                    });
                if let Some(hit) = hit {
                    if !out.contains(&hit) {
                        out.push(hit);
                    }
                }
            }
        } else if let Some(rest) = t.strip_prefix("mod ") {
            // Rust: `mod foo;`
            let name = rest.trim_end_matches(';').trim();
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                if let Some(hit) = resolve_relative_module(src_dir, name, workspace) {
                    if !out.contains(&hit) {
                        out.push(hit);
                    }
                }
            }
        } else if t.contains("from './")
            || t.contains("from '../")
            || t.contains("from \x22./")
            || t.contains("from \x22../")
            || t.contains("require('./")
            || t.contains("require('../")
        {
            for quote in ['\'', '"'] {
                let mut s = t;
                while let Some(pos) = s.find(quote) {
                    let after = &s[pos + 1..];
                    if let Some(end) = after.find(quote) {
                        let cand = &after[..end];
                        if cand.starts_with("./") || cand.starts_with("../") {
                            if let Some(hit) = resolve_relative_module(src_dir, cand, workspace) {
                                if !out.contains(&hit) {
                                    out.push(hit);
                                }
                            }
                        }
                        s = &after[end + 1..];
                    } else {
                        break;
                    }
                }
            }
        }
    }
    out
}

/// Extract existing workspace source files referenced in `objective`, excluding
/// deliverable targets that are being created from scratch or have already been
/// written/tested as test deliverables.
pub(crate) fn extract_referenced_sources_in_dir(
    objective: &str,
    workspace: &Path,
    exclude_targets: &[String],
    evidence: &str,
) -> Vec<String> {
    let scoped = scope_node_objective(objective);
    if scoped.trim().is_empty() {
        return Vec::new();
    }

    let raw_tokens: Vec<&str> = scoped.split_whitespace().collect();

    let mut context_roots: Vec<String> = Vec::new();
    let mut add_root = |path_like: &str| {
        let norm = path_like.trim().trim_start_matches("./");
        if let Some((first, _)) = norm.split_once('/') {
            if !first.is_empty() && !context_roots.iter().any(|r| r == first) {
                context_roots.push(first.to_string());
            }
        }
    };
    for t in exclude_targets {
        add_root(t);
    }
    for raw in &raw_tokens {
        if let Some(tok) = clean_token(raw) {
            if let Some(rel) = strip_workspace_prefix(&tok, workspace) {
                add_root(&rel);
            }
        }
    }

    let files = collect_workspace_files(workspace, MAX_WALK_DEPTH);
    let mut seen: HashSet<String> = HashSet::new();
    let mut resolved = Vec::new();

    for raw in raw_tokens {
        let Some(candidate) = resolve_token(raw, workspace, &files, &context_roots) else {
            continue;
        };
        let is_excluded_target =
            exclude_targets.iter().any(|t| crate::evidence_paths::paths_equivalent(t, &candidate));
        if is_excluded_target {
            let test_target = crate::cortical::python_conformance::is_python_test_file(&candidate)
                || candidate.to_ascii_lowercase().contains("test_");
            let already_mutated = crate::evidence_markers::has_artifact_write(evidence, &candidate);
            if test_target || already_mutated || !is_safe_workspace_file(workspace, &candidate) {
                continue;
            }
        }
        if seen.insert(candidate.clone()) {
            resolved.push(candidate);
            if resolved.len() >= MAX_REFERENCED_SOURCES {
                break;
            }
        }
    }

    if !evidence.is_empty() && resolved.len() < MAX_REFERENCED_SOURCES {
        let initial = resolved.clone();
        let bodies = read_bodies_for_sources(evidence);
        for src in &initial {
            for (b_path, b_body) in &bodies {
                if crate::evidence_paths::paths_equivalent(b_path, src) {
                    for dep in extract_one_hop_local_imports(
                        b_path,
                        b_body,
                        workspace,
                        &files,
                        &context_roots,
                    ) {
                        let is_excluded_target = exclude_targets
                            .iter()
                            .any(|t| crate::evidence_paths::paths_equivalent(t, &dep));
                        let test_dep =
                            crate::cortical::python_conformance::is_python_test_file(&dep);
                        if !is_excluded_target && !test_dep && seen.insert(dep.clone()) {
                            resolved.push(dep);
                            if resolved.len() >= MAX_REFERENCED_SOURCES {
                                return resolved;
                            }
                        }
                    }
                }
            }
        }
    }

    resolved
}

/// True when `evidence` contains a real read (`[READ_OK]`, `[READ_CHUNK_OK]`,
/// or confirmed absence) for `expected`, ignoring literal markers inside read bodies.
pub(crate) fn source_read_satisfied(evidence: &str, expected: &str) -> bool {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let mut last_read: Option<usize> = None;
    let mut last_mut: Option<usize> = None;
    for (idx, line) in clean.lines().enumerate() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
            if crate::evidence_paths::paths_equivalent(rest, expected) {
                last_read = Some(idx);
            }
        } else if let Some(p) = crate::evidence_markers::parse_read_chunk_path(t) {
            if crate::evidence_paths::paths_equivalent(p, expected) {
                last_read = Some(idx);
            }
        } else if let Some(rest) = t
            .strip_prefix(crate::evidence_markers::tag::ACTION_FAILED)
            .and_then(|r| r.strip_prefix(" path="))
        {
            let path_part = rest.split(" OS rejected action").next().unwrap_or("");
            if crate::evidence_paths::paths_equivalent(path_part, expected)
                && crate::evidence_paths::is_confirmed_absence(rest)
            {
                last_read = Some(idx);
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::WRITE_OK) {
            let r = rest.trim();
            let p =
                r.strip_prefix("Successfully synthesized and wrote report to ").unwrap_or(r).trim();
            if crate::evidence_paths::paths_equivalent(p, expected) {
                last_mut = Some(idx);
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::DIFF_PATCH_OK) {
            let r = rest.trim();
            let p = r.strip_prefix("Applied changes to ").unwrap_or(r).trim();
            if crate::evidence_paths::paths_equivalent(p, expected) {
                last_mut = Some(idx);
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::REPLACE_LINES_OK) {
            let r = rest.trim();
            let p = r.rfind(" in ").map_or("", |i| r[i + 4..].trim());
            if !p.is_empty() && crate::evidence_paths::paths_equivalent(p, expected) {
                last_mut = Some(idx);
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
            let p = rest.trim().split_once(':').map_or("", |(p, _)| p.trim());
            if !p.is_empty() && crate::evidence_paths::paths_equivalent(p, expected) {
                last_mut = Some(idx);
            }
        }
    }
    last_read.is_some_and(|r| last_mut.is_none_or(|m| r > m))
}

/// Referenced source files that have not yet been fully read in `evidence`.
pub(crate) fn unread_referenced_sources_in_dir(
    objective: &str,
    workspace: &Path,
    target_paths: &[String],
    evidence: &str,
    coverage_current_path: Option<&str>,
    has_open_coverage_gap: bool,
) -> Vec<String> {
    extract_referenced_sources_in_dir(objective, workspace, target_paths, evidence)
        .into_iter()
        .filter(|p| {
            // Phantom guard: a referenced path that does not exist on
            // disk cannot be read.  Demanding a read of a nonexistent
            // file produces an unsatisfiable gate deadlock.  This does
            // NOT weaken the read-before-mutation gate for files that
            // do exist — those are still required to be read first.
            if !workspace.join(p).is_file() {
                return false;
            }
            let gap_open_here = has_open_coverage_gap
                && coverage_current_path
                    .is_some_and(|cur| crate::evidence_paths::paths_equivalent(cur, p));
            gap_open_here || !source_read_satisfied(evidence, p)
        })
        .collect()
}

pub(crate) fn unread_referenced_sources(
    objective: &str,
    target_paths: &[String],
    evidence: &str,
    coverage_current_path: Option<&str>,
    has_open_coverage_gap: bool,
) -> Vec<String> {
    unread_referenced_sources_in_dir(
        objective,
        Path::new("."),
        target_paths,
        evidence,
        coverage_current_path,
        has_open_coverage_gap,
    )
}

pub(crate) fn is_live_unread_read_strategy(
    active_strategy: &str,
    evidence: &str,
    coverage_current_path: Option<&str>,
    coverage_gaps_closed: bool,
) -> bool {
    active_strategy
        .strip_prefix("read_file:")
        .or_else(|| active_strategy.strip_prefix("read_file_chunk:"))
        .is_some_and(|rest| {
            let p = rest.split_whitespace().next().unwrap_or("").trim();
            !p.is_empty()
                && (!source_read_satisfied(evidence, p)
                    || (!coverage_gaps_closed
                        && coverage_current_path
                            .is_some_and(|cur| crate::evidence_paths::paths_equivalent(cur, p))))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn touch(root: &Path, rel: &str) {
        let full = root.join(rel);
        if let Some(p) = full.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(full, "// placeholder\n").unwrap();
    }

    #[test]
    fn resolves_all_five_strategies_cleanly() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "crates/runtime_core/src/cortical/path_grounding.rs");
        touch(ws, "src/config.zig");
        touch(ws, "glm-5.3-flash-from-scratch/glm53_flash/vision.py");
        touch(ws, "glm-5.3-flash-from-scratch/glm53_flash/rope.py");
        touch(ws, "pkg/unique_helper.ts");

        let obj = "Test `crates/runtime_core/src/cortical/path_grounding.rs:42`, `src.config.zig`, \
                   `glm53_flash.vision.VisionPatchEmbed`, `runtime_core::cortical::path_grounding`, \
                   and `unique_helper.ts` while writing tests to glm-5.3-flash-from-scratch/tests/test_unit.py \
                   for `rope.py`.";
        let targets = vec!["glm-5.3-flash-from-scratch/tests/test_unit.py".to_string()];
        let refs = extract_referenced_sources_in_dir(obj, ws, &targets, "");
        assert!(
            refs.contains(&"crates/runtime_core/src/cortical/path_grounding.rs".to_string()),
            "{refs:?}"
        );
        assert!(refs.contains(&"src/config.zig".to_string()), "{refs:?}");
        assert!(
            refs.contains(&"glm-5.3-flash-from-scratch/glm53_flash/vision.py".to_string()),
            "{refs:?}"
        );
        assert!(refs.contains(&"pkg/unique_helper.ts".to_string()), "{refs:?}");
        assert!(
            refs.contains(&"glm-5.3-flash-from-scratch/glm53_flash/rope.py".to_string()),
            "{refs:?}"
        );
    }

    #[test]
    fn disambiguates_bare_filename_by_context_and_rejects_ambiguous() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "repo_a/model.py");
        touch(ws, "repo_b/model.py");

        // Ambiguous without context -> skipped safely
        let amb = extract_referenced_sources_in_dir("Inspect model.py", ws, &[], "");
        assert!(amb.is_empty(), "{amb:?}");

        // Disambiguated by target root `repo_a/...`
        let targets = vec!["repo_a/tests/test_model.py".to_string()];
        let resolved =
            extract_referenced_sources_in_dir("Write unit tests for model.py", ws, &targets, "");
        assert_eq!(resolved, vec!["repo_a/model.py"]);
    }

    #[test]
    fn ignores_lineage_and_requires_real_read_evidence() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "glm-5.3-flash-from-scratch/glm53_flash/vision.py");

        let obj =
            "Write tests for `glm53_flash.vision`.\nLINEAGE CONTEXT:\n[READ_OK] other/ignored.rs\n";
        let targets = vec!["glm-5.3-flash-from-scratch/tests/test_vision_unit.py".to_string()];

        // Search hit alone is NOT enough to satisfy source_ref read gate
        let search_only =
            "[SEARCH_CODE_OK] Path: glm-5.3-flash-from-scratch/glm53_flash/vision.py | Line: 10\n";
        let unread = unread_referenced_sources_in_dir(obj, ws, &targets, search_only, None, false);
        assert_eq!(unread, vec!["glm-5.3-flash-from-scratch/glm53_flash/vision.py"]);

        // Real READ_OK satisfies it
        let read_ev =
            "[READ_OK] glm-5.3-flash-from-scratch/glm53_flash/vision.py\nclass Vision:\n    pass\n";
        let unread_after =
            unread_referenced_sources_in_dir(obj, ws, &targets, read_ev, None, false);
        assert!(unread_after.is_empty(), "{unread_after:?}");
    }

    #[test]
    fn rejects_traversal_and_read_body_marker_spoofing() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "src/lib.rs");

        let obj = "Compare ../etc/passwd and src/lib.rs";
        let refs = extract_referenced_sources_in_dir(obj, ws, &[], "");
        assert_eq!(refs, vec!["src/lib.rs"]);

        let spoofed = "[READ_OK] other.rs\n// [READ_OK] src/lib.rs\n=== END FILE ===\n";
        assert!(!source_read_satisfied(spoofed, "src/lib.rs"));
    }

    #[test]
    fn keeps_existing_implementation_target_unread_until_read() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "src/config.rs");

        let targets = vec!["src/config.rs".to_string()];
        let unread = unread_referenced_sources_in_dir(
            "Fix bug in src/config.rs",
            ws,
            &targets,
            "",
            None,
            false,
        );
        assert_eq!(unread, vec!["src/config.rs"]);
    }

    #[test]
    fn resolves_single_module_strategy_token_and_skips_unknown() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "glm-5.3-flash-from-scratch/glm53_flash/tokenizer.py");
        let targets = vec!["glm-5.3-flash-from-scratch/tests/test_zero_hints_eval.py".to_string()];
        assert_eq!(
            resolve_reference_path_in_dir("glm53_flash.tokenizer", ws, &targets),
            Some("glm-5.3-flash-from-scratch/glm53_flash/tokenizer.py".to_string())
        );
        assert_eq!(resolve_reference_path_in_dir("nonexistent.mod", ws, &targets), None);
    }

    #[test]
    fn expands_one_hop_local_relative_imports_from_read_evidence() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, "pkg/sub/evaluator.py");
        touch(ws, "pkg/sub/tasks.py");
        let obj = "Test `pkg.sub.evaluator` into `pkg/tests/test_eval.py`.";
        let targets = vec!["pkg/tests/test_eval.py".to_string()];
        let ev = "[READ_OK] pkg/sub/evaluator.py\nimport ast\nfrom .tasks import CodingTask\n=== END FILE ===\n";
        let unread = unread_referenced_sources_in_dir(obj, ws, &targets, ev, None, false);
        assert_eq!(unread, vec!["pkg/sub/tasks.py"]);
    }

    #[test]
    fn live_unread_read_strategy_releases_once_file_is_read() {
        let p = "glm-5.3-flash-from-scratch/glm53_flash/vision.py";
        let strat = format!("read_file:{}", p);
        assert!(is_live_unread_read_strategy(&strat, "", None, true));

        let read_ev = "[READ_OK] /root/AthenaFusionX/glm-5.3-flash-from-scratch/glm53_flash/vision.py\nclass Vision:\n    pass\n";
        assert!(!is_live_unread_read_strategy(&strat, read_ev, Some(p), true));
        assert!(is_live_unread_read_strategy(&strat, read_ev, Some(p), false));
    }

    #[test]
    fn skips_venv_and_target_paths_in_is_safe_workspace_file() {
        let dir = TempDir::new().unwrap();
        let ws = dir.path();
        touch(ws, ".venv/bin/activate");
        touch(ws, "target/debug/bin");
        touch(ws, "pkg/src/lib.rs");
        assert!(!is_safe_workspace_file(ws, ".venv/bin/activate"));
        assert!(!is_safe_workspace_file(ws, "target/debug/bin"));
        assert!(is_safe_workspace_file(ws, "pkg/src/lib.rs"));
    }

    #[test]
    fn source_read_satisfied_requires_read_after_mutation() {
        let stale = "[READ_OK] tmp/cfg.toml\n[WRITE_OK] tmp/cfg.toml\n";
        assert!(!source_read_satisfied(stale, "tmp/cfg.toml"));
        let fresh = format!("{}[READ_OK] tmp/cfg.toml\n", stale);
        assert!(source_read_satisfied(&fresh, "tmp/cfg.toml"));
    }
}
