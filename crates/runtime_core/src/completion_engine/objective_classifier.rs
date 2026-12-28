use super::extract_required_command;

/// For mathematical-derivation nodes the planner embeds the full ALL/ANY
/// tables inside the command string.  After a successful execution the
/// evidence contains those same tables.  We treat the contract as satisfied
/// when the evidence shows the tables, even if the exact quoting of the
/// python3 -c string differs slightly (anti-loop / strategist variants).
pub(crate) fn math_command_satisfied(evidence: &str) -> bool {
    evidence.contains("ALL TABLE")
        && evidence.contains("ANY TABLE")
        && evidence.contains("ALL_COMMUTATIVE")
        && evidence.contains("DUALITY_ALL_36")
        && (evidence.contains(crate::evidence_markers::tag::CMD_OK)
            || evidence.contains("Status: exit status: 0"))
}

fn has_word_unnegated(text: &str, word: &str) -> bool {
    let negations = ["not", "never", "no", "cannot", "n't"];
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        let clean = tok.trim_matches(|c: char| !c.is_alphanumeric());
        let matches_word = clean.eq_ignore_ascii_case(word)
            || tok.split(|c: char| !c.is_alphanumeric()).any(|sub| sub.eq_ignore_ascii_case(word));

        if matches_word {
            let start = i.saturating_sub(3);
            let negated = tokens[start..i].iter().any(|w| {
                let wl = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
                negations.contains(&wl.as_str()) || wl.ends_with("n't")
            });
            if !negated {
                return true;
            }
        }
    }
    false
}

pub(crate) fn any_word_unnegated(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| has_word_unnegated(text, w))
}

/// Return the single Rust source path named by a structural-analysis
/// objective. Structural classification is intentionally narrow: this is
/// only an acquisition-shape helper and does not authorize completion.
pub(crate) fn structural_analysis_target(objective: &str) -> Option<String> {
    let lower = objective.to_lowercase();

    let structural = lower.contains("function structure")
        || lower.contains("function inventory")
        || lower.contains("large-function")
        || lower.contains("large function")
        || lower.contains("module structure")
        || lower.contains("call graph")
        || lower.contains("structural")
        || lower.contains("architecture");

    let analysis = lower.contains("audit")
        || lower.contains("analy")
        || lower.contains("inspect")
        || lower.contains("review")
        || lower.contains("summar");

    if !structural || !analysis {
        return None;
    }

    let mut paths = objective
        .split_whitespace()
        .map(|token| token.trim_matches(|c: char| "`'\"()[]{}.,:;".contains(c)))
        .filter(|token| token.ends_with(".rs") && token.contains('/'))
        .map(str::to_string)
        .collect::<Vec<_>>();

    paths.sort();
    paths.dedup();

    if paths.len() == 1 {
        paths.pop()
    } else {
        None
    }
}

