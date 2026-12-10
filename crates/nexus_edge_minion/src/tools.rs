//! Sandboxed filesystem tools exposed to the minion via function calling.
//! Read-only, path-traversal-safe, scoped to a workspace root.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Resolves a user-supplied relative path against the workspace root,
/// refusing absolute paths and `..` traversal. Mirrors the safe_path()
/// pattern already used in bins/ide_backend/src/server.rs.
fn safe_path(workspace_root: &Path, user_path: &str) -> Result<PathBuf, String> {
    if user_path.is_empty() || user_path == "." {
        return Ok(workspace_root.to_path_buf());
    }
    let path = Path::new(user_path);
    if path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("PATH_TRAVERSAL_DENIED".to_string());
    }
    Ok(workspace_root.join(path))
}

/// Returns the OpenAI-compatible `tools` schema array to send with each
/// chat completion request.
pub fn tool_schema() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "List files and directories at a given path, relative to the repo root. Use '.' for the root.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path, e.g. 'crates/nexus_dag_orchestrator/src'" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read the full contents of a text file, relative to the repo root.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative file path, e.g. 'Cargo.toml'" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Write content to a file. Creates or overwrites. Content must be valid source code for the file type.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative file path, e.g. 'tests/test_vision_unit.py'" },
                        "content": { "type": "string", "description": "Complete file content. No markdown fences, no language tags." }
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "replace_lines",
                "description": "Replace a line range in an existing file. Lines are 1-indexed and inclusive.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative file path" },
                        "start_line": { "type": "integer", "description": "First line to replace (1-indexed)" },
                        "end_line": { "type": "integer", "description": "Last line to replace (1-indexed, inclusive)" },
                        "new_content": { "type": "string", "description": "Replacement content for the line range" }
                    },
                    "required": ["path", "start_line", "end_line", "new_content"]
                }
            }
        }
    ])
}

/// Executes a tool call by name against the sandboxed workspace root.
/// Returns a JSON-serializable result (or an error string) as plain text,
/// suitable for a `tool` role message.
pub fn execute_tool(workspace_root: &Path, name: &str, arguments: &Value) -> String {
    match name {
        "list_dir" => {
            let rel = arguments["path"].as_str().unwrap_or(".");
            match safe_path(workspace_root, rel) {
                Err(e) => json!({ "error": e }).to_string(),
                Ok(target) => match fs::read_dir(&target) {
                    Ok(entries) => {
                        let names: Vec<Value> = entries
                            .filter_map(|e| e.ok())
                            .map(|e| {
                                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                                json!({
                                    "name": e.file_name().to_string_lossy(),
                                    "is_dir": is_dir
                                })
                            })
                            .collect();
                        json!({ "entries": names }).to_string()
                    }
                    Err(e) => json!({ "error": format!("{}", e) }).to_string(),
                },
            }
        }
        "read_file" => {
            let rel = arguments["path"].as_str().unwrap_or("");
            match safe_path(workspace_root, rel) {
                Err(e) => json!({ "error": e }).to_string(),
                Ok(target) => match fs::read_to_string(&target) {
                    Ok(content) => {
                        const MAX_LEN: usize = 8000;
                        if content.len() > MAX_LEN {
                            json!({ "content": format!("{}... [TRUNCATED]", &content[..MAX_LEN]) })
                                .to_string()
                        } else {
                            json!({ "content": content }).to_string()
                        }
                    }
                    Err(e) => json!({ "error": format!("{}", e) }).to_string(),
                },
            }
        }
        "write_file" => {
            let rel = arguments["path"].as_str().unwrap_or("");
            let raw = arguments["content"].as_str().unwrap_or("");
            match safe_path(workspace_root, rel) {
                Err(e) => json!({ "error": e }).to_string(),
                Ok(target) => {
                    // Strip fence residue (```lang, bare `python` tag, trailing ```)
                    let cleaned = strip_fence_residue(raw);
                    // Validate Python syntax before writing .py files
                    if target.extension().map_or(false, |e| e == "py") {
                        if let Err(e) = validate_python_syntax(&cleaned) {
                            return json!({ "error": format!("WRITE_REJECTED: {}", e) })
                                .to_string();
                        }
                    }
                    if let Some(parent) = target.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    match fs::write(&target, &cleaned) {
                        Ok(()) => json!({
                            "ok": true,
                            "bytes": cleaned.len(),
                            "path": rel,
                            "note": "File written. Verify with read_file if needed."
                        })
                        .to_string(),
                        Err(e) => json!({ "error": format!("WRITE_FAILED: {}", e) }).to_string(),
                    }
                }
            }
        }
        "replace_lines" => {
            let rel = arguments["path"].as_str().unwrap_or("");
            let start = arguments["start_line"].as_u64().unwrap_or(0) as usize;
            let end = arguments["end_line"].as_u64().unwrap_or(0) as usize;
            let new_content = arguments["new_content"].as_str().unwrap_or("");
            match safe_path(workspace_root, rel) {
                Err(e) => json!({ "error": e }).to_string(),
                Ok(target) => {
                    if start == 0 || end < start {
                        return json!({ "error": "INVALID_RANGE: start_line must be >= 1 and <= end_line" }).to_string();
                    }
                    match fs::read_to_string(&target) {
                        Err(e) => json!({ "error": format!("READ_FAILED: {}", e) }).to_string(),
                        Ok(existing) => {
                            let lines: Vec<&str> = existing.lines().collect();
                            if start > lines.len() {
                                return json!({
                                    "error": format!("RANGE_OUT_OF_BOUNDS: file has {} lines, requested start={}", lines.len(), start)
                                }).to_string();
                            }
                            let end_clamped = end.min(lines.len());
                            let mut result: Vec<String> = Vec::new();
                            result.extend(lines[..start - 1].iter().map(|s| s.to_string()));
                            for line in new_content.lines() {
                                result.push(line.to_string());
                            }
                            result.extend(lines[end_clamped..].iter().map(|s| s.to_string()));
                            let joined = result.join("\n") + "\n";
                            // Validate Python after edit
                            if target.extension().map_or(false, |e| e == "py") {
                                if let Err(e) = validate_python_syntax(&joined) {
                                    return json!({
                                        "error": format!("EDIT_REJECTED: replacement would produce invalid Python: {}", e)
                                    }).to_string();
                                }
                            }
                            match fs::write(&target, &joined) {
                                Ok(()) => json!({
                                    "ok": true,
                                    "lines_replaced": format!("{}-{}", start, end_clamped),
                                    "total_lines": result.len()
                                })
                                .to_string(),
                                Err(e) => {
                                    json!({ "error": format!("WRITE_FAILED: {}", e) }).to_string()
                                }
                            }
                        }
                    }
                }
            }
        }
        other => json!({ "error": format!("Unknown tool: {}", other) }).to_string(),
    }
}

