//! Deterministic cognitive strategy algorithms.
//!
//! This crate deliberately has no dependency on runtime_core.
//! It decides WHAT strategy follows from an already-classified directive.
//! It does not execute actions, authorize mutations, select providers,
//! perform HTTP calls, or bypass ActionGate/completion verification.

/// Inputs supplied by the runtime after shared objective parsing.
///
/// The runtime owns the shared parsing primitives because they are also
/// consumed by completion/planner/task-manager code. This algorithm owns
/// the deterministic precedence decision.
#[derive(Debug, Clone, Default)]
pub struct DirectiveInputs {
    pub problem: String,
    pub problem_lower: String,

    pub has_explicit_success_criterion: bool,
    pub search_memory_explicit: bool,

    /// Exact source file selected for bounded structural analysis.
    /// None means this directive is not a deterministic structural-source task.
    pub structural_analysis_target: Option<String>,

    pub read_targets: Vec<String>,
    pub required_command: Option<String>,

    pub lineage_inherit_only: bool,
    pub host_observation: bool,
}

/// Deterministic directive-to-strategy compiler.
///
/// `Some(...)` means the directive contains enough deterministic information
/// that the probabilistic hypothesis generator should not guess a strategy.
/// `None` means the caller should fall through to probabilistic generation.
pub struct DirectiveStrategyCompiler;

impl DirectiveStrategyCompiler {
    pub fn compile(input: &DirectiveInputs) -> Option<Vec<String>> {
        let problem = input.problem.as_str();
        let problem_lower = input.problem_lower.as_str();

        // Explicit native SearchMemory directive.
        if input.search_memory_explicit {
            return Some(vec![format!("search_memory:{}", problem.trim())]);
        }

        // Compound directives instructing reads of named source/test files
        // without explicit READ_OK targets must NOT lock Turn 1 onto
        // write_file: or execute_command:.
        let compound_unread_prereqs = Self::has_compound_unread_prereqs(input, problem_lower);

        if let Some(hyps) =
            Self::compile_explicit_write(input, problem, problem_lower, compound_unread_prereqs)
        {
            return Some(hyps);
        }

        // READ_FUNCTION_OK remains more specific than READ_OK.
        if let Some(target) = Self::marker_value(problem, "READ_FUNCTION_OK:") {
            if target.contains(':') {
                return Some(vec![format!("read_function:{}", target)]);
            }
        }

        // Structural analysis prefers bounded source discovery over pagination.
        if let Some(path) = input.structural_analysis_target.as_deref() {
            if !input.has_explicit_success_criterion
                && input.read_targets.is_empty()
                && input.required_command.is_none()
            {
                return Some(vec![format!("search_code:{}:fn", path)]);
            }
        }

        // Deterministic READ_OK planning.
        if !input.read_targets.is_empty() {
            return Some(Self::compile_read_targets_plan(problem, &input.read_targets));
        }

        // Deterministic standalone SEARCH_CODE_OK.
        if let Some(hyps) = Self::compile_standalone_search_code(problem) {
            return Some(hyps);
        }

        // Deterministic standalone SEARCH_MEMORY_OK.
        if let Some(term) = Self::marker_value(problem, "SEARCH_MEMORY_OK:") {
            return Some(vec![format!("search_memory:{}", term)]);
        }

        // Deterministic standalone WRITE_OK.
        if !compound_unread_prereqs {
            if let Some(target) = Self::marker_value(problem, "WRITE_OK:") {
                return Some(vec![format!("write_file:{}", target)]);
            }
        }

        // Imperative patch target takes precedence over verification command.
        if let Some((path, function)) = Self::extract_patch_target(problem, problem_lower) {
            return Some(Self::patch_strategies(&path, &function));
        }

        // Explicit command (only without unread/uncreated prerequisites).
        let compound_write_prereq = Self::has_word(problem_lower, "create")
            || Self::has_word(problem_lower, "write")
            || problem_lower.contains("WRITE_OK:")
            || problem_lower.contains("write_ok:");
        if let Some(cmd) = &input.required_command {
            if !compound_unread_prereqs && !compound_write_prereq {
                return Some(vec![format!("execute_command:{}", cmd)]);
            }
        }

        // PATCH_FUNCTION_OK and legacy imperative patch_function fallback.
        if let Some(hyps) = Self::compile_patch_ok_or_legacy(problem, problem_lower) {
            return Some(hyps);
        }

        // DIFF_PATCH_OK.
        if let Some(target) = Self::marker_value(problem, "DIFF_PATCH_OK:") {
            return Some(vec![format!("diff_patch:{}", target)]);
        }

        // Lineage inheritance is a deterministic halt/report strategy.
        if input.lineage_inherit_only || problem_lower.contains("lineage mode: inherit_only") {
            return Some(vec![
                "halt:report inherited host observations from DAG lineage".to_string()
            ]);
        }

        // Host observations are deterministic physical operations.
        if input.host_observation {
            return Some(vec!["execute_command:uptime; df -h /; free -m".to_string()]);
        }

        None
    }

