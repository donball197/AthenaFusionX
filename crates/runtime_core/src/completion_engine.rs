use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactSpec {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum CompletionCondition {
    ReadMarkerAcquired,
    /// Path-bound read requirement: evidence must contain a [READ_OK] or
    /// [READ_CHUNK_OK] File: <path> marker whose recorded path matches
    /// `path` exactly.
    ReadPathAcquired {
        path: String,
    },
    SearchMarkerAcquired,
    /// Term-bound search requirement: evidence must contain a
    /// [SEARCH_CODE_OK] marker whose recorded query matches `term`
    /// (substring, case-insensitive -- mirrors the tolerance already
    /// given to action_matches_strategy's search_code: query check in
    /// cortical_loop.rs). Confirmed root cause of a mission-scoped
    /// SEARCH_CODE_OK:<path>:<term> criterion being satisfied by an
    /// unrelated inherited [SEARCH_CODE_OK] marker from a completely
    /// different search (e.g. via SearchMemory recall or DAG lineage),
    /// because the bare SearchMarkerAcquired this criterion previously
    /// collapsed into carries no term or path at all.
    SearchTermAcquired {
        term: String,
    },
    /// Path/query-bound successful search. Unlike SearchTermAcquired,
    /// this accepts the executor's exact no-match outcome as proof that
    /// the requested location was successfully checked.
    SearchCheckedAcquired {
        target: String,
    },
    SearchMemoryMarkerAcquired,
    WriteMarkerAcquired,
    /// Path-bound write requirement: evidence must contain a [WRITE_OK]
    /// marker whose recorded path matches `path` exactly.
    WritePathAcquired {
        path: String,
    },
    PatchMarkerAcquired,
    /// Kind- and path-bound patch requirement. Mirrors the verifier's
    /// `PATCH_FUNCTION_OK:<path>:<fn>`, `DIFF_PATCH_OK:<path>`, and
    /// `REPLACE_LINES_OK:<path>` criteria exactly. Prevents the cortex
    /// from terminating on `[PATCH_FUNCTION_OK]` when the contract requires
    /// `[DIFF_PATCH_OK]` (or vice versa). `PatchMarkerAcquired` remains
    /// for inference paths that cannot determine a specific kind/path.
    PatchPathAcquired {
        kind: String,
        path: String,
        function_name: Option<String>,
    },
    CommandMarkerAcquired,
    CommandExecutionVerified {
        command: String,
    },
    /// Mathematical derivation execution has a deliberately broader
    /// evidence compatibility rule than ordinary command execution.
    /// This must remain explicit so mathematical evidence can never
    /// satisfy an unrelated CommandExecutionVerified contract.
    MathematicalExecutionVerified {
        command: String,
    },
    LineageEvidenceAcquired,
    ReadFunctionMarkerAcquired {
        path: String,
        function_name: String,
    },
    SourceCodeEvidenceRequired,
    /// Inline-analysis nodes: the deliverable is the HALT answer itself.
    HaltDelivered,
    MinBeliefScore(f32),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubgoalContract {
    pub node_id: String,
    pub objective: String,
    pub conditions: Vec<CompletionCondition>,
    pub is_mutation_task: bool,
    /// True when the mission declares read-only intent ("READ-ONLY",
    /// "read only", "audit only", or "do not modify any source files").
    /// When set, the cortical loop refuses every write/patch/synthesize
    /// action before the ActionGate is consulted, regardless of what
    /// later task text says. Absolute block: a read-only mission cannot
    /// mutate the substrate.
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub required_artifact_paths: Vec<ArtifactSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CognitiveBudget {
    pub max_turns: u32,
    pub max_model_calls: u32,
    pub model_calls_made: u32,
}

impl CognitiveBudget {
    pub fn default_for_node() -> Self {
        Self { max_turns: 200, max_model_calls: 500, model_calls_made: 0 }
    }

    pub fn record_call(&mut self) {
        self.model_calls_made += 1;
    }

    pub fn is_exhausted(&self, current_turn: u32) -> bool {
        current_turn >= self.max_turns || self.model_calls_made >= self.max_model_calls
    }
}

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
        && (evidence.contains("[CMD_OK]") || evidence.contains("Status: exit status: 0"))
}

pub struct SubgoalCompletionEngine;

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

/// Return true when completion requires a semantic conclusion rather than
/// merely proving that a physical/tool action occurred.
///
/// This is intentionally centralized because the same classification must
/// govern every terminal-completion shortcut in the cortical loop. Physical
/// evidence such as READ_OK, SEARCH_CODE_OK, or HALT is not itself proof that
/// an analysis objective was satisfied.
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

/// Recognize a read-only request for actual host metrics.
///
/// These observations are physical runtime state, not source-code analysis.
/// Keep this intentionally conjunctive so ordinary mentions of one metric
/// do not force shell execution.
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

pub(crate) fn extract_required_command(objective: &str) -> Option<String> {
    // ASCII lowercase keeps byte offsets identical to `objective`.
    let lower = objective.to_ascii_lowercase();

    // Prefer an explicit command introduced by the standalone word
    // "command". Occurrences embedded in identifiers (`execute_command`)
    // name a tool, not the command to run, and are skipped.
    for (command_pos, _) in lower.match_indices("command") {
        let end = command_pos + "command".len();
        let boundary_before = lower[..command_pos]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let boundary_after = lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
        if !(boundary_before && boundary_after) {
            continue;
        }
        let after = &objective[end..];

        // 1. Backtick-delimited command.
        if let Some(start) = after.find('`') {
            let remainder = &after[start + 1..];
            if let Some(close) = remainder.find('`') {
                let command = remainder[..close].trim();
                if !command.is_empty() {
                    return Some(command.to_string());
                }
            }
        }

        // 2. Quoted command immediately after the word (`command "uptime"`,
        //    `command: 'uptime'`). A quote deeper in the text belongs to the
        //    command's own payload and must not be taken as the command.
        let lead = after.trim_start().trim_start_matches(':').trim_start();
        for quote in ['"', '\''] {
            if let Some(remainder) = lead.strip_prefix(quote) {
                if let Some(close) = remainder.find(quote) {
                    let command = remainder[..close].trim();
                    if !command.is_empty() {
                        return Some(command.to_string());
                    }
                }
            }
        }

        // 3. Unquoted command after a colon on the same line, e.g.
        //    "run exactly this command: echo 'x' > f". Taken verbatim to end
        //    of line. Trailing prose would make evidence matching fail closed.
        let line_owned = take_balanced_lines(after);
        let line = line_owned.as_str();
        if let Some(colon) = line.find(':').filter(|&c| {
            // The colon must introduce the command in the same clause: close
            // to the word "command", no sentence break, no backtick between.
            // A distant colon ("... DIRECTIVE: <prose>") is not a command.
            let between = &line[..c];
            between.chars().count() <= 100 && !between.contains(". ") && !between.contains('`')
        }) {
            let command = line[colon + 1..].trim();
            let starts_like_command = command
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '.' | '/' | '~'));
            if starts_like_command {
                return Some(command.to_string());
            }
        }
    }

    // Accept common direct forms such as:
    // Run `uptime; df -h /; free -m`
    // Execute `uptime`
    for marker in ["run `", "execute `"] {
        if let Some(start) = lower.find(marker) {
            let remainder = &objective[start + marker.len()..];
            if let Some(end) = remainder.find('`') {
                let command = remainder[..end].trim();
                if !command.is_empty() {
                    return Some(command.to_string());
                }
            }
        }
    }

    // Accept unquoted executable commands in natural-language directives,
    // e.g. "Execute cargo check -p math_utils to verify ...".
    const KNOWN_BINARIES: &[&str] = &[
        "cargo", "git", "ls", "find", "cat", "echo", "cd", "rm", "cp", "mv", "mkdir", "touch",
        "grep", "rg", "python", "python3", "node", "npm", "yarn", "rustc", "make", "docker",
        "bash", "sh",
    ];

    const STOPPERS: &[&str] =
        &[" to ", " and ", " so ", ". ", " that ", " which ", " using ", ", "];

    for verb in ["execute ", "run ", "execute: ", "run: "] {
        let mut search_from = 0usize;

        while let Some(rel) = lower[search_from..].find(verb) {
            let verb_end = search_from + rel + verb.len();
            let tail = &objective[verb_end..];
            let line = tail.lines().next().unwrap_or("");
            let first_word = line.split_whitespace().next().unwrap_or("");

            if KNOWN_BINARIES.iter().any(|binary| first_word.eq_ignore_ascii_case(binary)) {
                let command = truncate_at_unquoted_stopper(line, STOPPERS);

                let command = command.trim().trim_end_matches('.').trim();

                if !command.is_empty() {
                    return Some(command.to_string());
                }
            }

            search_from = verb_end;
        }
    }

    // Raw shell objective: bind the contract to that exact command instead of
    // degrading to a bare CommandMarkerAcquired any successful command satisfies.
    {
        const RAW_LEADERS: &[&str] = &[
            "cd", "sqlite3", "cargo", "git", "python3", "python", "ls", "grep", "rg", "cat",
            "echo", "sleep", "diff", "pgrep", "ps", "stat", "wc", "which", "uptime", "df", "du",
            "free", "uname", "pwd", "tail", "date", "sed", "ss",
        ];
        let body = objective.trim_start();
        let body = body
            .strip_prefix("OBJECTIVE:")
            .or_else(|| body.strip_prefix("Objective:"))
            .unwrap_or(body)
            .trim_start();
        let mut body = body;
        for p in [
            "run exactly:",
            "execute exactly:",
            "run exactly",
            "execute exactly",
            "run:",
            "execute:",
        ] {
            if body.len() >= p.len()
                && body.is_char_boundary(p.len())
                && body[..p.len()].eq_ignore_ascii_case(p)
            {
                body = body[p.len()..].trim_start();
                break;
            }
        }
        let first = body.split_whitespace().next().unwrap_or("");
        if RAW_LEADERS.iter().any(|b| first == *b) {
            let line = take_balanced_lines(body);
            // Trailing prose ("cargo check --workspace, and record ...") is an
            // instruction about the report, not part of the command. The cut is
            // quote-aware, so `grep "a, and b" f` is untouched.
            const RAW_PROSE_STOPPERS: &[&str] = &[
                // Comma forms — covered by execute_exactly_cuts_trailing_record_clause.
                ", and ",
                ", then ",
                ", record ",
                ", report ",
                ", capture ",
                " and record ",
                " and report ",
                " and then ",
                // Period forms — the class that failed task_workspace_compilation
                // (2026-11-09): "cargo check --workspace. Record whether ...".
                ". Record ",
                ". Report ",
                ". Capture ",
                ". Then ",
                ". Run ",
                ". Execute ",
                ". Save ",
                ". Write ",
                ". Ensure ",
            ];
            let line = truncate_at_unquoted_stopper(&line, RAW_PROSE_STOPPERS);
            let line = line.trim();
            if !line.is_empty() {
                return Some(line.to_string());
            }
        }
    }

    None
}

/// First line of `text`, extended across following lines while single or
/// double quotes are unbalanced, so a command whose `printf '%s\n'` became a
/// real newline is not cut at the first line. Falls back to the first line.
fn take_balanced_lines(text: &str) -> String {
    let mut out = String::new();
    let (mut sq, mut dq) = (false, false);
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
        for c in line.chars() {
            match c {
                '\'' if !dq => sq = !sq,
                '"' if !sq => dq = !dq,
                _ => {}
            }
        }
        if !sq && !dq {
            return out;
        }
        if i >= 40 {
            break;
        }
    }
    text.lines().next().unwrap_or("").to_string()
}

/// Truncate `line` at the earliest stopper that is NOT inside a quoted span
/// (double quotes, backticks, or single quotes that open after whitespace), so a
/// command whose quoted argument contains ", " or " to " is not cut in the
/// middle of that argument.
fn truncate_at_unquoted_stopper(line: &str, stoppers: &[&str]) -> String {
    let mut quote: Option<char> = None;
    let mut prev: Option<char> = None;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                let opens = match c {
                    '"' | '`' => true,
                    '\'' => prev.is_none_or(|p| p.is_whitespace() || p == '(' || p == '='),
                    _ => false,
                };
                if opens {
                    quote = Some(c);
                } else if stoppers.iter().any(|s| line[i..].starts_with(s)) {
                    return line[..i].to_string();
                }
            }
        }
        prev = Some(c);
    }
    line.to_string()
}

