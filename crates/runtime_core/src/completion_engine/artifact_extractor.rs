use super::ArtifactSpec;

fn action_intent(token: &str) -> Option<bool> {
    let word = token.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase();

    const WRITE_WORDS: &[&str] = &[
        "write",
        "save",
        "export",
        "synthesize",
        "create",
        "implement",
        "integrate",
        "add",
        "generate",
        "draft",
        "produce",
        "prepare",
        "author",
        "compose",
        "publish",
        "render",
        "output",
        "deliver",
    ];

    const READ_WORDS: &[&str] = &[
        "read",
        "reads",
        "reading",
        "load",
        "loads",
        "loading",
        "parse",
        "parses",
        "parsing",
        "consume",
        "consumes",
        "inspect",
        "inspects",
        "inspecting",
        "review",
        "reviews",
        "reviewing",
        "examine",
        "examines",
        "examining",
        "analyze",
        "analyzes",
        "analysing",
        "analyzing",
        "search",
        "find",
        "locate",
        "open",
        "opens",
        "view",
        "views",
    ];

    if WRITE_WORDS.contains(&word.as_str()) {
        Some(true)
    } else if READ_WORDS.contains(&word.as_str()) {
        Some(false)
    } else {
        None
    }
}

fn is_negated_action(tokens: &[&str], clause_start: usize, action_index: usize) -> bool {
    tokens[clause_start..action_index].iter().rev().take(3).any(|token| {
        let word = token
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
            .to_ascii_lowercase();

        matches!(word.as_str(), "not" | "never" | "no" | "don't" | "dont" | "cannot" | "can't")
    })
}

fn ends_clause(token: &str) -> bool {
    let token = token.trim_end_matches(['"', '\'', ')', ']', '}']);

    token.ends_with(';') || token.ends_with('.') || token.ends_with('!') || token.ends_with('?')
}

