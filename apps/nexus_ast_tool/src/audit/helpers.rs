use nexus_ast_tool::polyglot::SecurityFinding;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn find_local_node_bin(orig_path: &Path, bin: &str) -> Option<PathBuf> {
    let mut cur = orig_path.parent();
    for _ in 0..8 {
        let Some(dir) = cur else { break };
        let cand = dir.join("node_modules/.bin").join(bin);
        if cand.exists() {
            return Some(cand);
        }
        cur = dir.parent();
    }
    None
}

pub(super) fn external_lint_with_diag(
    lang_str: &str,
    source: &str,
    orig_path: &Path,
) -> (Option<bool>, String) {
    let (program, mut args, ext): (String, Vec<String>, &str) = match lang_str {
        "PHP" => ("php".into(), vec!["-l".into()], "php"),
        "Python" => (
            "python3".into(),
            vec![
                "-c".into(),
                concat!("import sys; compile(open(sys.argv[1]).read(), ", "sys.argv[1], 'exec')")
                    .into(),
            ],
            "py",
        ),
        "JavaScript" => ("node".into(), vec!["--check".into()], "js"),
        "TypeScript" => {
            let Some(local_tsc) = find_local_node_bin(orig_path, "tsc") else {
                return (None, String::new());
            };
            (
                local_tsc.to_string_lossy().into_owned(),
                vec![
                    "--noEmit".into(),
                    "--experimentalDecorators".into(),
                    "--target".into(),
                    "es2022".into(),
                ],
                "ts",
            )
        }
        _ => return (None, String::new()),
    };

    let tmp_path = orig_path.with_extension(format!("nexus_lint.{ext}"));
    if fs::write(&tmp_path, source).is_err() {
        return (None, String::new());
    }
    let Some(tmp_str) = tmp_path.to_str() else {
        let _ = fs::remove_file(&tmp_path);
        return (None, String::new());
    };
    args.push(tmp_str.to_string());

    let output = Command::new(&program).args(&args).output();
    let _ = fs::remove_file(&tmp_path);
    match output {
        Ok(o) => {
            if o.status.success() {
                (Some(true), String::new())
            } else {
                let err = String::from_utf8_lossy(&o.stderr);
                let out = String::from_utf8_lossy(&o.stdout);
                let txt = if !err.trim().is_empty() { err } else { out };
                let diag: String = txt
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" | ")
                    .chars()
                    .take(240)
                    .collect();
                (Some(false), diag)
            }
        }
        Err(_) => (None, String::new()),
    }
}

pub(super) fn run_project_test_suite(repo_path: &Path) -> Option<bool> {
    println!(
        "==> [Test Suite Gate] Auto-detecting project test harness in {}...",
        repo_path.display()
    );

    let (program, args): (&str, Vec<&str>) = if repo_path.join("Cargo.toml").exists() {
        ("cargo", vec!["test", "--color", "never"])
    } else if repo_path.join("phpunit.xml").exists() || repo_path.join("phpunit.xml.dist").exists()
    {
        ("vendor/bin/phpunit", vec![])
    } else if repo_path.join("pytest.ini").exists()
        || (repo_path.join("tests").exists() && repo_path.join("requirements.txt").exists())
    {
        ("pytest", vec![])
    } else if repo_path.join("go.mod").exists() {
        ("go", vec!["test", "./..."])
    } else if repo_path.join("package.json").exists() {
        ("npm", vec!["test", "--", "--passWithNoTests"])
    } else {
        println!(
            "    [ℹ️ Test Harness] No standard test harness detected (Cargo, PHPUnit, PyTest, Jest). Skipping."
        );
        return None;
    };

    println!("    [🧪 Running] {} {}", program, args.join(" "));
    let output = Command::new(program).args(&args).current_dir(repo_path).output();

    match output {
        Ok(o) => {
            if o.status.success() {
                println!("    [✅ Test Suite Passed] 0 regressions detected.");
                Some(true)
            } else {
                let err_msg = String::from_utf8_lossy(&o.stderr);
                println!(
                    "    [❌ Test Suite Failed]\n{}",
                    err_msg.lines().take(10).collect::<Vec<_>>().join("\n")
                );
                Some(false)
            }
        }
        Err(e) => {
            println!("    [⚠️ Test Execution Skipped] Could not run {}: {}", program, e);
            None
        }
    }
}

pub(super) fn resolve_anchor(source: &str, finding: &SecurityFinding) -> Option<(usize, usize)> {
    let lines: Vec<&str> = source.lines().collect();
    let stored_start = finding.sink_start_line.saturating_sub(1);
    let stored_end = finding.sink_end_line.saturating_sub(1);

    if stored_end < lines.len()
        && lines[stored_start..=stored_end].join("\n") == finding.patch_snippet
    {
        return Some((stored_start, stored_end));
    }

    let snippet_lines = finding.patch_snippet.lines().count().max(1);
    if snippet_lines > lines.len() {
        return None;
    }
    let expected = finding.sink_start_line;
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    for i in 0..=(lines.len() - snippet_lines) {
        let end = i + snippet_lines - 1;
        if lines[i..=end].join("\n") == finding.patch_snippet {
            candidates.push(((i + 1).abs_diff(expected), i));
        }
    }
    let min_dist = candidates.iter().map(|(d, _)| *d).min()?;
    let best: Vec<usize> =
        candidates.iter().filter(|(d, _)| *d == min_dist).map(|(_, i)| *i).collect();
    match best.as_slice() {
        [only] => Some((*only, *only + snippet_lines - 1)),
        _ => None,
    }
}

pub(super) fn extract_query_var(sink_text: &str) -> Option<String> {
    let markers = ["mysqli_query(", "mysqli_multi_query(", "->query(", "->multi_query("];
    let start = markers.iter().find_map(|m| sink_text.find(m).map(|i| i + m.len()))?;
    let bytes = sink_text.as_bytes();
    let mut depth = 1i32;
    let mut end = None;
    for (i, &b) in bytes[start..].iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let args = &sink_text[start..end?];
    let last = args.rsplit(',').next()?.trim();
    if last.starts_with('$')
        && last.len() > 1
        && last[1..].chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        Some(last.to_string())
    } else {
        None
    }
}

pub(super) fn format_with_indentation(patch_text: &str, target_line: &str) -> String {
    let indent = target_line.chars().take_while(|c| c.is_whitespace()).collect::<String>();
    if indent.is_empty() {
        return patch_text.to_string();
    }

    let mut formatted_lines = Vec::new();
    for line in patch_text.lines() {
        if line.trim().is_empty() {
            formatted_lines.push(String::new());
        } else if line.starts_with(&indent) {
            formatted_lines.push(line.to_string());
        } else {
            formatted_lines.push(format!("{}{}", indent, line.trim_start()));
        }
    }
    formatted_lines.join("\n")
}

/// PoC verdicts block promotion unless NEXUS_POC_MODE=advisory.
pub(super) fn poc_strict_mode() -> bool {
    std::env::var("NEXUS_POC_MODE").map_or(true, |v| v != "advisory")
}