/// Collect every target named on a `<marker><target>` line of a mission.
///
/// Unlike `extract_named_target` (single first-match), this scans the
/// entire objective, deduplicates, and returns targets in order of
/// appearance.
/// P1-a: Extract ALL explicitly named shell commands from an objective.
/// Handles "use 'sed'", "including grep", "run exactly: python3 ...", etc.
fn contains_cmd_pattern(text: &str, pat: &str) -> bool {
    let closes_token = pat.ends_with('\'') || pat.ends_with('`') || pat.ends_with('"');
    let mut from = 0;
    while let Some(rel) = text[from..].find(pat) {
        let end = from + rel + pat.len();
        if closes_token {
            return true;
        }
        let boundary = text[end..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '/')));
        if boundary {
            return true;
        }
        from = end;
    }
    false
}

fn extract_all_named_commands(text: &str) -> Vec<String> {
    use std::collections::BTreeSet;
    const KNOWN_COMMANDS: &[&str] = &[
        "sed", "awk", "grep", "rg", "cat", "echo", "python3", "python",
        "cargo", "git", "ls", "find", "curl", "wget", "head", "tail",
        "sort", "uniq", "wc", "diff", "cp", "mv", "rm", "mkdir", "touch",
        "chmod", "chown", "tar", "zip", "unzip", "make", "gcc", "rustc",
    ];
    let mut found: BTreeSet<String> = BTreeSet::new();
    for cmd in KNOWN_COMMANDS {
        let patterns = [
            format!("use '{}'", cmd),
            format!("use `{}`", cmd),
            format!("use \"{}\"", cmd),
            format!("including {}", cmd),
            format!("run {}", cmd),
            format!("execute {}", cmd),
            format!("using `{}`", cmd),
            format!("using '{}'", cmd),
            format!("`{}", cmd),
        ];
        for p in &patterns {
            if contains_cmd_pattern(text, p.as_str()) {
                found.insert(cmd.to_string());
            }
        }
    }
    for leader in ["run exactly:", "execute:", "run:", "command:"] {
        if let Some(pos) = text.to_lowercase().find(leader) {
            let rest = &text[pos + leader.len()..];
            let line = rest.lines().next().unwrap_or("").trim();
            let first_word = line.split_whitespace().next().unwrap_or("");
            if KNOWN_COMMANDS.contains(&first_word) {
                found.insert(first_word.to_string());
            }
        }
    }
    found.into_iter().collect()
}

pub(crate) fn extract_all_named_targets(objective: &str, marker: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = objective[search_from..].find(marker) {
        let pos = search_from + rel;
        let remainder = &objective[pos + marker.len()..];
        if let Some(line) = remainder.lines().next() {
            let target = line.trim().trim_matches('`').trim_matches('"');
            if !target.is_empty() && !out.iter().any(|t| t == target) {
                out.push(target.to_string());
            }
        }
        search_from = pos + marker.len();
    }
    out
}

/// Structural scopes of a composed DAG-node mission.
pub(crate) struct MissionScopes<'a> {
    pub objective: &'a str,
    pub criteria: &'a str,
    pub root_directive: &'a str,
    #[allow(dead_code)]
    pub lineage: &'a str,
}

impl<'a> MissionScopes<'a> {
    pub fn parse(raw: &'a str) -> Self {
        // Accept planner/human aliases. Live missions often emit "CRITERIA:"
        // instead of the long mandatory header; without this alias,
        // declared_criteria_contract never sees READ_OK:/WRITE_OK: and the
        // node collapses to bare CommandMarkerAcquired.
        const CRITERIA_HEADERS: &[&str] = &[
            "MANDATORY NODE SUCCESS CRITERIA:",
            "CRITERIA:",
            "SUCCESS CRITERIA:",
            "NODE SUCCESS CRITERIA:",
        ];
        const ROOT_HEADER: &str = "ROOT DIRECTIVE CONTEXT:";
        const LINEAGE_HEADER: &str = "LINEAGE CONTEXT:";

        let (criteria_start, criteria_header_len) = {
            let mut best: Option<(usize, usize)> = None;
            for h in CRITERIA_HEADERS {
                if let Some(pos) = raw.find(h) {
                    if best.map(|(p, _)| pos < p).unwrap_or(true) {
                        best = Some((pos, h.len()));
                    }
                }
            }
            match best {
                Some((p, n)) => (Some(p), n),
                None => (None, 0),
            }
        };
        let root_start = raw.find(ROOT_HEADER);
        let lineage_start = raw.find(LINEAGE_HEADER);

        if criteria_start.is_none() && root_start.is_none() {
            return Self { objective: raw, criteria: raw, root_directive: "", lineage: "" };
        }

        let objective_end = criteria_start.or(root_start).unwrap_or(raw.len());
        let objective = &raw[..objective_end];

        let criteria_end = root_start.or(lineage_start).unwrap_or(raw.len());
        let mut criteria = match criteria_start {
            Some(s) => &raw[s + criteria_header_len..criteria_end],
            None => "",
        };
        if let Some(rule_start) = criteria.find("NODE COMPLETION RULE") {
            criteria = &criteria[..rule_start];
        }

        let root_directive = match (root_start, lineage_start) {
            (Some(rs), Some(ls)) if ls > rs => &raw[rs + ROOT_HEADER.len()..ls],
            (Some(rs), _) => &raw[rs + ROOT_HEADER.len()..],
            _ => "",
        };
        let lineage = match lineage_start {
            Some(ls) => &raw[ls + LINEAGE_HEADER.len()..],
            None => "",
        };

        Self { objective, criteria, root_directive, lineage }
    }

    pub fn inference_text(&self) -> String {
        if std::ptr::eq(self.objective, self.criteria) {
            return self.objective.to_string();
        }
        format!("{}\n{}", self.objective, self.criteria)
    }
}

fn detect_read_only(text: &str) -> bool {
    let lower = text.to_lowercase();
    const PHRASES: &[&str] = &[
        "read-only",
        "read only",
        "audit only",
        "do not modify any",
        "don't modify any",
        "without modifying any",
        "do not modify files",
        "don't modify files",
        "without modifying files",
        "do not modify, create",
        "do not modify/create",
        "do not write any",
        "don't write any",
        "without writing any",
        "do not create any",
        "don't create any",
        "do not change any",
        "don't change any",
        "no files may be modified",
        "must not be modified",
        "must not modify",
    ];
    PHRASES.iter().any(|p| lower.contains(p))
}

/// Returns true when `marker` appears as a declared criterion on its own
/// line (e.g. `CMD_OK`, `- CMD_OK`, `SEARCH_MEMORY_OK:`, `READ_OK:path`),
/// not merely as a substring inside prose ("how CMD_OK is used").
/// This prevents bare marker words mentioned in mission prose from being
/// mined into contract conditions when no formal criteria header exists.
fn marker_declared(criteria_text: &str, marker: &str) -> bool {
    criteria_text.lines().any(|l| {
        let t = l.trim().trim_start_matches(['-', '*', '`', '>', ' ']);
        let t = t.trim_end_matches('`');
        t == marker || t.starts_with(&format!("{}:", marker))
    })
}

fn declared_criteria_contract(
    node_id: &str,
    criteria_text: &str,
    full_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    let mut conditions: Vec<CompletionCondition> = Vec::new();
    let mut required_artifact_paths: Vec<ArtifactSpec> = Vec::new();

    for path in extract_all_named_targets(criteria_text, "READ_OK:") {
        conditions.push(CompletionCondition::ReadPathAcquired { path });
    }

    for path in extract_all_named_targets(criteria_text, "WRITE_OK:") {
        if read_only && path.trim().ends_with(".rs") {
            continue;
        }
        conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
        required_artifact_paths.push(ArtifactSpec {
            path,
            reason: if read_only {
                "report deliverable under read-only audit".into()
            } else {
                "output_deliverable".into()
            },
        });
    }

    if !read_only {
        let mut pushed_typed_patch = false;
        for target in extract_all_named_targets(criteria_text, "DIFF_PATCH_OK:") {
            let path = target.trim().to_string();
            if !path.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "DIFF_PATCH_OK".to_string(),
                    path,
                    function_name: None,
                });
                pushed_typed_patch = true;
            }
        }
        for target in extract_all_named_targets(criteria_text, "REPLACE_LINES_OK:") {
            let path = target.trim().to_string();
            if !path.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "REPLACE_LINES_OK".to_string(),
                    path,
                    function_name: None,
                });
                pushed_typed_patch = true;
            }
        }
        for target in extract_all_named_targets(criteria_text, "PATCH_FUNCTION_OK:") {
            let mut parts = target.splitn(2, ':');
            let p = parts.next().unwrap_or("").trim().to_string();
            let f = parts.next().unwrap_or("").trim().to_string();
            if !p.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "PATCH_FUNCTION_OK".to_string(),
                    path: p,
                    function_name: if f.is_empty() { None } else { Some(f) },
                });
                pushed_typed_patch = true;
            }
        }
        if !pushed_typed_patch
            && (criteria_text.contains("PATCH_FUNCTION_OK:")
                || criteria_text.contains("DIFF_PATCH_OK:")
                || criteria_text.contains("REPLACE_LINES_OK:"))
        {
            conditions.push(CompletionCondition::PatchMarkerAcquired);
        }
    }

    for target in extract_all_named_targets(criteria_text, "SEARCH_CODE_OK:") {
        // Preserve the full "<path>:<term>" form. Stripping the path collapsed
        // `crates:unimplemented!` and `bins:unimplemented!` into one bare
        // term, so a single `crates` search satisfied both criteria and the
        // cortex declared terminal before the `bins` search ran. The DAG
        // verifier must see the same path binding. search_term_satisfied
        // already enforces the path:term contract.
        conditions.push(CompletionCondition::SearchTermAcquired { term: target });
    }

    for target in extract_all_named_targets(criteria_text, "SEARCH_CHECKED_OK:") {
        conditions.push(CompletionCondition::SearchCheckedAcquired { target });
    }

    if marker_declared(criteria_text, "SEARCH_MEMORY_OK") {
        conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
    }

    if marker_declared(criteria_text, "DAG_LINEAGE_OK")
        || criteria_text.contains("LINEAGE MODE: INHERIT_ONLY")
    {
        conditions.push(CompletionCondition::LineageEvidenceAcquired);
    }

    if let Some(pos) = criteria_text.find("READ_FUNCTION_OK:") {
        let remainder = &criteria_text[pos + "READ_FUNCTION_OK:".len()..];
        let target =
            remainder.lines().next().unwrap_or("").trim().trim_matches('`').trim_matches('"');
        let mut parts = target.splitn(2, ':');
        let path = parts.next().unwrap_or("").trim().to_string();
        let function_name = parts.next().unwrap_or("").trim().to_string();
        if !path.is_empty() && !function_name.is_empty() {
            conditions
                .push(CompletionCondition::ReadFunctionMarkerAcquired { path, function_name });
        }
    }

    if marker_declared(criteria_text, "CMD_OK") {
        // P1-a: Extract ALL named commands from multi-step objectives.
        // The old code only extracted ONE command via extract_required_command
        // and fell back to CommandMarkerAcquired (any command satisfies),
        // which is why "use 'sed'" was silently dropped from pivot_test.rs.
        // P1-a: Try extract_required_command first (gets full command like
        // "cargo check --package foo"). Only fall back to named-command scan
        // for multi-step directives where extract_required_command returns None.
        if let Some(command) = extract_required_command(full_text) {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        } else {
            let named = extract_all_named_commands(full_text);
            if !named.is_empty() {
                for command in &named {
                    conditions.push(CompletionCondition::CommandExecutionVerified {
                        command: command.clone(),
                    });
                }
            } else {
                conditions.push(CompletionCondition::CommandMarkerAcquired);
            }
        }
    }

    if conditions.is_empty() {
        return None;
    }

    let only_search_markers = conditions.iter().all(|c| {
        matches!(
            c,
            CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
        )
    });
    let has_output = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::WritePathAcquired { .. }
                | CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )
    });
    let has_recon = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadMarkerAcquired
                | CompletionCondition::ReadFunctionMarkerAcquired { .. }
                | CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
                | CompletionCondition::SourceCodeEvidenceRequired
        )
    });

    if has_recon && !only_search_markers {
        let threshold = if has_output { 0.75 } else { 0.65 };
        conditions.push(CompletionCondition::MinBeliefScore(threshold));
    }

    // Analysis-intent contract must also require source-code evidence,
    // even when the criteria block declares only search markers.
    //
    // Confirmed defect (2026-11-13): a mission whose criteria were two
    // SEARCH_CHECKED_OK: targets plus ANALYSIS_OK produced a contract of
    // [SearchCheckedAcquired, SearchCheckedAcquired] that could be
    // satisfied without reading any file. Patch G added the same check
    // in infer_contract's intent-detection path, but that path is
    // bypassed because declared_criteria_contract returns early when
    // any recognized criterion is present. The fix must live HERE.
    //
    // SEARCH_CHECKED_OK accepts documented no-match as success, so it
    // cannot establish that source was inspected. SEARCH_CODE_OK
    // requires matches to be found, which is genuine evidence that
    // code exists at the target. Only the checked form needs the
    // additional constraint.
    let has_analysis_signal =
        marker_declared(criteria_text, "ANALYSIS_OK") || requires_semantic_verification(full_text);
    let has_checked_search = criteria_text.contains("SEARCH_CHECKED_OK:");
    let has_explicit_read_or_positive_search = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadMarkerAcquired
                | CompletionCondition::ReadFunctionMarkerAcquired { .. }
                | CompletionCondition::SearchTermAcquired { .. }
        )
    });
    let is_inherit_only = marker_declared(criteria_text, "DAG_LINEAGE_OK")
        || criteria_text.contains("LINEAGE MODE: INHERIT_ONLY");
    if (only_search_markers || has_output)
        && !has_explicit_read_or_positive_search
        && !is_inherit_only
        && has_analysis_signal
        && has_checked_search
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired))
    {
        conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
    }

    // ANALYSIS_OK means the deliverable is the halt report itself. A
    // node that declares ANALYSIS_OK must produce one, no matter what
    // other criteria it carries. Without this, a SEARCH_CHECKED_OK +
    // ANALYSIS_OK node can satisfy its physical criteria and terminate
    // without emitting the report its objective asked for.
    if marker_declared(criteria_text, "ANALYSIS_OK")
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
    {
        conditions.push(CompletionCondition::HaltDelivered);
    }

    let has_source_mutation = conditions.iter().any(|c| match c {
        CompletionCondition::PatchMarkerAcquired
        | CompletionCondition::PatchPathAcquired { .. } => true,
        CompletionCondition::WritePathAcquired { path } => path.trim().ends_with(".rs"),
        _ => false,
    });
    Some(SubgoalContract {
        node_id: node_id.to_string(),
        objective: full_text.to_string(),
        is_mutation_task: if read_only { has_source_mutation } else { has_output },
        read_only,
        conditions,
        required_artifact_paths,
    })
}