pub(crate) fn extract_required_artifact_paths(objective: &str) -> Vec<ArtifactSpec> {
    let mut out: Vec<ArtifactSpec> = Vec::new();
    let exts = [
        "md", "json", "rs", "toml", "yaml", "yml", "txt", "py", "csv", "ts", "tsx", "mts", "cts",
        "js", "jsx", "mjs", "cjs", "go", "svelte", "vue", "html", "css", "scss", "sql", "sh", "c",
        "cc", "cpp", "h", "hpp", "java", "kt", "rb", "zig",
    ];
    let tokens: Vec<&str> = objective.split_whitespace().collect();

    for (i, tok) in tokens.iter().enumerate() {
        // Explicit criterion markers are authoritative write declarations.
        // Strip outer wrappers again after trailing `.` so `` `report.md`. ``
        // does not retain a trailing backtick.
        let trimmed = tok
            .trim_matches(|c: char| {
                !c.is_alphanumeric() && c != '.' && c != '/' && c != '_' && c != '-'
            })
            .trim_end_matches('.')
            .trim_matches(|c: char| {
                !c.is_alphanumeric() && c != '.' && c != '/' && c != '_' && c != '-'
            });

        let was_criterion_marked =
            trimmed.starts_with("WRITE_OK:") || trimmed.starts_with("DIFF_PATCH_OK:");

        let clean = trimmed
            .strip_prefix("WRITE_OK:")
            .or_else(|| trimmed.strip_prefix("DIFF_PATCH_OK:"))
            .unwrap_or(trimmed);

        let basename = clean.rsplit('/').next().unwrap_or(clean);
        let lower_base = basename.to_ascii_lowercase();
        let has_valid_ext = exts.iter().any(|ext| {
            let suffix = format!(".{ext}");
            lower_base.ends_with(&suffix) && lower_base.len() > suffix.len()
        });
        if !has_valid_ext || !(clean.contains('/') || clean.contains('.')) {
            continue;
        }

        // Search backward only within this clause. Sentence punctuation
        // and semicolons prevent intent from leaking into later text.
        // Commas remain within the instruction so descriptive file mentions
        // can retain their associated write intent.
        let mut start = i;
        while start > 0 && !ends_clause(tokens[start - 1]) {
            start -= 1;
        }

        let nearest_action = (start..i).rev().find(|&index| action_intent(tokens[index]).is_some());

        let nearest_is_write = match nearest_action {
            Some(action_index) if action_intent(tokens[action_index]) == Some(true) => {
                !is_negated_action(&tokens, start, action_index)
            }
            _ => false,
        };

        let lookback_start = nearest_action.map_or(start, |idx| idx + 1).max(i.saturating_sub(5));
        let is_reference_mention = (lookback_start..i).any(|idx| {
            let w =
                tokens[idx].trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase();
            matches!(
                w.as_str(),
                "style"
                    | "mirror"
                    | "mirrors"
                    | "mirroring"
                    | "match"
                    | "matching"
                    | "follow"
                    | "following"
                    | "like"
                    | "similar"
                    | "pattern"
                    | "based"
                    | "reference"
                    | "referencing"
                    | "existing"
                    | "against"
                    | "compare"
                    | "comparing"
                    | "compared"
                    | "unlike"
                    | "instead"
                    | "from"
                    | "defined"
                    | "exported"
                    | "covering"
                    | "testing"
            )
        });

        let is_write_target = was_criterion_marked || (nearest_is_write && !is_reference_mention);

        // A file mention without an explicit write signal is not an output.
        if is_write_target && !out.iter().any(|artifact| artifact.path == clean) {
            out.push(ArtifactSpec { path: clean.to_string(), reason: "output_deliverable".into() });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::extract_required_artifact_paths;

    fn paths(text: &str) -> Vec<String> {
        extract_required_artifact_paths(text).into_iter().map(|artifact| artifact.path).collect()
    }

    #[test]
    fn recognizes_common_output_verbs() {
        let cases = [
            ("Write the result to report.md", "report.md"),
            ("Create the summary in summary.md", "summary.md"),
            ("Generate an audit at audit.md", "audit.md"),
            ("Draft the findings into findings.md", "findings.md"),
            ("Produce the report as report.json", "report.json"),
            ("Prepare the deliverable in output.txt", "output.txt"),
            ("Save the results to results.yaml", "results.yaml"),
            ("Export the data to data.csv", "data.csv"),
        ];

        for (objective, expected) in cases {
            assert_eq!(
                paths(objective),
                vec![expected.to_string()],
                "failed to recognize: {objective}"
            );
        }
    }

    #[test]
    fn read_actions_do_not_authorize_artifacts() {
        let cases = [
            "Read report.md",
            "Inspect report.md",
            "Review report.md",
            "Examine report.md",
            "Analyze report.md",
            "Search report.md",
            "Find report.md",
        ];

        for objective in cases {
            assert!(
                paths(objective).is_empty(),
                "read-only mention was incorrectly authorized: {objective}"
            );
        }
    }

    #[test]
    fn reference_style_files_do_not_become_write_deliverables() {
        let obj = "Create glm-5.3-flash-from-scratch/tests/test_vision_unit.py matching the style of glm-5.3-flash-from-scratch/tests/test_model_correctness.py and covering symbols defined in glm53_flash/vision.py.";
        assert_eq!(
            paths(obj),
            vec!["glm-5.3-flash-from-scratch/tests/test_vision_unit.py".to_string()]
        );
    }

    #[test]
    fn later_sentence_does_not_inherit_write_intent() {
        let objective = "Write source.md. The report references context.md.";
        assert_eq!(paths(objective), vec!["source.md"]);
    }

    #[test]
    fn nearest_action_controls_each_file_mention_within_a_clause() {
        let objective = "Write source.md then inspect source.rs";
        assert_eq!(paths(objective), vec!["source.md"]);

        let objective = "Inspect source.rs and write report.md";
        assert_eq!(paths(objective), vec!["report.md"]);
    }

    #[test]
    fn multiple_explicit_outputs_are_preserved_in_order() {
        let objective = "Create first.md and generate second.json; draft third.txt";
        assert_eq!(paths(objective), vec!["first.md", "second.json", "third.txt",]);
    }

    #[test]
    fn bare_file_extensions_do_not_become_write_deliverables() {
        let objective = "Inspect Cargo.toml and write the verified repository count, .rs file count, and total .md lines to /root/athena-research/LIVE_VERIFY.md.";
        assert_eq!(paths(objective), vec!["/root/athena-research/LIVE_VERIFY.md"]);
    }

    #[test]
    fn duplicate_paths_are_deduplicated() {
        let objective = "Write report.md and then update report.md";
        assert_eq!(paths(objective), vec!["report.md"]);
    }

    #[test]
    fn explicit_markers_remain_authoritative() {
        let objective =
            "MANDATORY NODE SUCCESS CRITERIA: WRITE_OK:report.md DIFF_PATCH_OK:patch.json";
        assert_eq!(paths(objective), vec!["report.md", "patch.json"]);
    }

    #[test]
    fn file_extensions_are_case_insensitive() {
        assert_eq!(paths("Write the report to SUMMARY.MD"), vec!["SUMMARY.MD"]);
    }

    #[test]
    fn negated_write_actions_do_not_authorize_artifacts() {
        let cases = [
            "Do not write report.md",
            "Do not create output.json",
            "Never generate findings.md",
            "Do not publish release.md",
        ];

        for objective in cases {
            assert!(
                paths(objective).is_empty(),
                "negated write action incorrectly authorized an artifact: {objective}"
            );
        }
    }

    #[test]
    fn comma_does_not_erase_write_intent_within_instruction() {
        assert_eq!(paths("Create a report, report.md"), vec!["report.md"]);
    }

    #[test]
    fn backticked_path_before_period_is_extracted() {
        assert_eq!(
            paths("The only file you may write is `mission_01_completion_audit.md`."),
            vec!["mission_01_completion_audit.md"]
        );
    }

    #[test]
    fn unqualified_file_mentions_are_not_authorized() {
        let cases = [
            "The report is stored in report.md",
            "The audit references config.toml",
            "Read source.rs and report.md",
        ];

        for objective in cases {
            assert!(
                paths(objective).is_empty(),
                "unqualified mention was incorrectly authorized: {objective}"
            );
        }
    }

    #[test]
    fn extracts_polyglot_code_deliverables() {
        let obj = concat!(
            "Create these files, one per language, each with a ",
            "single function `add(a, b)` that returns a + b, ",
            "and nothing else:\n",
            "tmp/stress/a1/add.rs, tmp/stress/a1/add.py, ",
            "tmp/stress/a1/add.ts, tmp/stress/a1/add.go (package ",
            "main, no main func), tmp/stress/a1/Add.svelte ",
            "(a `<script lang=\"ts\">` block exporting `add`).",
            "\nVerify all five exist on disk with read_file ",
            "after writing.",
        );
        assert_eq!(
            paths(obj),
            vec![
                "tmp/stress/a1/add.rs",
                "tmp/stress/a1/add.py",
                "tmp/stress/a1/add.ts",
                "tmp/stress/a1/add.go",
                "tmp/stress/a1/Add.svelte",
            ]
        );
    }
}