/// Return true when completion requires a semantic conclusion rather than
/// merely proving that a physical/tool action occurred.
///
/// This is intentionally centralized because the same classification must
/// govern every terminal-completion shortcut in the cortical loop. Physical
/// evidence such as READ_OK, SEARCH_CODE_OK, or HALT is not itself proof that
/// an analysis objective was satisfied.
pub(crate) fn requires_semantic_verification(objective: &str) -> bool {
    /// Replaces file-name tokens ("report.py", "data.json", "src/lib.rs")
    /// with spaces. `any_word_unnegated` splits on punctuation, so a file
    /// name like report.py would otherwise contribute the word "report" and
    /// make a plain write directive look like a semantic-analysis task.
    fn strip_file_name_tokens(text: &str) -> String {
        text.split_whitespace()
            .map(|tok| {
                let t = tok
                    .trim_matches(|c: char| {
                        !(c.is_alphanumeric() || matches!(c, '_' | '/' | '.' | '-'))
                    })
                    .trim_end_matches('.');
                match t.rsplit_once('.') {
                    Some((stem, ext))
                        if !stem.is_empty()
                            && stem.chars().any(|c| c.is_alphabetic())
                            && (1..=5).contains(&ext.len())
                            && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
                    {
                        " "
                    }
                    _ => tok,
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    let mut text = objective.trim().to_lowercase();

    if let Some(stripped) = text.strip_prefix("objective:") {
        text = stripped.trim().to_string();
    } else if let Some(stripped) = text.strip_prefix("objective") {
        text = stripped.trim().to_string();
    }

    // An explicitly leading command is a physical execution objective even
    // when the command itself contains semantic vocabulary such as
    // "check", "verify", or "compute" (for example, "Execute cargo check").
    // This mirrors infer_contract()'s command-objective precedence.
    let is_explicit_command =
        text.strip_prefix("execute ").is_some() || text.strip_prefix("run ").is_some();

    if is_explicit_command && extract_required_command(&text).is_some() {
        return false;
    }

    let scrubbed = strip_file_name_tokens(&text);
    any_word_unnegated(
        &scrubbed,
        &[
            // --- additional base forms not previously covered ---
            "review",
            "explain",
            "assess",
            "evaluate",
            "interpret",
            "reason",
            "critique",
            "examine",
            "summarize",
            // --- present-participle forms ---
            //
            // LLM-planned objectives are frequently phrased in the present
            // participle ("Analyzing the call graph", "Investigating the
            // failure mode"), while this list is canonicalized to base
            // forms. The list itself is deliberately kept explicit rather
            // than teaching `has_word_unnegated` to strip suffixes: that
            // helper is shared with `infer_contract` and the planner, and
            // widening it would change write/read/search intent detection
            // globally. Only the semantic-objective classifier needs the
            // verb-morphology tolerance.
            "analyzing",
            "investigating",
            "reviewing",
            "evaluating",
            "assessing",
            "auditing",
            "comparing",
            "synthesizing",
            "verifying",
            "computing",
            "checking",
            "deriving",
            "determining",
            "reporting",
            "examining",
            "interpreting",
            "critiquing",
            "reasoning",
            "summarizing",
            // --- existing base forms ---
            "analyze",
            "analyse",
            "analysis",
            "investigate",
            "investigation",
            "audit",
            "compare",
            "comparison",
            "synthesize",
            "synthesis",
            "verify",
            "compute",
            "check",
            "derive",
            "determine",
            "report",
            "reporting",
        ],
    )
}

/// Recognize a node whose objective explicitly requires inherited DAG
/// evidence instead of independently re-querying the source state.
pub(crate) fn is_lineage_inherit_only_objective(objective: &str) -> bool {
    let text = objective.to_lowercase();

    let has_dependency = text.contains("depend on")
        || text.contains("depends on")
        || text.contains("parent")
        || text.contains("dag lineage");

    let has_inherited_result = text.contains("execution result")
        || text.contains("inherited")
        || text.contains("received through");

    let forbids_rediscovery = text.contains("do not independently rediscover")
        || text.contains("do not independently re-query")
        || text.contains("do not independently requery")
        || text.contains("without re-querying")
        || text.contains("without requerying");

    has_dependency && has_inherited_result && forbids_rediscovery
}

/// Recognize a read-only request for actual host metrics.
///
/// These observations are physical runtime state, not source-code analysis.
/// Keep this intentionally conjunctive so ordinary mentions of one metric
/// do not force shell execution.
pub(crate) fn is_host_observation_objective(objective: &str) -> bool {
    let text = objective.to_lowercase();

    if is_lineage_inherit_only_objective(objective) || text.contains("lineage mode: inherit_only") {
        return false;
    }

    let has_uptime = any_word_unnegated(&text, &["uptime"]);
    let has_filesystem = any_word_unnegated(&text, &["filesystem", "disk", "storage", "capacity"]);
    let has_memory = any_word_unnegated(&text, &["memory", "ram"]);
    let has_load = any_word_unnegated(&text, &["load"]);
    let explicit_search_memory = any_word_unnegated(&text, &["searchmemory", "search_memory"]);

    has_uptime && has_filesystem && has_memory && has_load && !explicit_search_memory
}

/// True when the node's own objective explicitly authorizes leaving the file
/// unchanged if the target state is already present (e.g. "If it is already 5,
/// leave the file unchanged and say so.").
pub(crate) fn mission_allows_conditional_noop(objective: &str) -> bool {
    let local = super::MissionScopes::parse(objective).objective;
    let ol = local.to_ascii_lowercase();
    (ol.contains("leave") && ol.contains("unchanged"))
        || ol.contains("if it is already")
        || ol.contains("if already")
        || (ol.contains("already")
            && (ol.contains("unchanged")
                || ol.contains("do not modify")
                || ol.contains("don't modify")
                || ol.contains("no change")))
        || ol.contains("only edit if")
        || ol.contains("only modify if")
}