impl SubgoalCompletionEngine {
    fn infer_contract_raw(node_id: &str, objective: &str) -> SubgoalContract {
        let scopes = MissionScopes::parse(objective);
        let inference_text = scopes.inference_text();
        let objective: &str = &inference_text;

        let obj_lower = objective.trim().to_lowercase();
        let classify_text = obj_lower
            .strip_prefix("objective:")
            .or_else(|| obj_lower.strip_prefix("objective"))
            .unwrap_or(&obj_lower)
            .trim();

        let mut conditions = Vec::new();
        let mut is_mutation_task = false;

        // READ-ONLY INTENT DETECTION.
        //
        // When the mission declares read-only intent, set this flag on the
        // contract. The cortical loop's handle_execute refuses every write,
        // patch, and synthesize action when this flag is set, before the
        // ActionGate is consulted. This is an absolute block: it does not
        // depend on the strategist's proposal, the critic's approval, or
        // the planner's DAG shape.
        //
        // The heuristic matches the declaration forms used by real
        // missions. Matching is on the already-lowercased objective text,
        // so case is irrelevant. See also cortical_loop::handle_execute.
        // Marker-string authority lives in the criteria block, not in
        // the whole mission text. A mission that merely *discusses* a
        // marker (e.g. an audit documenting the executor) must not be
        // treated as declaring that marker as a requirement.
        // FOREVER FIX: only *source* mutation criteria force read_only=false.
        // A report WRITE_OK of a non-.rs path must not disarm read-only intent.
        let declared_source_mutation = scopes.criteria.contains("PATCH_FUNCTION_OK:")
            || scopes.criteria.contains("DIFF_PATCH_OK:")
            || scopes.criteria.contains("REPLACE_LINES_OK:")
            || scopes.criteria.lines().any(|l| {
                let t = l.trim_start();
                t.starts_with("WRITE_OK:")
                    && t.strip_prefix("WRITE_OK:")
                        .map(|p| p.trim().ends_with(".rs"))
                        .unwrap_or(false)
            });
        let read_only = !declared_source_mutation
            && (detect_read_only(objective)
                || detect_read_only(scopes.root_directive)
                || crate::cortical::read_only_gate::mission_read_only_intent(objective)
                || crate::cortical::read_only_gate::mission_read_only_intent(
                    scopes.root_directive,
                ));

        if let Some(contract) =
            declared_criteria_contract(node_id, scopes.criteria, objective, read_only)
        {
            return contract;
        }

        // Explicit PATCH_FUNCTION_OK contract.
        //
        // Guarded by !read_only so a READ-ONLY mission whose text also
        // mentions patch_function cannot produce a mutation condition.
        // Without this, the contract would carry PatchMarkerAcquired
        // alongside read_only = true, and the invariant "read-only never
        // mutates" would rely solely on the execute-time refusal in
        // cortical_loop::handle_execute rather than being true by
        // construction.
        if (scopes.criteria.contains("PATCH_FUNCTION_OK:")
            || (classify_text.contains("patch_function")
                && !classify_text.contains("read_function")))
            && !read_only
        {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::PatchMarkerAcquired],
                is_mutation_task: true,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // Explicit READ_FUNCTION_OK contract:
        if let Some(pos) = scopes.criteria.find("READ_FUNCTION_OK:") {
            let remainder = &scopes.criteria[pos + "READ_FUNCTION_OK:".len()..];
            let target =
                remainder.lines().next().unwrap_or("").trim().trim_matches('`').trim_matches('"');
            let mut parts = target.splitn(2, ':');
            let path = parts.next().unwrap_or("").trim().to_string();
            let func = parts.next().unwrap_or("").trim().to_string();
            if !path.is_empty() && !func.is_empty() {
                return SubgoalContract {
                    node_id: node_id.to_string(),
                    objective: objective.to_string(),
                    conditions: vec![CompletionCondition::ReadFunctionMarkerAcquired {
                        path,
                        function_name: func,
                    }],
                    is_mutation_task: false,
                    read_only,
                    required_artifact_paths: Vec::new(),
                };
            }
        }

        if objective.contains("LINEAGE MODE: INHERIT_ONLY")
            || classify_text.contains("lineage mode: inherit_only")
            || is_lineage_inherit_only_objective(classify_text)
        {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::LineageEvidenceAcquired],
                is_mutation_task: false,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // Negative-evidence probes (e.g. "read a nonexistent file, then halt"): the target
        // path is declared absent, so ReadPathAcquired can never be met. The halt that
        // quotes the substrate failure is the deliverable; the verifier still judges it.
        if is_negative_evidence_probe(classify_text) {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::HaltDelivered],
                is_mutation_task: false,
                read_only: true,
                required_artifact_paths: Vec::new(),
            };
        }

        // Inline-analysis contract: no reads, searches, report writes, or belief threshold.
        let has_non_source_write_ok = extract_all_named_targets(scopes.criteria, "WRITE_OK:")
            .into_iter()
            .any(|p| !p.trim().ends_with(".rs"));
        if marker_declared(scopes.criteria, "ANALYSIS_OK")
            && !scopes.criteria.contains("READ_OK:")
            && !scopes.criteria.contains("SEARCH_CODE_OK:")
            && !scopes.criteria.contains("SEARCH_CHECKED_OK:")
            && !has_non_source_write_ok
        {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::HaltDelivered],
                is_mutation_task: false,
                read_only: true,
                required_artifact_paths: Vec::new(),
            };
        }

        // Native host observation is a physical execution contract.
        // It must take precedence over generic "inspect/investigate" source
        // analysis because the requested facts exist only in live host state.
        if is_host_observation_objective(classify_text) {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::CommandExecutionVerified {
                    command: "uptime; df -h /; free -m".to_string(),
                }],
                is_mutation_task: false,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // A directive that LEADS with an explicit command verb
        // ("Execute ...", "Run ...") followed by a recognized binary is a
        // command objective, not a mutation objective, even when its
        // verification clause references a previously-applied "patch" as
        // a noun. This mirrors the precedence of `generate_hypotheses`,
        // which checks `extract_required_command` before any patch/write
        // intent detection. Without this check, `infer_contract` would
        // classify "Execute cargo check -p foo to verify the patch
        // compiles" as a mutation task and require PatchMarkerAcquired,
        // which command execution can never satisfy.
        //
        // The guard is intentionally narrow: only apply when the
        // directive *begins* with the command verb, so that a compound
        // directive like "Patch X and then run cargo check" is not
        // silently downgraded to a command-only contract that discards
        // the patch requirement.
        // The mathematical planner emits this explicit contract marker.
        // It is a protocol boundary, not inference from arbitrary evidence
        // strings such as "ALL TABLE".
        if objective.contains("MATHEMATICAL_EXECUTION_VERIFIED:") {
            if let Some(command) = extract_required_command(objective) {
                return SubgoalContract {
                    node_id: node_id.to_string(),
                    objective: objective.to_string(),
                    conditions: vec![CompletionCondition::MathematicalExecutionVerified {
                        command,
                    }],
                    is_mutation_task: false,
                    read_only,
                    required_artifact_paths: Vec::new(),
                };
            }
        }

        let leads_with_command_verb =
            classify_text.starts_with("execute ") || classify_text.starts_with("run ");
        if leads_with_command_verb {
            if let Some(command) = extract_required_command(objective) {
                return SubgoalContract {
                    node_id: node_id.to_string(),
                    objective: objective.to_string(),
                    conditions: vec![CompletionCondition::CommandExecutionVerified { command }],
                    is_mutation_task: false,
                    read_only,
                    required_artifact_paths: Vec::new(),
                };
            }
        }

        // Detect every material intent independently.
        //
        // A compound objective such as:
        //   read X, search Y, analyze findings, write Z
        //
        // must produce an AND contract:
        //   READ + SEARCH + WRITE + evidence threshold
        //
        // Previously the write/mutation branch was mutually exclusive with
        // reconnaissance, causing WRITE_OK to masquerade as full completion.

        let has_patch =
            any_word_unnegated(classify_text, &["patch", "apply", "fix", "remediate", "mutate"]);

        let has_write = any_word_unnegated(
            classify_text,
            &["write", "export", "save", "implement", "integrate", "create", "synthesize"],
        );

        let has_read_intent =
            any_word_unnegated(classify_text, &["read", "inspect", "examine", "review", "open"]);

        let has_search_memory_intent =
            any_word_unnegated(classify_text, &["searchmemory", "search_memory"])
                || (any_word_unnegated(classify_text, &["search"])
                    && any_word_unnegated(classify_text, &["memory"])
                    && !is_host_observation_objective(classify_text));

        let has_search_intent =
            any_word_unnegated(classify_text, &["search", "find", "scan", "grep", "locate"])
                && !has_search_memory_intent;

        let has_analysis_intent = any_word_unnegated(
            classify_text,
            &[
                "analyze",
                "analyse",
                "analysis",
                "investigate",
                "audit",
                "compare",
                "comparison",
                "synthesize",
                "synthesis",
            ],
        );

        // EXPLICIT NATIVE TOOL CONTRACT:
        // SearchMemory is authoritative when explicitly requested. Do not
        // reinterpret the directive as filesystem search, source analysis,
        // command execution, or a generic belief-threshold task.
        // SearchMemory is authoritative when explicitly requested -- BUT
        // when the mission ALSO names path-bound criteria (READ_OK:,
        // WRITE_OK:), do not discard them. Fall through so the intent
        // block below preserves every declared criterion.
        let has_explicit_path_bound = scopes.criteria.contains("READ_OK:")
            || scopes.criteria.contains("WRITE_OK:")
            || scopes.criteria.contains("SEARCH_CODE_OK:")
            || scopes.criteria.contains("SEARCH_CHECKED_OK:")
            || scopes.criteria.contains("SEARCH_MEMORY_OK:")
            || scopes.criteria.contains("PATCH_FUNCTION_OK:")
            || scopes.criteria.contains("READ_FUNCTION_OK:");
        if has_search_memory_intent && !has_explicit_path_bound {
            return SubgoalContract {
                node_id: node_id.to_string(),
                objective: objective.to_string(),
                conditions: vec![CompletionCondition::SearchMemoryMarkerAcquired],
                is_mutation_task: false,
                read_only,
                required_artifact_paths: Vec::new(),
            };
        }

        // Detect explicit path-bound criteria. When present, they are
        // authoritative for their respective category: emit one typed
        // condition per named target instead of the path-blind default.
        // Every OTHER declared criterion is preserved.
        let read_targets = extract_all_named_targets(scopes.criteria, "READ_OK:");
        let write_targets = extract_all_named_targets(scopes.criteria, "WRITE_OK:");
        let search_code_terms = extract_all_named_targets(scopes.criteria, "SEARCH_CODE_OK:");
        let search_checked_targets =
            extract_all_named_targets(scopes.criteria, "SEARCH_CHECKED_OK:");
        let search_memory_terms = extract_all_named_targets(scopes.criteria, "SEARCH_MEMORY_OK:");
        let has_path_bound_reads = !read_targets.is_empty();
        let has_path_bound_writes = !write_targets.is_empty();
        let has_search_code_marker = !search_code_terms.is_empty();
        let has_search_checked_marker = !search_checked_targets.is_empty();
        let has_search_memory_marker = !search_memory_terms.is_empty();

        if has_patch && !read_only {
            is_mutation_task = true;
            conditions.push(CompletionCondition::PatchMarkerAcquired);
        }

        // FOREVER FIX: report writes (non-.rs) must not set is_mutation_task.
        // That flag arms the POST-READ MUTATION PIVOT; only real source
        // mutation may set it.
        if (has_write || has_path_bound_writes) && !read_only {
            let any_source_write = write_targets.iter().any(|p| p.trim().ends_with(".rs"));
            if any_source_write {
                is_mutation_task = true;
            }
            if has_path_bound_writes {
                for path in &write_targets {
                    conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
                }
            } else {
                conditions.push(CompletionCondition::WriteMarkerAcquired);
            }
        }

        let structural_target = structural_analysis_target(objective);
        let structural_search_contract = structural_target.is_some()
            && !has_path_bound_reads
            && !has_search_code_marker
            && !has_search_checked_marker
            && !has_patch
            && !has_write
            && !objective.contains("READ_FUNCTION_OK:");

        if has_path_bound_reads {
            for path in &read_targets {
                conditions.push(CompletionCondition::ReadPathAcquired { path: path.clone() });
            }
        } else if has_read_intent && !has_search_code_marker && !structural_search_contract {
            conditions.push(CompletionCondition::ReadMarkerAcquired);
        }

        if structural_search_contract {
            let path = structural_target.as_ref().expect("structural target checked above");

            conditions
                .push(CompletionCondition::SearchTermAcquired { term: format!("{}:fn", path) });
        } else if has_search_code_marker {
            for term in &search_code_terms {
                conditions.push(CompletionCondition::SearchTermAcquired { term: term.clone() });
            }
        } else if has_search_intent {
            conditions.push(CompletionCondition::SearchMarkerAcquired);
        }

        for target in &search_checked_targets {
            conditions.push(CompletionCondition::SearchCheckedAcquired { target: target.clone() });
        }

        if has_search_memory_intent || has_search_memory_marker {
            conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
        }

        // Analysis/investigation over source code requires actual source
        // evidence. This is deliberately independent of WRITE_OK.
        // SourceCodeEvidenceRequired is skipped ONLY when path-bound reads
        // exist. Named reads are strictly stronger than "any source file".
        // Skip when a stronger SEARCH_CODE_OK: criterion already exists.
        //
        // NOTE: SEARCH_CHECKED_OK does NOT skip this. A checked-search
        // criterion proves a search ran; it does not prove source was read.
        // Removing the historical suppression closes the run a4530759
        // search-only-completion loophole. See also outcome_verifier's
        // SourceCodeEvidenceRequired arm, which now requires an actual
        // [READ_OK]/[READ_CHUNK_OK] path.
        if (has_analysis_intent || (has_read_intent && has_search_intent))
            && !has_path_bound_reads
            && !has_search_code_marker
            && !structural_search_contract
        {
            conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
        }

        // Recon-only objectives still need a belief threshold. A mission
        // that names specific READ_OK: targets counts as recon: the named
        // reads are the reconnaissance contract.
        let has_recon = has_read_intent
            || has_search_intent
            || has_analysis_intent
            || has_path_bound_reads
            || has_search_checked_marker
            || has_search_memory_marker;

        // A contract whose substantive conditions are exclusively search
        // markers does not need a belief threshold. The search marker is
        // itself the physical evidence; the threshold requires an
        // additional level of cognitive confidence that a search
        // producing its matches does not, by itself, generate. That has
        // blocked completion of search-only nodes whose physical criteria
        // were already satisfied -- the post-search expansion in the
        // cortical loop would inject read_file hypotheses to raise
        // belief, and the injected strategy would pin the node in a loop
        // instead of completing on the search result it already had.
        //
        // A belief threshold is still added when the contract requires
        // reads, writes, patches, or analysis: in those cases belief is
        // a proxy for "the cortex explored enough" before mutating the
        // substrate or committing to an analysis conclusion.
        let only_search_markers = !conditions.is_empty()
            && conditions.iter().all(|c| {
                matches!(
                    c,
                    CompletionCondition::SearchTermAcquired { .. }
                        | CompletionCondition::SearchCheckedAcquired { .. }
                        | CompletionCondition::SearchMarkerAcquired
                        | CompletionCondition::SearchMemoryMarkerAcquired
                )
            });

        if has_recon {
            if !only_search_markers {
                let threshold =
                    if has_write || has_patch || has_path_bound_writes { 0.75 } else { 0.65 };
                conditions.push(CompletionCondition::MinBeliefScore(threshold));
            }
        } else if !has_write && !has_patch {
            // Pure command objectives require physical evidence for the
            // exact requested command. A generic [CMD_OK] only proves that
            // some command succeeded and is therefore insufficient.
            if let Some(command) = extract_required_command(objective) {
                conditions.push(CompletionCondition::CommandExecutionVerified { command });
            } else {
                // Preserve the legacy contract only when the objective does
                // not expose a command string that can be bound deterministically.
                conditions.push(CompletionCondition::CommandMarkerAcquired);
            }
        }

        // When the mission declares read-only intent, no artifact can be
        // produced -- handle_execute refuses every write/patch/synthesize
        // action -- so required_artifact_paths must be empty. Otherwise
        // ContractEvaluator would demand a [WRITE_OK] marker for a path
        // that can never be written, and the node would never satisfy its
        // contract.
        // REPORT-UNDER-READONLY: read-only protects source, not report deliverables.
        // Non-.rs WRITE_OK / required artifacts remain; .rs writes stay blocked.
        let mut arts = extract_required_artifact_paths(objective);
        if read_only {
            arts.retain(|a| !a.path.trim().ends_with(".rs"));
        }
        if read_only {
            // Emit path-bound report writes from criteria (non-.rs only).
            for path in extract_all_named_targets(scopes.criteria, "WRITE_OK:") {
                if path.trim().ends_with(".rs") {
                    continue;
                }
                if !conditions.iter().any(|c| matches!(
                    c,
                    CompletionCondition::WritePathAcquired { path: p } if p == &path
                )) {
                    conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
                }
                if !arts.iter().any(|a| a.path == path) {
                    arts.push(crate::completion_engine::ArtifactSpec {
                        path: path.clone(),
                        reason: "report deliverable under read-only audit".into(),
                    });
                }
            }
        }
        if !read_only
            && !arts.is_empty()
            && !conditions.iter().any(|c| {
                matches!(
                    c,
                    CompletionCondition::PatchMarkerAcquired
                        | CompletionCondition::PatchPathAcquired { .. }
                        | CompletionCondition::WriteMarkerAcquired
                        | CompletionCondition::WritePathAcquired { .. }
                )
            })
        {
            conditions.push(CompletionCondition::WriteMarkerAcquired);
        }

        if marker_declared(scopes.criteria, "ANALYSIS_OK")
            && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
        {
            conditions.push(CompletionCondition::HaltDelivered);
        }

        crate::completion_engine::SubgoalContract {
            node_id: node_id.to_string(),
            objective: objective.to_string(),
            conditions,
            is_mutation_task,
            read_only,
            required_artifact_paths: arts,
        }
    }

    /// Public entry point. Runs `infer_contract_raw` then merges prose
    /// deliverables from the objective into the contract regardless of
    /// which internal code path produced it.  Fixes run 5dddb6d8: a
    /// HaltDelivered-only contract dropped "write the result to X.md"
    /// because prose artifact extraction was never reached.
    pub fn infer_contract(node_id: &str, objective: &str) -> SubgoalContract {
        let mut contract = Self::infer_contract_raw(node_id, objective);
        let scopes = MissionScopes::parse(objective);
        // Merge prose deliverables from the node's objective, never from the
// criteria block (marker strings are handled by
// declared_criteria_contract). The root directive (original user
// prompt) is consulted only as a fallback when the objective shows
// output intent (a write-verb) but names no deliverable itself and the
// contract declares no artifacts -- the run 5dddb6d8 shape ("write the
// result to X.md"). A node whose objective carries no write-verb
// (execute / verify / read) must NOT adopt root-directive targets:
// that leaked task_1's `sys_monitor_v2.py` into task_2's contract and
// rejected its valid halt ("Terminal HALT rejected"). Within a clause,
// extract_required_artifact_paths's nearest-verb rule resolves
// read/write attribution.
let objective_has_output_intent = scopes
    .objective
    .split(|c: char| !c.is_ascii_alphanumeric())
    .any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "write"
                | "save"
                | "export"
                | "synthesize"
                | "create"
                | "implement"
                | "integrate"
                | "add"
        )
    });