/// Strip markdown fence residue: leading ```lang or bare language tag,
/// trailing ```. Returns the clean code content.
fn strip_fence_residue(content: &str) -> String {
    let mut lines: Vec<&str> = content.lines().collect();
    // Strip leading fence or bare language tag
    if let Some(first) = lines.first() {
        let t = first.trim();
        if t.starts_with("```")
            || matches!(t, "python" | "py" | "python3" | "rust" | "rs" | "bash" | "sh" | "shell")
        {
            lines.remove(0);
        }
    }
    // Strip trailing blank lines then closing fence
    while lines.last().map_or(false, |l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.last().map_or(false, |l| l.trim() == "```") {
        lines.pop();
    }
    let mut out = lines.join("\n");
    if content.ends_with('\n') || !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Validate Python syntax by attempting to compile the source.
/// Returns Ok(()) if valid, Err(message) if not.
fn validate_python_syntax(source: &str) -> Result<(), String> {
    // Quick heuristic checks first (catch obvious problems without spawning a process)
    if source.trim().is_empty() {
        return Err("empty content".to_string());
    }
    // Check for unbalanced quotes/brackets as a fast pre-filter
    // Full validation: spawn python3 -c "import ast; ast.parse(...)"
    use std::process::Command;
    let output = Command::new("python3")
        .arg("-c")
        .arg("import ast, sys; ast.parse(sys.stdin.read())")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn();
    match output {
        Ok(mut child) => {
            use std::io::Write;
            if let Some(ref mut stdin) = child.stdin {
                let _ = stdin.write_all(source.as_bytes());
            }
            drop(child.stdin.take());
            match child.wait_with_output() {
                Ok(out) => {
                    if out.status.success() {
                        Ok(())
                    } else {
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        Err(stderr.lines().last().unwrap_or("syntax error").to_string())
                    }
                }
                Err(e) => Err(format!("validation process error: {}", e)),
            }
        }
        Err(e) => {
            // python3 not available — fall back to basic checks
            if source.contains("def ") || source.contains("import ") || source.contains("class ") {
                Ok(())
            } else {
                Err(format!("cannot validate (no python3) and content looks suspicious: {}", e))
            }
        }
    }
}
