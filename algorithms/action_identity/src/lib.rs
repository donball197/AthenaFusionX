use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionIdentityInput<'a> {
    ReadFile { path: &'a str },
    ReadFunction { path: &'a str, function_name: &'a str },
    ReadFileChunk { path: &'a str, start_line: usize, max_lines: usize },
    SearchCode { path: &'a str, query: &'a str },
    SearchMemory { query: &'a str },
    WriteFile { path: &'a str, content: &'a str },
    DiffPatch { path: &'a str, search: &'a str, replace: &'a str },
    ReplaceLines {
        path: &'a str,
        start_line: usize,
        end_line: usize,
        replacement: &'a str,
    },
    PatchFunction { path: &'a str, function_name: &'a str, new_body: &'a str },
    SynthesizeReport { output_path: &'a str },
    ExecuteCommand { command: &'a str },
    Halt { reasoning: &'a str },
}

pub fn action_key(input: ActionIdentityInput<'_>) -> String {
    match input {
        ActionIdentityInput::ReadFile { path } => format!("read_file:{}", path),
        ActionIdentityInput::ReadFunction { path, function_name } => {
            format!("read_function:{}:{}", path, function_name)
        }
        ActionIdentityInput::ReadFileChunk {
            path,
            start_line,
            max_lines,
        } => format!("read_file_chunk:{}:{}:{}", path, start_line, max_lines),
        ActionIdentityInput::SearchCode { path, query } => {
            format!("search_code:{}:{}", path, query)
        }
        ActionIdentityInput::SearchMemory { query } => {
            format!("search_memory:{}", query)
        }
        ActionIdentityInput::WriteFile { path, content } => {
            format!("write_file:{}:{:016x}", path, hash_value(content))
        }
        ActionIdentityInput::DiffPatch {
            path,
            search,
            replace,
        } => format!(
            "diff_patch:{}:{:016x}",
            path,
            hash_diff_patch(search, replace)
        ),
        ActionIdentityInput::ReplaceLines {
            path,
            start_line,
            end_line,
            replacement,
        } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            start_line.hash(&mut h);
            end_line.hash(&mut h);
            replacement.hash(&mut h);
            format!(
                "replace_lines:{}:{}-{}:{:016x}",
                path,
                start_line,
                end_line,
                h.finish()
            )
        }
        ActionIdentityInput::PatchFunction {
            path,
            function_name,
            new_body,
        } => format!(
            "patch_function:{}:{}:{:016x}",
            path,
            function_name,
            hash_value(new_body)
        ),
        ActionIdentityInput::SynthesizeReport { output_path } => {
            format!("synthesize_report:{}", output_path)
        }
        ActionIdentityInput::ExecuteCommand { command } => {
            format!("execute_command:{}", command.trim())
        }
        ActionIdentityInput::Halt { reasoning } => {
            format!("halt:{:016x}", hash_value(reasoning))
        }
    }
}

fn hash_diff_patch(search: &str, replace: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let norm = |s: &str, out: &mut std::collections::hash_map::DefaultHasher| {
        for line in s.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
                continue;
            }
            let code = t.split('#').next().unwrap_or(t).trim_end();
            if !code.is_empty() {
                code.hash(out);
            }
        }
    };
    norm(search, &mut h);
    "|".hash(&mut h);
    norm(replace, &mut h);
    h.finish()
}

fn hash_value(value: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_chunk_identities() {
        let a = action_key(ActionIdentityInput::ReadFile { path: "a.rs" });
        assert_eq!(a, "read_file:a.rs");
        assert_eq!(
            action_key(ActionIdentityInput::ReadFileChunk {
                path: "src/lib.rs",
                start_line: 42,
                max_lines: 10,
            }),
            "read_file_chunk:src/lib.rs:42:10"
        );
    }

    #[test]
    fn diff_patch_and_replace_lines_identities() {
        let d1 = action_key(ActionIdentityInput::DiffPatch {
            path: "a.py",
            search: "x = 1",
            replace: "# c1
x = 2
",
        });
        let d2 = action_key(ActionIdentityInput::DiffPatch {
            path: "a.py",
            search: "x = 1  ",
            replace: "
# c2
x = 2  # ok
",
        });
        assert_eq!(d1, d2);
        let r1 = action_key(ActionIdentityInput::ReplaceLines {
            path: "a.rs",
            start_line: 1,
            end_line: 2,
            replacement: "a",
        });
        let r2 = action_key(ActionIdentityInput::ReplaceLines {
            path: "a.rs",
            start_line: 1,
            end_line: 2,
            replacement: "b",
        });
        assert_ne!(r1, r2);
    }

    #[test]
    fn halt_identity_tracks_reasoning() {
        let h1 = action_key(ActionIdentityInput::Halt { reasoning: "a" });
        let h2 = action_key(ActionIdentityInput::Halt { reasoning: "b" });
        assert_ne!(h1, h2);
    }
}