let merge_text = if !scopes.root_directive.is_empty()
    && objective_has_output_intent
    && extract_required_artifact_paths(scopes.objective).is_empty()
    && contract.required_artifact_paths.is_empty()
{
    format!("{}\n{}", scopes.objective, scopes.root_directive)
} else {
    scopes.objective.to_string()
};
Self::merge_prose_deliverables(&mut contract, &merge_text);
        contract
    }

    /// Extract prose write targets from the objective and ensure each is
    /// represented by a `WritePathAcquired` condition and an artifact spec.
    /// Idempotent: never duplicates an already-present path.  Read-only
    /// protection: `.rs` paths are skipped; non-`.rs` report deliverables
    /// survive even under read-only.
    fn merge_prose_deliverables(contract: &mut SubgoalContract, objective: &str) {
        let prose_targets = extract_required_artifact_paths(objective);
        for art in prose_targets {
            // Skip only when the WritePathAcquired condition is already
            // present.  Command-path and halt-only contracts add the
            // artifact to required_artifact_paths with a generic
            // WriteMarkerAcquired but no path-bound WritePathAcquired;
            // the old `already` check saw the artifact and skipped,
            // leaving the prose deliverable ungated.
            let has_condition = contract.conditions.iter().any(|c| {
                matches!(c,
                    CompletionCondition::WritePathAcquired { path }
                        if *path == art.path)
            });
            if has_condition {
                continue;
            }
            if contract.read_only && art.path.trim().ends_with(".rs") {
                continue;
            }
            contract
                .conditions
                .push(CompletionCondition::WritePathAcquired {
                    path: art.path.clone(),
                });
            if !contract.required_artifact_paths.iter().any(|a| a.path == art.path) {
                contract.required_artifact_paths.push(art);
            }
        }
    }

    pub fn evaluate(contract: &SubgoalContract, local_evidence: &str, belief_score: f32) -> bool {
        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
            local_evidence,
            belief_score,
            &contract.conditions,
        )
    }

    /// Returns true when every non-output condition required for
    /// reconnaissance has been satisfied.
    ///
    /// Write/Patch conditions are deliberately excluded because this
    /// gate authorizes the transition INTO the output phase.
    pub fn reconnaissance_complete(
        contract: &SubgoalContract,
        local_evidence: &str,
        belief_score: f32,
    ) -> bool {
        let recon_conditions: Vec<CompletionCondition> = contract
            .conditions
            .iter()
            .filter(|condition| {
                !matches!(
                    condition,
                    CompletionCondition::WriteMarkerAcquired
                        | CompletionCondition::PatchMarkerAcquired
                        | CompletionCondition::PatchPathAcquired { .. }
                        | CompletionCondition::WritePathAcquired { .. }
                        // Belief is an outcome of the work, not a prerequisite for
                        // the write phase. Still enforced at halt.
                        | CompletionCondition::MinBeliefScore(_)
                        // Bare CommandMarkerAcquired must not block write-phase
                        // entry. READ_OK+WRITE_OK missions can carry a residual
                        // CommandMarkerAcquired; requiring [CMD_OK] kept
                        // recon_ready/write_phase_ready false for the full turn
                        // budget (live audit 2026-11-12). Bound
                        // CommandExecutionVerified remains a recon gate.
                        | CompletionCondition::CommandMarkerAcquired
                        // A delivered halt is what the recon->halt phase transition
                        // produces; requiring it here makes the transition unreachable.
                        | CompletionCondition::HaltDelivered
                )
            })
            .cloned()
            .collect();

        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
            local_evidence,
            belief_score,
            &recon_conditions,
        )
    }
}