    fn marker_value<'a>(problem: &'a str, marker: &str) -> Option<&'a str> {
        let pos = problem.find(marker)?;
        let remainder = &problem[pos + marker.len()..];
        let val = remainder.lines().next().unwrap_or("").trim().trim_matches('`').trim_matches('"');
        (!val.is_empty()).then_some(val)
    }

    fn find_code_path(problem: &str) -> &str {
        problem
            .split_whitespace()
            .map(|tok| {
                tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '.' && c != '_')
            })
            .find(|tok| {
                tok.contains('/')
                    && (tok.ends_with(".rs")
                        || tok.ends_with(".py")
                        || tok.ends_with(".js")
                        || tok.ends_with(".ts")
                        || tok.ends_with(".php"))
            })
            .unwrap_or("")
    }

    fn has_compound_unread_prereqs(input: &DirectiveInputs, problem_lower: &str) -> bool {
        input.read_targets.is_empty()
            && (Self::has_word(problem_lower, "read")
                || Self::has_word(problem_lower, "inspect")
                || Self::has_word(problem_lower, "examine"))
            && (problem_lower.contains(".py")
                || problem_lower.contains(".rs")
                || problem_lower.contains(".ts")
                || problem_lower.contains(".js"))
    }

    fn compile_explicit_write(
        input: &DirectiveInputs,
        problem: &str,
        problem_lower: &str,
        compound_unread_prereqs: bool,
    ) -> Option<Vec<String>> {
        if !input.read_targets.is_empty()
            || compound_unread_prereqs
            || !(problem_lower.contains("write_file")
                || problem_lower.contains("use write_file")
                || problem_lower.contains("create "))
            || problem_lower.contains("read-only")
            || problem_lower.contains("audit only")
        {
            return None;
        }

        if let Some(pos) = problem.find("WRITE_OK:") {
            let first = problem[pos + "WRITE_OK:".len()..]
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .next()
                .unwrap_or("");
            let clean = first
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '.' && c != '_');
            if !clean.is_empty() {
                return Some(vec![format!("write_file:{}", clean)]);
            }
        }

        for token in problem.split_whitespace() {
            let clean = token
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '.' && c != '_');
            if clean.contains('.')
                && (clean.ends_with(".rs")
                    || clean.ends_with(".md")
                    || clean.ends_with(".json")
                    || clean.ends_with(".txt"))
            {
                return Some(vec![format!("write_file:{}", clean)]);
            }
        }
        None
    }

    fn compile_read_targets_plan(problem: &str, read_targets: &[String]) -> Vec<String> {
        let mut hyps = Vec::new();
        if let Some(term) = Self::marker_value(problem, "SEARCH_MEMORY_OK:") {
            hyps.push(format!("search_memory:{}", term));
        }
        if let Some(query) = Self::marker_value(problem, "SEARCH_CODE_OK:") {
            let search_path = std::path::Path::new(&read_targets[0])
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| ".".to_string());
            hyps.push(format!("search_code:{}:{}", search_path, query));
        }
        for target in read_targets {
            hyps.push(format!("read_file:{}", target));
        }
        hyps
    }

    fn compile_standalone_search_code(problem: &str) -> Option<Vec<String>> {
        let line = Self::marker_value(problem, "SEARCH_CODE_OK:")?;
        // Absolute path: /path/to/dir:term
        if let Some(stripped) = line.strip_prefix('/') {
            if let Some(colon) = stripped.find(':') {
                let search_path = format!("/{}", &stripped[..colon]);
                let term = stripped[colon + 1..].trim();
                if !term.is_empty() {
                    return Some(vec![format!("search_code:{}:{}", search_path, term)]);
                }
            }
        }
        // Workspace-relative path: vendor/external_repo:Cargo.toml
        if let Some(colon) = line.rfind(':') {
            let maybe_path = &line[..colon];
            let maybe_term = line[colon + 1..].trim();
            if maybe_path.contains('/') && !maybe_term.is_empty() {
                return Some(vec![format!("search_code:{}:{}", maybe_path, maybe_term)]);
            }
        }
        Some(vec![format!("search_code:crates/runtime_core/src:{}", line)])
    }

    fn compile_patch_ok_or_legacy(problem: &str, problem_lower: &str) -> Option<Vec<String>> {
        if let Some(target) = Self::marker_value(problem, "PATCH_FUNCTION_OK:") {
            if target.contains(':') {
                return Some(Self::patch_strategies_from_target(target));
            }
            let path = Self::find_code_path(problem);
            if !path.is_empty() {
                return Some(Self::patch_strategies(path, target));
            }
        }

        if problem_lower.contains("patch_function") {
            let path = Self::find_code_path(problem);
            if !path.is_empty() {
                let words: Vec<&str> = problem.split_whitespace().collect();
                let mut func = "";
                for (i, word) in words.iter().enumerate() {
                    let wl = word.to_lowercase();
                    if (wl == "update" || wl == "function" || wl == "patch") && i + 1 < words.len()
                    {
                        let candidate =
                            words[i + 1].trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
                        if !candidate.is_empty()
                            && candidate != "so"
                            && candidate != "to"
                            && candidate != "the"
                            && !candidate.contains('/')
                        {
                            func = candidate;
                            break;
                        }
                    }
                }
                if !func.is_empty() {
                    return Some(Self::patch_strategies(path, func));
                }
            }
        }
        None
    }

    fn has_word(lower: &str, word: &str) -> bool {
        lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|tok| tok == word)
    }

    /// B (multi-strategy patch targets): a patch target must never lock the
    /// cognition graph into a single hypothesis. Index 0 keeps the original
    /// patch_function strategy (and therefore the deterministic 0.51 turn-1
    /// tiebreak); indices 1.. are competing strategies that keep the node
    /// alive when the patch target proves unaddressable.
    fn patch_strategies(path: &str, function: &str) -> Vec<String> {
        vec![
            format!("patch_function:{}:{}", path, function),
            format!("read_file:{}", path),
            format!("replace_lines:{}", path),
        ]
    }

    /// Split a compound `path:function` target (PATCH_FUNCTION_OK form).
    fn patch_strategies_from_target(target: &str) -> Vec<String> {
        let mut parts = target.splitn(2, ':');
        let path = parts.next().unwrap_or("").trim();
        let function = parts.next().unwrap_or("").trim();

        if function.is_empty() {
            vec![format!("patch_function:{}", target)]
        } else {
            Self::patch_strategies(path, function)
        }
    }

    fn extract_patch_target(problem: &str, problem_lower: &str) -> Option<(String, String)> {
        let has_patch_verb = problem_lower.contains("patch_function")
            || problem_lower.contains("patch `")
            || problem_lower.contains("patch the")
            || problem_lower.contains("patch function");

        if !has_patch_verb {
            return None;
        }

        let path = problem
            .split_whitespace()
            .map(|tok| {
                tok.trim_matches(|c: char| {
                    !c.is_alphanumeric() && c != '/' && c != '.' && c != '_' && c != '-'
                })
            })
            .find(|tok| {
                tok.contains('/')
                    && (tok.ends_with(".rs")
                        || tok.ends_with(".py")
                        || tok.ends_with(".js")
                        || tok.ends_with(".ts")
                        || tok.ends_with(".php"))
            })?;

        let words: Vec<&str> = problem.split_whitespace().collect();

        for (i, word) in words.iter().enumerate() {
            let normalized =
                word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_').to_lowercase();

            if normalized == "function" && i + 1 < words.len() {
                let candidate =
                    words[i + 1].trim_matches(|c: char| !c.is_alphanumeric() && c != '_');

                if !candidate.is_empty()
                    && candidate.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    return Some((path.to_string(), candidate.to_string()));
                }
            }
        }

        for (i, word) in words.iter().enumerate() {
            let normalized =
                word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_').to_lowercase();

            if normalized == "patch" && i + 1 < words.len() {
                let candidate =
                    words[i + 1].trim_matches(|c: char| !c.is_alphanumeric() && c != '_');

                if !candidate.is_empty()
                    && candidate.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && candidate != "the"
                    && candidate != "function"
                    && candidate != "so"
                    && candidate != "to"
                {
                    return Some((path.to_string(), candidate.to_string()));
                }
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(problem: &str) -> DirectiveInputs {
        DirectiveInputs {
            problem: problem.to_string(),
            problem_lower: problem.to_lowercase(),
            ..Default::default()
        }
    }

    #[test]
    fn search_code_relative_path_binds_exactly() {
        let i = input("SEARCH_CODE_OK:vendor/external_repo:Cargo.toml");
        let out = DirectiveStrategyCompiler::compile(&i).unwrap();
        assert_eq!(out, vec!["search_code:vendor/external_repo:Cargo.toml"]);
    }

    #[test]
    fn search_code_absolute_path_binds_exactly() {
        let i = input("SEARCH_CODE_OK:/root/AthenaFusionX/vendor/external_repo:Cargo.toml");
        let out = DirectiveStrategyCompiler::compile(&i).unwrap();
        assert_eq!(out, vec!["search_code:/root/AthenaFusionX/vendor/external_repo:Cargo.toml"]);
    }

    #[test]
    fn structural_analysis_prefers_search() {
        let mut i = input("Audit cortical_loop.rs and summarize its structure");

        i.structural_analysis_target = Some("crates/runtime_core/src/cortical_loop.rs".into());

        let out = DirectiveStrategyCompiler::compile(&i).unwrap();

        assert_eq!(out, vec!["search_code:crates/runtime_core/src/cortical_loop.rs:fn",]);
    }

    #[test]
    fn explicit_read_beats_structural_analysis() {
        let mut i = input("READ_OK:a.rs");

        i.structural_analysis_target = Some("a.rs".into());
        i.read_targets = vec!["a.rs".into()];

        let out = DirectiveStrategyCompiler::compile(&i).unwrap();

        assert_eq!(out, vec!["read_file:a.rs"]);
    }

    #[test]
    fn read_targets_preserve_order() {
        let mut i = input("READ_OK:a\nREAD_OK:b\nREAD_OK:c");
        i.read_targets = vec!["a".into(), "b".into(), "c".into()];

        let out = DirectiveStrategyCompiler::compile(&i).unwrap();

        assert_eq!(out, vec!["read_file:a", "read_file:b", "read_file:c"]);
    }

    #[test]
    fn patch_precedes_explicit_verification_command() {
        let i = input(
            "patch function foo in apps/math_utils/src/lib.rs; \
             execute `cargo test -p math_utils`",
        );

        let out = DirectiveStrategyCompiler::compile(&i).unwrap();

        assert_eq!(
            out,
            vec![
                "patch_function:apps/math_utils/src/lib.rs:foo",
                "read_file:apps/math_utils/src/lib.rs",
                "replace_lines:apps/math_utils/src/lib.rs",
            ]
        );
    }

    #[test]
    fn command_is_used_when_no_higher_priority_strategy_exists() {
        let mut i = input("execute `cargo check -p math_utils`");
        i.required_command = Some("cargo check -p math_utils".into());

        let out = DirectiveStrategyCompiler::compile(&i).unwrap();

        assert_eq!(out, vec!["execute_command:cargo check -p math_utils"]);
    }

    #[test]
    fn no_deterministic_directive_returns_none() {
        let i = input("Analyze the architecture and propose several approaches.");
        assert!(DirectiveStrategyCompiler::compile(&i).is_none());
    }

    #[test]
    fn read_targets_precede_explicit_write_ok() {
        let mut i = input(
            "Audit and write report to out.md. READ_OK:a.rs
WRITE_OK:out.md",
        );
        i.read_targets = vec!["a.rs".into()];
        let out = DirectiveStrategyCompiler::compile(&i).unwrap();
        assert_eq!(out, vec!["read_file:a.rs"]);
    }

    #[test]
    fn compound_read_create_pytest_defers_to_hypotheses() {
        let mut i = input(
            "1. Read module.py in full.
2. Create tests/test_module_unit.py.
3. Run: pytest tests/test_module_unit.py -v
WRITE_OK:tests/test_module_unit.py",
        );
        i.required_command = Some("pytest tests/test_module_unit.py -v".into());
        assert!(DirectiveStrategyCompiler::compile(&i).is_none());
    }
}

#[cfg(test)]
mod write_target_precedence_tests {
    use super::*;

    fn inputs(problem: &str) -> DirectiveInputs {
        DirectiveInputs {
            problem: problem.to_string(),
            problem_lower: problem.to_lowercase(),
            ..Default::default()
        }
    }

    #[test]
    fn explicit_write_ok_beats_input_file_named_in_prose() {
        let problem = "OBJECTIVE: Use the write_file tool to create auth.py containing the token discovered from secret.json in the format:\ndef get_token():\n    return \"ATHENA_777_OMEGA\"\nSUCCESS CRITERIA: WRITE_OK:auth.py";
        assert_eq!(
            DirectiveStrategyCompiler::compile(&inputs(problem)),
            Some(vec!["write_file:auth.py".to_string()])
        );
    }

    #[test]
    fn token_scan_still_used_without_write_ok() {
        let problem = "Use write_file to create notes.md with a short summary";
        assert_eq!(
            DirectiveStrategyCompiler::compile(&inputs(problem)),
            Some(vec!["write_file:notes.md".to_string()])
        );
    }

    #[test]
    fn write_ok_with_trailing_prose_yields_a_clean_path() {
        let problem = "Use write_file to create calculator.rs. WRITE_OK:calculator.rs (mandatory)";
        assert_eq!(
            DirectiveStrategyCompiler::compile(&inputs(problem)),
            Some(vec!["write_file:calculator.rs".to_string()])
        );
    }
}
