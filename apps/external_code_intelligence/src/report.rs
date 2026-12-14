use std::fmt::Write as _;

use crate::scanner::{IntelligenceIndex, RepoReport};

pub fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn push_str_array(out: &mut String, items: &[String], indent: &str) {
    if items.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "\n{indent}  \"{}\"", escape_json(item));
    }
    let _ = write!(out, "\n{indent}]");
}

fn push_repo_json(out: &mut String, r: &RepoReport) {
    out.push_str("    {\n");
    let _ = writeln!(out, "      \"name\": \"{}\",", escape_json(&r.name));
    let _ = writeln!(out, "      \"path\": \"{}\",", escape_json(&r.path));
    match &r.git_head {
        Some(sha) => {
            let _ = writeln!(out, "      \"git_head\": \"{}\",", escape_json(sha));
        }
        None => out.push_str("      \"git_head\": null,\n"),
    }
    let _ = writeln!(out, "      \"cargo_manifests\": {},", r.cargo_manifests);
    match &r.root_package {
        Some(p) => {
            let _ = writeln!(out, "      \"root_package\": \"{}\",", escape_json(p));
        }
        None => out.push_str("      \"root_package\": null,\n"),
    }
    match &r.root_version {
        Some(v) => {
            let _ = writeln!(out, "      \"root_version\": \"{}\",", escape_json(v));
        }
        None => out.push_str("      \"root_version\": null,\n"),
    }
    match &r.edition {
        Some(e) => {
            let _ = writeln!(out, "      \"edition\": \"{}\",", escape_json(e));
        }
        None => out.push_str("      \"edition\": null,\n"),
    }
    let _ = writeln!(out, "      \"rs_files_scanned\": {},", r.rs_files_scanned);
    let _ = writeln!(out, "      \"skipped_oversized_files\": {},", r.skipped_oversized_files);
    let _ = writeln!(out, "      \"skipped_symlinks\": {},", r.skipped_symlinks);
    let _ = writeln!(out, "      \"truncated_file_cap\": {},", r.truncated_file_cap);
    let _ = writeln!(out, "      \"total_lines\": {},", r.total_lines);
    let _ = writeln!(out, "      \"code_lines\": {},", r.code_lines);
    let _ = writeln!(out, "      \"comment_lines\": {},", r.comment_lines);
    let _ = writeln!(out, "      \"pub_traits\": {},", r.pub_traits);
    let _ = writeln!(out, "      \"pub_structs\": {},", r.pub_structs);
    let _ = writeln!(out, "      \"pub_enums\": {},", r.pub_enums);
    let _ = writeln!(out, "      \"pub_fns\": {},", r.pub_fns);
    let _ = writeln!(out, "      \"pub_async_fns\": {},", r.pub_async_fns);
    let _ = writeln!(out, "      \"test_fns\": {},", r.test_fns);
    let _ = writeln!(out, "      \"unsafe_occurrences\": {},", r.unsafe_occurrences);

    out.push_str("      \"workspace_members\": ");
    push_str_array(out, &r.workspace_members, "      ");
    out.push_str(",\n");

    out.push_str("      \"unique_dependencies\": ");
    push_str_array(out, &r.unique_dependencies, "      ");
    out.push_str(",\n");

    out.push_str("      \"sample_traits\": ");
    push_str_array(out, &r.sample_traits, "      ");
    out.push_str(",\n");

    out.push_str("      \"sample_structs\": ");
    push_str_array(out, &r.sample_structs, "      ");
    out.push_str(",\n");

    out.push_str("      \"domain_scores\": {\n");
    let len = r.domain_scores.len();
    for (idx, (dom, score)) in r.domain_scores.iter().enumerate() {
        let comma = if idx + 1 < len { "," } else { "" };
        let _ = writeln!(out, "        \"{}\": {}{}", escape_json(dom), score, comma);
    }
    out.push_str("      }\n");
    out.push_str("    }");
}

pub fn to_json(idx: &IntelligenceIndex) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    let _ = writeln!(out, "  \"scan_root\": \"{}\",", escape_json(&idx.scan_root));
    let _ = writeln!(out, "  \"total_repos\": {},", idx.total_repos);
    let _ = writeln!(out, "  \"total_rs_files\": {},", idx.total_rs_files);
    let _ = writeln!(out, "  \"total_code_lines\": {},", idx.total_code_lines);
    out.push_str("  \"repos\": [\n");
    for (i, repo) in idx.repos.iter().enumerate() {
        push_repo_json(&mut out, repo);
        if i + 1 < idx.repos.len() {
            out.push_str(",\n");
        } else {
            out.push('\n');
        }
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

pub fn to_markdown(idx: &IntelligenceIndex) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# External Rust AI Framework Intelligence Summary\n");
    let _ = writeln!(md, "- Scan Root: `{}`", idx.scan_root);
    let _ = writeln!(md, "- Repositories Scanned: {}", idx.total_repos);
    let _ = writeln!(md, "- Total `.rs` Files Scanned: {}", idx.total_rs_files);
    let _ = writeln!(md, "- Total Rust Code Lines: {}\n", idx.total_code_lines);

    md.push_str("## Structural Inventory\n\n");
    md.push_str("| Repository | Git HEAD | Cargo.toml | `.rs` Files | Code Lines | `pub trait` | `pub struct` | `#[test]` | `unsafe` | Unique Deps |\n");
    md.push_str("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for r in &idx.repos {
        let sha = r.git_head.as_deref().unwrap_or("-");
        let _ = writeln!(
            md,
            "| `{}` | `{}` | {} | {} | {} | {} | {} | {} | {} | {} |",
            r.name,
            sha,
            r.cargo_manifests,
            r.rs_files_scanned,
            r.code_lines,
            r.pub_traits,
            r.pub_structs,
            r.test_fns,
            r.unsafe_occurrences,
            r.unique_dependencies.len()
        );
    }

    md.push_str("\n## Domain Signal Density (Hits Across Source Files)\n\n");
    for r in &idx.repos {
        let _ = writeln!(md, "### `{}`\n", r.name);
        let _ = writeln!(
            md,
            "- Sample traits: {}",
            if r.sample_traits.is_empty() {
                "none".to_string()
            } else {
                r.sample_traits.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")
            }
        );
        let top_domains: Vec<String> = r
            .domain_scores
            .iter()
            .filter(|(_, v)| **v > 0)
            .map(|(k, v)| format!("`{k}`: {v}"))
            .collect();
        let _ = writeln!(md, "- Domain signals: {}\n", top_domains.join(", "));
    }
    md
}