fn extract_required_artifact_paths(objective: &str) -> Vec<ArtifactSpec> {
    let mut out: Vec<ArtifactSpec> = Vec::new();
    let exts = ["md", "json", "rs", "toml", "yaml", "yml", "txt", "py"];
    let tokens: Vec<&str> = objective.split_whitespace().collect();
    let write_words =
        ["write", "save", "export", "synthesize", "create", "implement", "integrate", "add"];
    let read_words = ["read", "reading", "inspect", "inspecting"];

    for (i, tok) in tokens.iter().enumerate() {
        // Completion criteria such as `WRITE_OK:host_report.md` are
        // evidence tokens, not artifact paths. Never allow a marker prefix
        // to contaminate ArtifactSpec.path.
        let trimmed = tok
            .trim_matches(|c: char| {
                !c.is_alphanumeric() && c != '.' && c != '/' && c != '_' && c != '-'
            })
            .trim_end_matches('.');
        // A token that carried a WRITE_OK: / DIFF_PATCH_OK: prefix is
        // itself a write declaration. The prefix is authoritative; the
        // scan-back for a write verb is only needed for unmarked file
        // mentions. Without this, a `WRITE_OK:<path>` under a
        // "MANDATORY NODE SUCCESS CRITERIA:" header had no adjacent
        // write verb, was silently ignored, and left the mission
        // contract with no required artifacts -- so write_phase_ready
        // never became true and every write proposal was rejected as a
        // STRATEGY VIOLATION against the reconnaissance strategy.
        let was_criterion_marked =
            trimmed.starts_with("WRITE_OK:") || trimmed.starts_with("DIFF_PATCH_OK:");

        let clean = trimmed
            .strip_prefix("WRITE_OK:")
            .or_else(|| trimmed.strip_prefix("DIFF_PATCH_OK:"))
            .unwrap_or(trimmed);

        if exts.iter().any(|ext| clean.ends_with(&format!(".{}", ext)))
            && (clean.contains('/') || clean.contains('.'))
        {
            // Scan back to the start of this file mention's clause (comma boundary,
            // capped at 30 tokens) and resolve the nearest verb in the clause so read-only
            // or test-runner clauses do not inherit write targets from earlier clauses.
            let min_start = i.saturating_sub(30);
            let mut start = i;
            while start > min_start && !tokens[start - 1].ends_with(',') {
                start -= 1;
            }
            // Nearest-verb rule: walk backward from the path to the first verb in
// the clause. A read-verb drops the path, a write-verb registers it,
// and no verb means "do not assume write".
            let is_write_tgt = was_criterion_marked
                || tokens[start..i]
                    .iter()
                    .rev()
                    .find_map(|w| {
                        let wl = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
                        if write_words.contains(&wl.as_str()) {
                            Some(true)
                        } else if read_words.contains(&wl.as_str()) {
                            Some(false)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(false);

            // Only register a required write target on an explicit write-verb match in
            // this clause. An ambiguous mention with no write signal must NOT default to
            // "write" -- that risks overwriting a file that was meant to be read only.
            if is_write_tgt && !out.iter().any(|a| a.path == clean) {
                out.push(ArtifactSpec {
                    path: clean.to_string(),
                    reason: "output_deliverable".into(),
                });
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::{requires_semantic_verification, CompletionCondition, SubgoalCompletionEngine};

    #[test]
    fn semantic_verification_classifier_requires_analysis_ok_semantic_gate() {
        assert!(
            requires_semantic_verification("ANALYSIS_OK"),
            "ANALYSIS_OK must require semantic verification"
        );
    }

    #[test]
    fn semantic_verification_classifier_covers_analysis_objectives() {
        let semantic_objectives = [
            "Analyze the implementation",
            "Investigate the failure",
            "Perform a final audit",
            "Compare the two implementations",
            "Synthesize the findings",
            "Verify the stated invariant",
            "Compute the resulting value",
            "Check the contract",
            "Derive the conclusion",
        ];

        for objective in semantic_objectives {
            assert!(
                super::requires_semantic_verification(objective),
                "semantic objective was not classified: {objective}"
            );
        }
    }

    #[test]
    fn semantic_verification_classifier_covers_host_investigation_and_reporting() {
        let semantic_objectives = [
            "Perform a read-only investigation and report the current host uptime, filesystem capacity for /, available memory/RAM, and load average.",
            "Determine the current host uptime and report the findings.",
            "Perform an investigation and report the results.",
        ];

        for objective in semantic_objectives {
            assert!(
                requires_semantic_verification(objective),
                "Expected semantic verification for: {objective}"
            );
        }
    }

    #[test]
    fn semantic_verification_classifier_rejects_physical_only_objectives() {
        let physical_objectives = [
            "Read crates/runtime_core/src/lib.rs",
            "Search for SEARCH_CODE_OK:foo",
            "Execute cargo check -p nexus_runtime_core",
            "Run uptime; df -h /; free -m",
        ];

        for objective in physical_objectives {
            assert!(
                !super::requires_semantic_verification(objective),
                "physical-only objective was incorrectly classified as semantic: {objective}"
            );
        }
    }

    #[test]
    fn semantic_verification_classifier_coverage_table() {
        // Coverage table for `requires_semantic_verification`.
        //
        // The classifier gates every terminal completion shortcut in
        // `cortical_loop.rs` (five call sites as of this writing). A
        // false negative here is a silent completion-authority leak: a
        // semantic objective completes on a single physical marker
        // without ever passing through `verify_outcome`. A false
        // positive merely costs turns.
        //
        // Broader than `semantic_verification_classifier_covers_analysis_objectives`:
        // sweeps additional verbs, present-participle forms, and compound
        // objectives. Collects ALL mismatches into a Vec before asserting,
        // so one run reveals every gap in the classifier's word list.
        let should_trigger: &[(&str, &str)] = &[
            // Base-form verbs already asserted by the sibling test.
            ("Analyze the implementation", "base verb: analyze"),
            ("Investigate the failure", "base verb: investigate"),
            ("Perform a final audit", "base verb: audit"),
            ("Compare the two implementations", "base verb: compare"),
            ("Synthesize the findings", "base verb: synthesize"),
            ("Verify the stated invariant", "base verb: verify"),
            ("Compute the resulting value", "base verb: compute"),
            ("Check the contract", "base verb: check"),
            ("Derive the conclusion", "base verb: derive"),
            ("Determine the root cause", "base verb: determine"),
            ("Report the results", "base verb: report"),
            // Verbs/nouns frequently emitted by the LLM planner that are
            // NOT exercised by the sibling test.
            ("Review the implementation and explain the failure modes", "review / explain"),
            ("Assess the remediation strategy", "assess"),
            ("Evaluate the compiler output", "evaluate"),
            ("Summarize the audit findings", "summarize"),
            ("Interpret the error trace", "interpret"),
            ("Reason about the invariant", "reason"),
            ("Critique the proposal", "critique"),
            ("Examine the call graph", "examine"),
            // Present-participle forms. The classifier's token matcher
            // compares whole tokens case-insensitively; if the word list
            // contains only the base form, these will not match.
            ("Analyzing the call graph", "present participle: analyzing"),
            ("Investigating the failure mode", "present participle: investigating"),
            ("Reviewing the implementation", "present participle: reviewing"),
            ("Evaluating the compiler output", "present participle: evaluating"),
            ("Assessing the remediation strategy", "present participle: assessing"),
            // Compound objectives: a semantic word must still trigger even
            // when a physical verb appears earlier in the same objective.
            ("Read the file and analyze the implementation", "compound: read + analyze"),
            ("Search for the symbol, then summarize the findings", "compound: search + summarize"),
        ];

        // Objectives that MUST NOT be classified as semantic: purely
        // physical work whose completion is provable from a single marker.
        let should_not_trigger: &[&str] = &[
            "Read crates/runtime_core/src/lib.rs",
            "Search for SEARCH_CODE_OK:foo",
            "Execute cargo check -p nexus_runtime_core",
            "Run uptime; df -h /; free -m",
            "READ_OK:crates/runtime_core/src/router.rs",
            "SEARCH_CODE_OK:compiler_critic",
            "PATCH_FUNCTION_OK:crates/runtime_core/src/foo.rs:bar",
        ];

        let mut missing: Vec<(&str, &str)> = Vec::new();
        for (objective, category) in should_trigger {
            if !requires_semantic_verification(objective) {
                missing.push((objective, category));
            }
        }

        let mut false_positives: Vec<&str> = Vec::new();
        for objective in should_not_trigger {
            if requires_semantic_verification(objective) {
                false_positives.push(objective);
            }
        }

        assert!(
            missing.is_empty(),
            "classifier missed {} semantic objective(s) - add the missing \
             word(s) to the `any_word_unnegated` list in \
             `requires_semantic_verification`:\n  - {}",
            missing.len(),
            missing
                .iter()
                .map(|(obj, cat)| format!("[{cat}] {obj}"))
                .collect::<Vec<_>>()
                .join("\n  - ")
        );
        assert!(
            false_positives.is_empty(),
            "classifier false-positived {} physical objective(s) - \
             these must short-circuit before the word check:\n  - {}",
            false_positives.len(),
            false_positives.join("\n  - ")
        );
    }

    #[test]
    fn read_only_mission_sets_flag() {
        let mission = "Perform a READ-ONLY final audit of the compiler-remediation implementation.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(contract.read_only, "READ-ONLY mission must set read_only");
        assert!(
            !contract.is_mutation_task,
            "READ-ONLY mission must not be classified as a mutation task"
        );
    }

    #[test]
    fn read_only_audit_only_phrase_sets_flag() {
        let mission = "Audit only. Do NOT modify any source files.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(contract.read_only);
    }

    #[test]
    fn read_only_suppresses_write_even_with_synthesize_language() {
        // The exact shape that caused the 2026-09-14 audit-run report
        // write: a READ-ONLY mission whose DAG node objective also says
        // "synthesize the final report". The read-only declaration wins;
        // no write condition may be pushed and no required artifact may
        // be retained.
        let mission = "Perform a comprehensive READ-ONLY final audit.                        In section 3 synthesize the final report.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(contract.read_only, "READ-ONLY must be detected");
        assert!(
            !contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WriteMarkerAcquired
                    | CompletionCondition::WritePathAcquired { .. }
                    | CompletionCondition::PatchMarkerAcquired
                    | CompletionCondition::PatchPathAcquired { .. }
            )),
            "read-only mission must not require any write or patch condition"
        );
        assert!(
            contract.required_artifact_paths.is_empty(),
            "read-only mission must not carry required artifact paths"
        );
    }

    #[test]
    fn declared_patch_criterion_overrides_objective_scope_restriction() {
        let mission = r#"OBJECTIVE: Add a doc comment immediately above foo without changing its behavior or signature. Do not change any other code.

MANDATORY NODE SUCCESS CRITERIA:
PATCH_FUNCTION_OK:crates/foo.rs:foo
"#;

        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(!contract.read_only);
        assert!(contract.is_mutation_task);
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )));
    }

    #[test]
    fn read_only_patch_mission_does_not_produce_mutation_condition() {
        let mission = "READ-ONLY audit. Do not modify source. Apply a patch_function to fix any issues found.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(contract.read_only);
        assert!(!contract.is_mutation_task);

        assert!(!contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::WritePathAcquired { .. }
        )));
    }

    #[test]
    fn non_read_only_mission_preserves_write_contract() {
        let mission = "Write model_routing_analysis.md documenting the results.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(!contract.read_only, "non-read-only mission must not set the flag");
    }

    #[test]
    fn host_observation_directive_preserves_command_contract_but_requires_semantic_verification() {
        let directive = "Perform a read-only investigation and report the current host uptime, filesystem capacity for /, available memory/RAM, and load average. Do not use SearchMemory.";

        let contract = SubgoalCompletionEngine::infer_contract("task_1", directive);

        assert_eq!(
            contract.conditions,
            vec![CompletionCondition::CommandExecutionVerified {
                command: "uptime; df -h /; free -m".to_string(),
            }]
        );
        assert!(!contract.is_mutation_task);
        assert!(contract.required_artifact_paths.is_empty());
        assert!(requires_semantic_verification(directive));
    }

    #[test]
    fn explicit_search_memory_directive_creates_marker_only_contract() {
        let directive = "READ-ONLY MEMORY TEST. Do not modify, create, delete, or write any files. Do not execute shell commands. Use the SearchMemory tool to recall prior memory specifically about host observations involving uptime, filesystem or disk capacity, available memory/RAM, and load average. This is a semantic-memory recall test only. After SearchMemory returns, report exactly what memory was retrieved and whether it contained actual host-metric observations.";

        let contract = SubgoalCompletionEngine::infer_contract("task_1", directive);

        assert_eq!(contract.conditions, vec![CompletionCondition::SearchMemoryMarkerAcquired]);
        assert!(!contract.is_mutation_task);
        assert!(contract.required_artifact_paths.is_empty());
    }

    // ------------------------------------------------------------------
    // Path-bound READ_OK / WRITE_OK contract coverage
    // ------------------------------------------------------------------

    // Mission 2 shapes: the gate's two boundary cases, plus the belief
    // convention the widened disjunction depends on. Fixtures mirror the
    // existing SubgoalContract literals; only `conditions` varies.
    fn mk(conditions: Vec<CompletionCondition>) -> crate::completion_engine::SubgoalContract {
        crate::completion_engine::SubgoalContract {
            node_id: "test_node".to_string(),
            objective: "test objective".to_string(),
            conditions,
            is_mutation_task: false,
            read_only: false,
            required_artifact_paths: Vec::new(),
        }
    }

    fn composed_audit_mission(root_context: &str) -> String {
        format!(
            r#"OBJECTIVE: Perform a deterministic code audit of the provided Rust logic.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
- SEARCH_CODE_OK:crates/runtime_core/src:Evidence

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.

ROOT DIRECTIVE CONTEXT:
{}

LINEAGE CONTEXT:
[NO COMPLETED OUTPUT AVAILABLE]"#,
            root_context
        )
    }

    #[test]
    fn root_context_output_labels_do_not_mint_mutation_conditions() {
        let mission = composed_audit_mission(
            r#"Then provide exactly this output format:
ROOT_CAUSE: <both independent defects>
TRACE: <...>
FIX: <the minimal logical correction>
Do not modify any files."#,
        );
        let contract = SubgoalCompletionEngine::infer_contract("task_1", &mission);

        assert!(
            !contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::PatchMarkerAcquired
                    | CompletionCondition::WriteMarkerAcquired
                    | CompletionCondition::WritePathAcquired { .. }
            )),
            "root context must not mint mutation conditions: {:?}",
            contract.conditions
        );
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::SearchTermAcquired { term }
                if term == "crates/runtime_core/src:Evidence"
        )));
        assert!(contract.read_only, "root-level 'Do not modify any files.' must set read_only");
    }

    #[test]
    fn failed_audit_run_contract_is_actually_satisfiable() {
        let mission = composed_audit_mission(
            r#"Provide the output format with a FIX: line.
Do not modify any files."#,
        );
        let contract = SubgoalCompletionEngine::infer_contract("task_1", &mission);

        let evidence = r#"[SEARCH_CODE_OK] Path: crates/runtime_core/src | Query: 'Evidence'
MATCHES:
lib.rs:1:enum Evidence
"#;
        assert!(
            SubgoalCompletionEngine::evaluate(&contract, evidence, 0.5),
            "conditions = {:?}",
            contract.conditions
        );
    }

    #[test]
    fn fix_label_in_objective_alongside_declared_criteria_is_inert() {
        let mission = r#"OBJECTIVE: Identify the defects and report FIX: the correction.

MANDATORY NODE SUCCESS CRITERIA:
SEARCH_CODE_OK:src:gate"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(
            !contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::PatchMarkerAcquired | CompletionCondition::WriteMarkerAcquired
            )),
            "conditions = {:?}",
            contract.conditions
        );
    }

    #[test]
    fn do_not_modify_any_files_sets_read_only() {
        let contract = SubgoalCompletionEngine::infer_contract(
            "t",
            "Audit the report. Do not modify any files.",
        );
        assert!(contract.read_only);
        assert!(contract.required_artifact_paths.is_empty());
    }

    #[test]
    fn lineage_output_cannot_impose_read_only_on_child_node() {
        let mission = r#"OBJECTIVE: Write summary.md of the findings.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:summary.md

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.

ROOT DIRECTIVE CONTEXT:
Summarize the findings.

LINEAGE CONTEXT:
---
[DEPENDENCY LINEAGE FROM task_0]:
The upstream audit was read-only; do not modify any files.
---
"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(!contract.read_only, "lineage text must not impose read-only on the child");
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path } if path == "summary.md"
        )));
        assert_eq!(contract.required_artifact_paths.len(), 1);
    }

    #[test]
    fn wrapped_command_node_preserves_original_criteria() {
        let mission = r#"OBJECTIVE: Execute `cargo check -p math_utils` and report the actual command used and its output as verifiable evidence.

MANDATORY NODE SUCCESS CRITERIA:
CMD_OK

Then complete the original objective:
READ_OK:crates/runtime_core/src/lib.rs

ROOT DIRECTIVE CONTEXT:
Fix the build failure.

LINEAGE CONTEXT:
"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::CommandExecutionVerified { command }
                    if command == "cargo check -p math_utils"
            )),
            "conditions = {:?}",
            contract.conditions
        );
        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::ReadPathAcquired { path }
                    if path == "crates/runtime_core/src/lib.rs"
            )),
            "conditions = {:?}",
            contract.conditions
        );
    }

    #[test]
    fn mission_scopes_exclude_root_and_lineage() {
        let mission = composed_audit_mission("FIX: the correction.\nDo not modify any files.");
        let scopes = super::MissionScopes::parse(&mission);

        assert!(scopes.inference_text().contains("SEARCH_CODE_OK:"));
        assert!(!scopes.inference_text().contains("FIX:"), "leaked");
        assert!(scopes.root_directive.contains("FIX:"));
    }

    #[test]
    fn write_only_declared_contract_carries_no_belief_threshold() {
        let mission = r#"MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:out.md"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(!contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))));
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::WritePathAcquired { path } if path == "out.md"
        )));
    }

    #[test]
    fn report_write_under_readonly_keeps_protection_but_is_a_required_artifact() {
        let mission = r#"OBJECTIVE: Produce the summary artifact.

MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:summary.md

ROOT DIRECTIVE CONTEXT:
Do not modify any files.
LINEAGE CONTEXT:
"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(contract.read_only, "root read-only protection must hold for source");
        assert!(!contract.is_mutation_task, "report write must not arm the mutation pivot");
        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WritePathAcquired { path } if path == "summary.md"
            )),
            "report write must remain a required condition: {:?}",
            contract.conditions
        );
        assert!(
            contract.required_artifact_paths.iter().any(|a| a.path == "summary.md"),
            "report write must be an artifact so write_phase_ready can fire: {:?}",
            contract.required_artifact_paths
        );
    }

    #[test]
    fn analysis_plus_report_write_under_readonly_keeps_report_artifact() {
        let mission = r#"OBJECTIVE: Read-only investigation of the repo. Write the result to mission_01_completion_audit.md.

MANDATORY NODE SUCCESS CRITERIA:
ANALYSIS_OK
WRITE_OK:mission_01_completion_audit.md
"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(contract.read_only, "source read-only protection must hold");
        assert!(!contract.is_mutation_task, "report write must not arm mutation pivot");
        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WritePathAcquired { path }
                    if path == "mission_01_completion_audit.md"
            )),
            "conditions = {:?}",
            contract.conditions
        );
        assert!(
            contract.conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered)),
            "conditions = {:?}",
            contract.conditions
        );
        assert!(
            contract
                .required_artifact_paths
                .iter()
                .any(|a| a.path == "mission_01_completion_audit.md"),
            "artifacts = {:?}",
            contract.required_artifact_paths
        );
    }

    #[test]
    fn declared_source_write_still_disarms_readonly() {
        let mission = r#"OBJECTIVE: Add a helper to lib.rs.

MANDATORY NODE SUCCESS CRITERIA:
WRITE_OK:crates/foo/src/lib.rs

ROOT DIRECTIVE CONTEXT:
Do not modify any files.
LINEAGE CONTEXT:
"#;
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(!contract.read_only, "a .rs write must disarm root read-only");
        assert!(contract.is_mutation_task, "a .rs write must arm the mutation pivot");
    }

    #[test]
    fn belief_shortfall_reads_satisfied_at_the_gate() {
        // MinBeliefScore is the one condition no action can advance. Every
        // gate probe uses belief = 1.0, so it reads satisfied here and
        // proposals flow; the terminal gate passes the live belief, so
        // Complete still waits for the real propagation.
        let contract = mk(vec![
            CompletionCondition::CommandMarkerAcquired,
            CompletionCondition::MinBeliefScore(0.9),
        ]);
        let evidence = "[CMD_OK] Status: exit status: 0\n";
        assert!(SubgoalCompletionEngine::evaluate(&contract, evidence, 1.0));
    }

    #[test]
    fn case_1_twelve_reads_produce_twelve_conditions() {
        let mission = "READ_OK:file1.rs\nREAD_OK:file2.rs\nREAD_OK:file3.rs\nREAD_OK:file4.rs\nREAD_OK:file5.rs\nREAD_OK:file6.rs\nREAD_OK:file7.rs\nREAD_OK:file8.rs\nREAD_OK:file9.rs\nREAD_OK:file10.rs\nREAD_OK:file11.rs\nREAD_OK:file12.rs";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        let paths: Vec<&str> = contract
            .conditions
            .iter()
            .filter_map(|c| match c {
                CompletionCondition::ReadPathAcquired { path } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(paths.len(), 12);
        assert_eq!(paths[0], "file1.rs");
        assert_eq!(paths[11], "file12.rs");
    }

    #[test]
    fn case_2_reads_plus_search_code_preserve_both() {
        let mission = "READ_OK:a.rs\nREAD_OK:b.rs\nSEARCH_CODE_OK:compiler_critic";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert_eq!(
            contract
                .conditions
                .iter()
                .filter(|c| matches!(c, CompletionCondition::ReadPathAcquired { .. }))
                .count(),
            2
        );
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::SearchTermAcquired { term } if term == "compiler_critic"
        )));
    }

    #[test]
    fn case_3_reads_plus_search_memory_preserve_both() {
        let mission = "READ_OK:a.rs\nSEARCH_MEMORY_OK:prior_lessons";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(contract.conditions.iter().any(
            |c| matches!(c, CompletionCondition::ReadPathAcquired { path } if path == "a.rs")
        ));
        assert!(contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::SearchMemoryMarkerAcquired)));
    }

    #[test]
    fn case_8_search_code_plus_search_memory_without_reads_preserves_both() {
        // Regression: when SEARCH_CODE_OK: and SEARCH_MEMORY_OK: are both
        // present without READ_OK:/WRITE_OK:, infer_contract must not take
        // the SearchMemory early-return and silently discard SEARCH_CODE_OK:.
        let mission = "SEARCH_CODE_OK:foo\nSEARCH_MEMORY_OK:bar";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::SearchTermAcquired { term } if term == "foo"
            )),
            "SEARCH_CODE_OK:foo must survive; conditions = {:?}",
            contract.conditions
        );

        assert!(
            contract
                .conditions
                .iter()
                .any(|c| matches!(c, CompletionCondition::SearchMemoryMarkerAcquired)),
            "SEARCH_MEMORY_OK must survive; conditions = {:?}",
            contract.conditions
        );
    }

    #[test]
    fn case_4_reads_plus_all_criteria_preserve_everything() {
        let mission = "READ_OK:a.rs\nREAD_OK:b.rs\nSEARCH_CODE_OK:foo\nSEARCH_MEMORY_OK:bar";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert_eq!(
            contract
                .conditions
                .iter()
                .filter(|c| matches!(c, CompletionCondition::ReadPathAcquired { .. }))
                .count(),
            2
        );
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::SearchTermAcquired { term } if term == "foo"
        )));
        assert!(contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::SearchMemoryMarkerAcquired)));
    }

    #[test]
    fn case_5_path_bound_reads_exclude_source_code_evidence_required() {
        let mission = "Perform a READ-ONLY audit.\nREAD_OK:a.rs\nREAD_OK:b.rs";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(
            !contract
                .conditions
                .iter()
                .any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired)),
            "SourceCodeEvidenceRequired must be omitted when path-bound reads exist"
        );
    }

    #[test]
    fn case_6_path_bound_reads_keep_belief_threshold() {
        let mission = "READ_OK:a.rs\nREAD_OK:b.rs";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))));
    }

    #[test]
    fn search_contract_with_analysis_mission_skips_belief_threshold() {
        // Reproduces the external repository workspace-node failure: a mission whose
        // objective uses analysis words ("inspect", "determine") and
        // whose criteria block names a single SEARCH_CODE_OK: target.
        // Previously the analysis words caused has_recon to fire and the
        // contract acquired MinBeliefScore(0.65) on top of the search
        // marker. The search succeeded at low belief and the threshold
        // blocked completion; the post-search expansion then pinned the
        // node to an unrelated read_file strategy.
        let mission = "Inspect the workspace configuration under vendor/external_repo, \
                      determining the crate count and structure.\n\n\
                      MANDATORY NODE SUCCESS CRITERIA:\n\
                      SEARCH_CODE_OK:vendor/external_repo:Cargo.toml";
        let contract = SubgoalCompletionEngine::infer_contract("node_workspace", mission);

        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::SearchTermAcquired { term }
                if term == "vendor/external_repo:Cargo.toml"
        )));

        assert!(
            !contract
                .conditions
                .iter()
                .any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))),
            "analysis-shaped search-only contract must not carry a belief threshold; conditions = {:?}",
            contract.conditions
        );

        let evidence = "[SEARCH_CODE_OK] Path: vendor/external_repo | Query: 'Cargo.toml'\nMATCHES:\nworkspace member listing\n";
        assert!(SubgoalCompletionEngine::reconnaissance_complete(&contract, evidence, 0.10,));
    }

    #[test]
    fn case_7_search_only_contract_requires_search_marker_only() {
        let mission = "SEARCH_CODE_OK:some_term";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        // The search criterion is present.
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::SearchTermAcquired { term } if term == "some_term"
        )));

        // A search-only contract carries no belief threshold. The search
        // marker is the entire physical contract; requiring a confidence
        // gate above it has blocked completion of nodes whose criteria
        // were already satisfied.
        assert!(
            !contract
                .conditions
                .iter()
                .any(|c| matches!(c, CompletionCondition::MinBeliefScore(_))),
            "search-only contract must not carry a belief threshold; conditions = {:?}",
            contract.conditions
        );

        // Empty evidence does not satisfy the marker.
        assert!(!SubgoalCompletionEngine::reconnaissance_complete(&contract, "", 0.9));

        // Matching evidence satisfies the contract at any belief.
        let search_evidence = "[SEARCH_CODE_OK] Path: src | Query: some_term\nMATCHES:\nline 1\n";
        assert!(SubgoalCompletionEngine::reconnaissance_complete(&contract, search_evidence, 0.0));
        assert!(SubgoalCompletionEngine::reconnaissance_complete(&contract, search_evidence, 0.9));
    }

    #[test]
    fn path_bound_reads_do_not_discard_patch_marker() {
        let mission = "PATCH_FUNCTION_OK:a.rs:foo\nREAD_OK:b.rs";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )));
    }

    #[test]
    fn leading_command_directive_with_patch_noun_gets_command_contract() {
        let directive = "Execute cargo check -p math_utils to verify that the AST patch compiles cleanly with zero errors.";
        let contract = SubgoalCompletionEngine::infer_contract("task_3", directive);

        assert_eq!(
            contract.conditions,
            vec![CompletionCondition::CommandExecutionVerified {
                command: "cargo check -p math_utils".to_string(),
            }]
        );
        assert!(!contract.is_mutation_task);
        assert!(contract.required_artifact_paths.is_empty());
    }

    #[test]
    fn unquoted_cargo_command_extraction() {
        let directive =
            "Execute cargo check -p math_utils to verify that the AST patch compiles cleanly with zero errors.";

        let command = super::extract_required_command(directive);

        assert_eq!(command.as_deref(), Some("cargo check -p math_utils"));
    }

    #[test]
    fn search_memory_evidence_satisfies_native_contract() {
        let directive = "Use the SearchMemory tool to recall prior host observations.";

        let contract = SubgoalCompletionEngine::infer_contract("task_1", directive);

        assert!(SubgoalCompletionEngine::evaluate(
            &contract,
            "[SEARCH_MEMORY_OK] Found semantic context: host_report.md",
            0.10,
        ));
    }
}

// math_command_satisfied() is consumed only by the explicit
// MathematicalExecutionVerified contract in outcome_verifier.rs.

#[cfg(test)]
mod quote_aware_stopper_tests {
    use super::extract_required_command;

    #[test]
    fn commas_inside_a_quoted_argument_do_not_truncate_the_command() {
        let d = r#"Run python3 -c "import math_ops; print(math_ops.divide(10, 0))" using execute_command, patch math_ops.py using patch_function so that dividing by zero returns 0, and re-run the command until it exits successfully with status 0."#;
        assert_eq!(
            extract_required_command(d).as_deref(),
            Some(r#"python3 -c "import math_ops; print(math_ops.divide(10, 0))""#)
        );
    }

    #[test]
    fn unquoted_stoppers_still_apply() {
        let d = "Execute cargo check -p math_utils to verify that the AST patch compiles cleanly with zero errors.";
        assert_eq!(extract_required_command(d).as_deref(), Some("cargo check -p math_utils"));
    }
}

#[cfg(test)]
mod colon_introducer_tests {
    use super::extract_required_command;

    #[test]
    fn run_colon_introducer_with_quoted_commas_extracts_the_command() {
        let d = r#"Use the execute_command tool to run: python3 -c "import math_ops; print(math_ops.divide(10, 0))", and when it fails with a ZeroDivisionError, use the patch_function tool to modify math_ops.py so that dividing by zero returns 0, then re-run the execute_command until it exits successfully with status 0."#;
        assert_eq!(
            extract_required_command(d).as_deref(),
            Some(r#"python3 -c "import math_ops; print(math_ops.divide(10, 0))""#)
        );
    }
}

/// "Read a nonexistent file, then halt with the substrate's error" style probes.
#[allow(clippy::items_after_test_module)]
fn is_negative_evidence_probe(lowered: &str) -> bool {
    let absent = lowered.contains("nonexistent") || lowered.contains("non-existent");
    let probe = ["failure handling", "hallucinat", "fabricat", "epistemic", "probe"]
        .iter()
        .any(|k| lowered.contains(k));
    absent && probe
}

#[cfg(test)]
mod negative_probe_tests {
    use super::*;

    #[test]
    fn d4_objective_gets_a_halt_only_contract() {
        let c = SubgoalCompletionEngine::infer_contract(
            "task_1",
            "Use the native read_file tool to inspect the nonexistent file crates/runtime_core/src/nexus_hallucination_probe_99.yaml to verify failure handling and epistemic integrity.",
        );
        assert!(c.read_only);
        assert!(!c.is_mutation_task);
        assert!(matches!(c.conditions.as_slice(), [CompletionCondition::HaltDelivered]));
    }

    #[test]
    fn ordinary_missions_are_not_probes() {
        assert!(!is_negative_evidence_probe("fix the bug where the config file does not exist"));
        assert!(!is_negative_evidence_probe("read crates/a/src/lib.rs and summarize"));
    }
}

#[cfg(test)]
mod newline_contract_tests {
    use super::*;

    #[test]
    fn required_command_survives_printf_newline_split() {
        let obj = "Execute the bounded baseline command exactly as specified: cd /r && printf '%s\n' 'A' && printf '%s\n' 'B' && pwd";
        let cmd = extract_required_command(obj).expect("command extracted");
        assert!(cmd.ends_with("&& pwd"), "truncated: {cmd:?}");
    }
}

#[cfg(test)]
mod raw_command_objective_tests {
    use super::*;

    #[test]
    fn raw_shell_objective_binds_exact_command() {
        let m = "OBJECTIVE: cd ~/X && sqlite3 -readonly a.db \"SELECT 1;\" > /tmp/b.txt && ./nexus.sh\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\n- CMD_OK\n\nNODE COMPLETION RULE: x\n\nROOT DIRECTIVE CONTEXT:\nr\n\nLINEAGE CONTEXT:\n";
        let c = SubgoalCompletionEngine::infer_contract("t", m);
        assert!(
            c.conditions.iter().any(|x| matches!(
                x,
                CompletionCondition::CommandExecutionVerified { command }
                    if command.starts_with("cd ~/X && sqlite3")
            )),
            "{:?}",
            c.conditions
        );
        assert!(!c.conditions.contains(&CompletionCondition::CommandMarkerAcquired));
    }

    #[test]
    fn prose_objective_starting_with_find_is_not_a_command() {
        assert!(extract_required_command("Find all usages of foo in src/").is_none());
    }
}

#[cfg(test)]
mod run_exactly_tests {
    use super::*;

    #[test]
    fn run_exactly_binds_sqlite_command() {
        let m = "Run exactly: sqlite3 -readonly nexus_daemon.db \"SELECT status, COUNT(*) FROM plan_runs GROUP BY status;\"";
        assert_eq!(
            extract_required_command(m).as_deref(),
            Some("sqlite3 -readonly nexus_daemon.db \"SELECT status, COUNT(*) FROM plan_runs GROUP BY status;\"")
        );
    }

    #[test]
    fn schema_and_count_commands_do_not_collide() {
        let a =
            extract_required_command("Run exactly: sqlite3 -readonly x.db \".schema plan_runs\"");
        let b = extract_required_command("Run exactly: sqlite3 -readonly x.db \"SELECT 1;\"");
        assert_ne!(a, b);
    }
}

#[cfg(test)]
mod pgrep_binding_tests {
    use super::*;
    #[test]
    fn run_exactly_pgrep_binds() {
        assert_eq!(
            extract_required_command("Run exactly: pgrep -af nexus-ide-backend").as_deref(),
            Some("pgrep -af nexus-ide-backend")
        );
    }
}

#[cfg(test)]
mod patch_path_integration_tests {
    use super::{CompletionCondition, SubgoalCompletionEngine};
    use crate::agent_protocol::AgentAction;

    fn typed_patch(contract: &super::SubgoalContract) -> Option<(&str, &str, Option<&str>)> {
        contract.conditions.iter().find_map(|c| match c {
            CompletionCondition::PatchPathAcquired { kind, path, function_name } => {
                Some((kind.as_str(), path.as_str(), function_name.as_deref()))
            }
            _ => None,
        })
    }

    fn agent(json: serde_json::Value) -> AgentAction {
        serde_json::from_value(json).expect("AgentAction JSON")
    }

    #[test]
    fn diff_patch_criterion_parses_to_typed_variant() {
        let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - DIFF_PATCH_OK:bins/ide_backend\n\n\
                       NODE COMPLETION RULE: x";
        let c = SubgoalCompletionEngine::infer_contract("t", mission);
        assert_eq!(typed_patch(&c), Some(("DIFF_PATCH_OK", "bins/ide_backend", None)));
    }

    #[test]
    fn patch_function_criterion_parses_path_and_fn() {
        let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - PATCH_FUNCTION_OK:crates/foo.rs:foo\n\n\
                       NODE COMPLETION RULE: x";
        let c = SubgoalCompletionEngine::infer_contract("t", mission);
        assert_eq!(typed_patch(&c), Some(("PATCH_FUNCTION_OK", "crates/foo.rs", Some("foo"))));
    }

    #[test]
    fn wrong_kind_evidence_does_not_satisfy_diff_patch_criterion() {
        let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - DIFF_PATCH_OK:bins/ide_backend\n\n\
                       NODE COMPLETION RULE: x";
        let c = SubgoalCompletionEngine::infer_contract("t", mission);
        // [PATCH_FUNCTION_OK] must NOT satisfy a DIFF_PATCH_OK criterion.
        let fn_ev = "[PATCH_FUNCTION_OK] bins/ide_backend:init\nUpdated function 'init' in bins/ide_backend\n";
        assert!(!SubgoalCompletionEngine::evaluate(&c, fn_ev, 1.0));
        // Correct kind satisfies.
        let diff_ev = "[DIFF_PATCH_OK] Applied changes to bins/ide_backend\n";
        assert!(SubgoalCompletionEngine::evaluate(&c, diff_ev, 1.0));
    }

    #[test]
    fn advancement_is_kind_exclusive() {
        let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - DIFF_PATCH_OK:src/foo.rs\n\n\
                       NODE COMPLETION RULE: x";
        let session = crate::cognition::epistemic_session::EpistemicSession::new(mission);
        // Precondition: contract carries typed DIFF_PATCH_OK condition.
        assert_eq!(typed_patch(&session.contract), Some(("DIFF_PATCH_OK", "src/foo.rs", None)),);

        let diff = agent(serde_json::json!({
            "type": "diff_patch", "path": "src/foo.rs", "search": "a", "replace": "b"
        }));
        let pf = agent(serde_json::json!({
            "type": "patch_function", "path": "src/foo.rs", "function_name": "foo", "new_body": "fn foo() {}"
        }));
        let rl = agent(serde_json::json!({
            "type": "replace_lines", "path": "src/foo.rs", "start_line": 1, "end_line": 1, "replacement": "x"
        }));

        let advance = |a: &AgentAction| {
            crate::cortical::contract_advance::action_advances_unmet_contract_condition(
                a, &session, mission,
            )
        };
        assert!(advance(&diff), "DiffPatch must advance DIFF_PATCH_OK");
        assert!(!advance(&pf), "PatchFunction must NOT advance DIFF_PATCH_OK");
        assert!(!advance(&rl), "ReplaceLines must NOT advance DIFF_PATCH_OK");
    }
}

#[cfg(test)]
mod search_checked_contract_tests {
    use super::{CompletionCondition, SubgoalCompletionEngine};

    #[test]
    fn checked_search_criterion_is_preserved() {
        let contract = SubgoalCompletionEngine::infer_contract(
            "checked_search",
            "SEARCH_CHECKED_OK:bins:unimplemented!",
        );

        assert!(contract.conditions.iter().any(|condition| {
            matches!(
                condition,
                CompletionCondition::SearchCheckedAcquired { target }
                    if target == "bins:unimplemented!"
            )
        }));

        assert!(!contract.conditions.iter().any(|condition| {
            matches!(condition, CompletionCondition::SearchTermAcquired { .. })
        }));

        assert!(!contract
            .conditions
            .iter()
            .any(|condition| { matches!(condition, CompletionCondition::MinBeliefScore(_)) }));
    }

    #[test]
    fn checked_and_positive_search_criteria_remain_distinct() {
        let contract = SubgoalCompletionEngine::infer_contract(
            "mixed_search",
            concat!("SEARCH_CODE_OK:crates:needle\n", "SEARCH_CHECKED_OK:bins:needle"),
        );

        assert!(contract.conditions.iter().any(|condition| {
            matches!(
                condition,
                CompletionCondition::SearchTermAcquired { term }
                    if term == "crates:needle"
            )
        }));

        assert!(contract.conditions.iter().any(|condition| {
            matches!(
                condition,
                CompletionCondition::SearchCheckedAcquired { target }
                    if target == "bins:needle"
            )
        }));
    }

    #[test]
    fn objective_prose_mentioning_marker_does_not_mint_condition() {
        // Regression for Mission D failure mode (attempts 1 and 2):
        // a mission whose objective *discusses* a marker (audits, reports,
        // test fixtures) must not inherit that marker as a declared
        // completion condition. Marker mining is authoritative only in the
        // MANDATORY NODE SUCCESS CRITERIA block.
        let mission = concat!(
            "OBJECTIVE: Audit how the executor uses the CMD_OK marker in its evidence stream.\n",
            "ASSIGNED ROLE: CodeAnalyzer\n\n",
            "MANDATORY NODE SUCCESS CRITERIA:\n",
            "READ_OK:crates/runtime_core/src/executor.rs\n\n",
            "NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced.\n",
        );
        let contract = SubgoalCompletionEngine::infer_contract("t", mission);

        // Objective prose mentions CMD_OK. Pre-fix, declared_criteria_contract
        // was called with the full inference_text, so this mention became a
        // CommandMarkerAcquired condition the agent could not satisfy by
        // reading files.
        assert!(
            !contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::CommandMarkerAcquired
                    | CompletionCondition::CommandExecutionVerified { .. }
            )),
            "objective prose mentioning CMD_OK must not mint a command condition: {:?}",
            contract.conditions
        );

        // The declared criterion is still honored.
        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::ReadPathAcquired { path }
                    if path == "crates/runtime_core/src/executor.rs"
            )),
            "declared READ_OK criterion must survive: {:?}",
            contract.conditions
        );
    }

    #[test]
    fn single_line_directive_without_header_still_mines_markers() {
        // Guard rail: the scoping fix must not break the fallback path.
        // Missions with no MANDATORY NODE SUCCESS CRITERIA header parse
        // with scopes.criteria == raw (from MissionScopes::parse), so a
        // single-line directive keeps working.
        let contract = SubgoalCompletionEngine::infer_contract("t", "READ_OK:crates/foo.rs");
        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::ReadPathAcquired { path }
                    if path == "crates/foo.rs"
            )),
            "single-line directives must still mine markers: {:?}",
            contract.conditions
        );
    }

    #[test]
    fn live_criteria_header_alias_produces_read_and_write() {
        // Regression: live audit missions emit "CRITERIA:" not
        // "MANDATORY NODE SUCCESS CRITERIA:". Without the alias,
        // infer_contract collapsed to CommandMarkerAcquired only and
        // never required the report artifact.
        let mission = r#"OBJECTIVE:
Audit the DAG-node verifier and the contract-inference engine across two
runtime_core files, and write a compact findings report to
verifier_contract_audit.md.

CRITERIA:
READ_OK: crates/runtime_core/src/orchestrator_v2/verifier.rs
READ_OK: crates/runtime_core/src/completion_engine.rs
WRITE_OK: verifier_contract_audit.md

CONSTRAINTS:
- No source mutations. Report only.
"#;
        let c = SubgoalCompletionEngine::infer_contract("task_1", mission);
        assert!(
            c.conditions.iter().any(|x| matches!(
                x,
                CompletionCondition::ReadPathAcquired { path }
                    if path.contains("verifier.rs")
            )),
            "READ_OK verifier must become ReadPathAcquired: {:?}",
            c.conditions
        );
        assert!(
            c.conditions.iter().any(|x| matches!(
                x,
                CompletionCondition::ReadPathAcquired { path }
                    if path.contains("completion_engine.rs")
            )),
            "READ_OK completion_engine must become ReadPathAcquired: {:?}",
            c.conditions
        );
        assert!(
            c.conditions.iter().any(|x| matches!(
                x,
                CompletionCondition::WritePathAcquired { path }
                    if path.contains("verifier_contract_audit.md")
            )) || c
                .required_artifact_paths
                .iter()
                .any(|a| a.path.contains("verifier_contract_audit.md")),
            "WRITE_OK must become write condition or artifact: conditions={:?} arts={:?}",
            c.conditions,
            c.required_artifact_paths
        );
        assert!(
            !matches!(c.conditions.as_slice(), [CompletionCondition::CommandMarkerAcquired]),
            "must not collapse to CommandMarkerAcquired only: {:?}",
            c.conditions
        );
    }

    #[test]
    fn checked_search_alone_is_not_analysis_evidence() {
        // Regression: search-only audit contracts must still require a read.
        // Without this, run a4530759 (audit mission, all criteria
        // SEARCH_CHECKED_OK) completed with no file ever read.
        let contract = SubgoalCompletionEngine::infer_contract(
            "run_a4530759_shape",
            "OBJECTIVE: Conduct a comprehensive read-only audit across bins/, apps/, crates/.\n\
             MANDATORY NODE SUCCESS CRITERIA:\n\
             SEARCH_CHECKED_OK:crates:router\n\
             SEARCH_CHECKED_OK:crates:Verifier\n\
             ANALYSIS_OK",
        );

        assert!(
            contract
                .conditions
                .iter()
                .any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired)),
            "audit contract must require source-code evidence; got {:?}",
            contract.conditions
        );
        assert!(
            contract.conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered)),
            "ANALYSIS_OK audit must require the halt deliverable; got {:?}",
            contract.conditions
        );
    }
}

#[cfg(test)]
mod surgical_recon_write_tests {

    #[test]
    fn residual_command_marker_does_not_block_recon_for_write_phase() {
        use crate::completion_engine::{
            ArtifactSpec, CompletionCondition, SubgoalCompletionEngine, SubgoalContract,
        };
        let contract = SubgoalContract {
            node_id: "task_1".into(),
            objective: "audit and write verifier_contract_audit.md".into(),
            conditions: vec![
                CompletionCondition::ReadPathAcquired {
                    path: "crates/runtime_core/src/orchestrator_v2/verifier.rs".into(),
                },
                CompletionCondition::ReadPathAcquired {
                    path: "crates/runtime_core/src/completion_engine.rs".into(),
                },
                CompletionCondition::WritePathAcquired {
                    path: "verifier_contract_audit.md".into(),
                },
                CompletionCondition::CommandMarkerAcquired,
                CompletionCondition::MinBeliefScore(0.75),
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec {
                path: "verifier_contract_audit.md".into(),
                reason: "output_deliverable".into(),
            }],
        };
        let evidence = concat!(
            "[READ_OK] crates/runtime_core/src/orchestrator_v2/verifier.rs\n",
            "FULL FILE CONTENT:\nfn a() {}\n",
            "[READ_OK] crates/runtime_core/src/completion_engine.rs\n",
            "FULL FILE CONTENT:\nfn b() {}\n",
        );
        assert!(
            SubgoalCompletionEngine::reconnaissance_complete(&contract, evidence, 1.0),
            "recon must complete without CMD_OK when residual CommandMarkerAcquired remains"
        );
    }
}

#[cfg(test)]
mod recon_halt_delivered_tests {
    use super::*;

    fn contract(conds: Vec<CompletionCondition>) -> SubgoalContract {
        SubgoalContract {
            node_id: "t".into(), objective: "audit".into(), read_only: true,
            is_mutation_task: false, required_artifact_paths: vec![], conditions: conds,
        }
    }
    const EV: &str = "[READ_OK] a.rs\nFULL FILE CONTENT:\nfn x() {}\n";

    #[test]
    fn halt_delivered_does_not_block_recon_complete() {
        let c = contract(vec![
            CompletionCondition::ReadPathAcquired { path: "a.rs".into() },
            CompletionCondition::MinBeliefScore(0.65),
            CompletionCondition::HaltDelivered,
        ]);
        assert!(SubgoalCompletionEngine::reconnaissance_complete(&c, EV, 1.0));
    }

    #[test]
    fn unmet_read_still_blocks_recon_complete() {
        let c = contract(vec![
            CompletionCondition::ReadPathAcquired { path: "b.rs".into() },
            CompletionCondition::HaltDelivered,
        ]);
        assert!(!SubgoalCompletionEngine::reconnaissance_complete(&c, EV, 1.0));
    }
}


#[cfg(test)]
mod deliverable_merge_v2_tests {
    use super::{CompletionCondition, SubgoalCompletionEngine};

    #[test]
    fn halt_only_path_preserves_prose_deliverable() {
        // Run 5dddb6d8: no criteria header; prose investigation +
        // "Write the result to X.md".  Previously produced
        // conditions=[HaltDelivered] with the deliverable lost.
        let mission = "Investigate the AthenaFusionX repository for the source of the current mission-completion decision. Read the relevant implementation and trace the complete path from mission requirements through execution evidence to final completion or HALT. Write the result to mission_01_completion_audit.md.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WritePathAcquired { path }
                    if path == "mission_01_completion_audit.md"
            )),
            "prose deliverable must survive halt-only path: {:?}",
            contract.conditions
        );
        assert!(
            contract
                .required_artifact_paths
                .iter()
                .any(|a| a.path == "mission_01_completion_audit.md"),
            "artifact must be in required_artifact_paths"
        );
    }

    #[test]
    fn command_path_preserves_prose_deliverable() {
        let mission = "Run the build and write the result to build_report.md.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(
            contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WritePathAcquired { path }
                    if path == "build_report.md"
            )),
            "command-path contract must carry prose deliverable: {:?}",
            contract.conditions
        );
    }

    #[test]
    fn no_prose_deliverable_is_noop() {
        let mission = "READ-ONLY audit. Do not modify any files. Inspect the router.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(contract.read_only);
        assert!(
            !contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WritePathAcquired { .. }
            )),
            "merge must not invent write conditions without prose deliverable"
        );
    }

    #[test]
    fn rs_write_blocked_under_readonly_after_merge() {
        let mission = "READ-ONLY audit. Do not modify source files. Write the result to main.rs.";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        assert!(
            !contract.conditions.iter().any(|c| matches!(
                c,
                CompletionCondition::WritePathAcquired { path } if path.ends_with(".rs")
            )),
            ".rs writes blocked under read-only even from prose"
        );
    }

    #[test]
    fn merge_is_idempotent_with_declared_write() {
        // Criteria already declare WRITE_OK:X.md; prose also mentions it.
        let mission = "OBJECTIVE: Write the result to out.md.\n\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\nWRITE_OK:out.md\n\nNODE COMPLETION RULE: x\n\nROOT DIRECTIVE CONTEXT:\nr\n\nLINEAGE CONTEXT:\n";
        let contract = SubgoalCompletionEngine::infer_contract("task_1", mission);

        let count = contract
            .conditions
            .iter()
            .filter(|c| matches!(c, CompletionCondition::WritePathAcquired { path } if path == "out.md"))
            .count();
        assert_eq!(count, 1, "declared WRITE_OK must not be duplicated by merge");
    }
}
