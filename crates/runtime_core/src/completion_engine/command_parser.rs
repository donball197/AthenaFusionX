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
        if !(boundary_before && boundary_after) || is_negated_before(&lower, command_pos) {
            continue;
        }
        let after = &objective[end..];

        // 1. Backtick-delimited command on the same line/clause as "command".
        if let Some(start) = after.find('`') {
            let between = &after[..start];
            let between_lower = between.to_ascii_lowercase();
            let passive_noun = between_lower.starts_with(" and ")
                || between_lower.starts_with(" or ")
                || between_lower.starts_with(" evidence")
                || between_lower.starts_with(" output")
                || between_lower.starts_with(" result")
                || between_lower.contains("exact line")
                || between_lower.contains("terminator");
            if !passive_noun
                && between.chars().count() <= 100
                && !between.contains(". ")
                && !between.contains(", ")
                && !between.contains("; ")
                && !between.contains('\n')
            {
                let remainder = &after[start + 1..];
                if let Some(close) = remainder.find('`') {
                    let command = remainder[..close].trim();
                    let all_caps_prose = command.contains(' ')
                        && command.chars().all(|c| !c.is_ascii_lowercase())
                        && !command.contains(['=', '/', '-', ';', '|', '&']);
                    if !command.is_empty() && !all_caps_prose {
                        return Some(command.to_string());
                    }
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
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(marker) {
            let start = search_from + rel;
            let verb_end = start + marker.len();
            let boundary_before = lower[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            if boundary_before && !is_negated_before(&lower, start) {
                let remainder = &objective[verb_end..];
                if let Some(end) = remainder.find('`') {
                    let command = remainder[..end].trim();
                    if !command.is_empty() {
                        return Some(command.to_string());
                    }
                }
            }
            search_from = verb_end;
        }
    }

    // Accept unquoted executable commands in natural-language directives,
    // e.g. "Execute cargo check -p math_utils to verify ...".
    const KNOWN_BINARIES: &[&str] = &[
        "cargo", "git", "ls", "find", "cat", "echo", "cd", "rm", "cp", "mv", "mkdir", "touch",
        "grep", "rg", "python", "python3", "pytest", "uv", "go", "node", "npm", "pnpm", "npx",
        "yarn", "rustc", "make", "docker", "bash", "sh",
    ];

    const STOPPERS: &[&str] =
        &[" to ", " and ", " so ", ". ", " that ", " which ", " using ", ", "];

    for verb in ["execute ", "run ", "execute: ", "run: "] {
        let mut search_from = 0usize;

        while let Some(rel) = lower[search_from..].find(verb) {
            let verb_start = search_from + rel;
            let verb_end = verb_start + verb.len();
            let boundary_before = lower[..verb_start]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));

            if boundary_before && !is_negated_before(&lower, verb_start) {
                let tail = &objective[verb_end..];
                let line_owned = take_balanced_lines(tail);
                let line = line_owned.as_str();
                let first_word = line.split_whitespace().next().unwrap_or("");

                if KNOWN_BINARIES.iter().any(|binary| first_word.eq_ignore_ascii_case(binary)) {
                    let raw_command = truncate_at_unquoted_stopper(line, STOPPERS);
                    let clause_before_period = line.split(". ").next().unwrap_or(line);
                    let is_prose_colon_intro = matches!(verb, "execute " | "run ")
                        && has_unquoted_prose_colon_cmd(clause_before_period);

                    let command = raw_command.trim().trim_end_matches('.').trim();

                    if !is_prose_colon_intro && !command.is_empty() {
                        return Some(command.to_string());
                    }
                }
            }

            search_from = verb_end;
        }
    }

    // Verification clauses like "verify they pass with pytest -q path/test.py".
    for verb in ["with ", "using ", "via "] {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(verb) {
            let verb_start = search_from + rel;
            let verb_end = verb_start + verb.len();
            let boundary_before = lower[..verb_start]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            if boundary_before && !is_negated_before(&lower, verb_start) {
                let tail = &objective[verb_end..];
                let line_owned = take_balanced_lines(tail);
                let line = line_owned.as_str();
                let trimmed = line.trim_start();
                let tl = trimmed.to_ascii_lowercase();
                let is_runner = (tl.starts_with("pytest ")
                    && (tl.contains(" -") || tl.contains(".py") || tl.contains("tests")))
                    || tl.starts_with("cargo test")
                    || tl.starts_with("cargo check")
                    || tl.starts_with("npm test")
                    || tl.starts_with("go test")
                    || tl.starts_with("python -m pytest")
                    || tl.starts_with("python3 -m pytest");
                if is_runner {
                    let command = truncate_at_unquoted_stopper(trimmed, STOPPERS);
                    let command = command.trim().trim_end_matches('.').trim();
                    if !command.is_empty() {
                        return Some(command.to_string());
                    }
                }
            }
            search_from = verb_end;
        }
    }

    // Raw shell objective: bind the contract to that exact command instead of
    // degrading to a bare CommandMarkerAcquired any successful command satisfies.
    {
        const RAW_LEADERS: &[&str] = &[
            "cd", "sqlite3", "cargo", "git", "pytest", "python3", "python", "ls", "grep", "rg",
            "cat", "echo", "sleep", "diff", "pgrep", "ps", "stat", "wc", "which", "uptime", "df",
            "du", "free", "uname", "pwd", "tail", "date", "sed", "ss",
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
        if RAW_LEADERS.contains(&first) {
            let line = take_balanced_lines(body);
            let line = truncate_at_unquoted_stopper(&line, RAW_PROSE_STOPPERS);
            let line = line.trim();
            if !line.is_empty() {
                return Some(line.to_string());
            }
        }

        // Also match "<Run|Execute> <prose>: <shell command>" or multi-line
        // "4. After writing the file, run:\n   cd ... && pytest ..." on any line.
        let mut offset = 0usize;
        for raw_line in objective.lines() {
            let trimmed_start = raw_line.trim_start();
            let lead_pad = raw_line.len() - trimmed_start.len();
            let stripped = trimmed_start
                .strip_prefix("OBJECTIVE:")
                .or_else(|| trimmed_start.strip_prefix("Objective:"))
                .unwrap_or(trimmed_start);
            let obj_pad = trimmed_start.len() - stripped.len();
            let clause = stripped.trim_start();
            let extra_pad = stripped.len() - clause.len();
            let clause_offset = offset + lead_pad + obj_pad + extra_pad;
            let clause_lower = clause.to_ascii_lowercase();

            let matched_colon = if (clause_lower.starts_with("run ")
                || clause_lower.starts_with("execute "))
                && !is_negated_before(&lower, clause_offset)
            {
                clause.find(':')
            } else {
                ["run:", "execute:"].iter().find_map(|needle| {
                    let mut start = 0usize;
                    while let Some(rel) = clause_lower[start..].find(needle) {
                        let abs_rel = start + rel;
                        let boundary_ok = clause_lower[..abs_rel]
                            .chars()
                            .next_back()
                            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
                        if boundary_ok && !is_negated_before(&lower, clause_offset + abs_rel) {
                            return Some(abs_rel + needle.len() - 1);
                        }
                        start = abs_rel + needle.len();
                    }
                    None
                })
            };

            if let Some(colon_idx) = matched_colon {
                let rhs_offset = clause_offset + colon_idx + 1;
                let same_line_rhs = clause[colon_idx + 1..].trim_start();
                let candidate_tail = if same_line_rhs.is_empty() {
                    let rest = objective[rhs_offset..].trim_start_matches([' ', '\t', '\r']);
                    rest.strip_prefix('\n').unwrap_or(rest).trim_start_matches([' ', '\t'])
                } else {
                    objective[rhs_offset..].trim_start()
                };
                let rhs_token = candidate_tail.split_whitespace().next().unwrap_or("");
                if RAW_LEADERS.contains(&rhs_token) || matches!(rhs_token, "pytest" | "source") {
                    let balanced = take_balanced_lines(candidate_tail);
                    let cmd = truncate_at_unquoted_stopper(&balanced, RAW_PROSE_STOPPERS);
                    let cmd = cmd.trim().trim_end_matches('.').trim();
                    if !cmd.is_empty() {
                        return Some(cmd.to_string());
                    }
                }
            }
            let step = if objective.get(offset + raw_line.len()..offset + raw_line.len() + 2)
                == Some("\r\n")
            {
                raw_line.len() + 2
            } else {
                raw_line.len() + 1
            };
            offset = (offset + step).min(objective.len());
        }
    }

    None
}

fn is_negated_before(lower: &str, pos: usize) -> bool {
    let prefix = &lower[..pos];
    let clause_start =
        prefix.rfind(['\n', ';', '.', '!', '?', ',']).map(|idx| idx + 1).unwrap_or(0);
    prefix[clause_start..].split_whitespace().rev().take(4).any(|tok| {
        let word = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '\'');
        matches!(
            word,
            "not"
                | "never"
                | "no"
                | "don't"
                | "dont"
                | "cannot"
                | "can't"
                | "cant"
                | "without"
                | "avoid"
                | "forbid"
                | "forbids"
                | "prohibit"
                | "prohibits"
                | "skip"
        ) || word.ends_with("n't")
    })
}

/// First line of `text`, extended across following lines while single or
/// double quotes are unbalanced, so a command whose `printf '%s\n'` became a
/// real newline is not cut at the first line. Falls back to the first line.
fn ends_with_line_continuation(line: &str) -> bool {
    let t = line.trim_end();
    let bs = t.bytes().rev().take_while(|&b| b == b'\\').count();
    bs % 2 == 1
}

fn take_balanced_lines(text: &str) -> String {
    let mut out = String::new();
    let (mut sq, mut dq, mut cont) = (false, false, false);
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push(if cont { ' ' } else { '\n' });
        }
        let body = if cont { line.trim_start() } else { line };
        let line_cont = ends_with_line_continuation(body);
        if line_cont {
            let t = body.trim_end();
            out.push_str(t[..t.len() - 1].trim_end());
        } else {
            out.push_str(body);
        }
        let mut prev: Option<char> = None;
        for c in body.chars() {
            match c {
                '\'' if !dq => {
                    if sq || single_quote_opens(prev) {
                        sq = !sq;
                    }
                }
                '"' if !sq => dq = !dq,
                _ => {}
            }
            prev = Some(c);
        }
        cont = line_cont;
        if !sq && !dq && !cont {
            return out;
        }
        if i >= 40 {
            break;
        }
    }
    if !sq && !dq && !out.is_empty() {
        return out;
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
                    '\'' => single_quote_opens(prev),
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

fn has_unquoted_prose_colon_cmd(clause: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut prev: Option<char> = None;
    for (i, c) in clause.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                let opens = match c {
                    '"' | '`' => true,
                    '\'' => single_quote_opens(prev),
                    _ => false,
                };
                if opens {
                    quote = Some(c);
                } else if c == ':' {
                    let lhs = &clause[..i];
                    let rhs = &clause[i + 1..];
                    let lhs_is_prose = !lhs.trim().is_empty()
                        && !lhs.contains('/')
                        && !lhs.contains('=')
                        && !lhs.contains("&&")
                        && !lhs.contains('|')
                        && !lhs.contains(';')
                        && !lhs.contains(" -");
                    let tok = rhs.split_whitespace().next().unwrap_or("");
                    let rhs_is_cmd = matches!(
                        tok,
                        "cd" | "sqlite3"
                            | "cargo"
                            | "git"
                            | "pytest"
                            | "python3"
                            | "python"
                            | "ls"
                            | "grep"
                            | "rg"
                            | "cat"
                            | "echo"
                            | "sleep"
                            | "diff"
                            | "pgrep"
                            | "ps"
                            | "stat"
                            | "wc"
                            | "which"
                            | "uptime"
                            | "df"
                            | "du"
                            | "free"
                            | "uname"
                            | "pwd"
                            | "tail"
                            | "date"
                            | "sed"
                            | "ss"
                            | "source"
                    );
                    if lhs_is_prose && rhs_is_cmd {
                        return true;
                    }
                }
            }
        }
        prev = Some(c);
    }
    false
}

/// A `'` opens a quoted span only after whitespace, `(` or `=` (or at line start),
/// so apostrophes inside prose words ("don't", "it's") never open one.
fn single_quote_opens(prev: Option<char>) -> bool {
    prev.is_none_or(|p| p.is_whitespace() || p == '(' || p == '=')
}

#[cfg(test)]
mod backslash_continuation_tests {
    use super::extract_required_command;

    #[test]
    fn joins_multiline_backslash_run_command() {
        let obj = concat!(
            "4. After writing the file, run:\n",
            "   cd repo && source .venv/bin/activate && \\\n",
            "   python -m pytest tests/test_vision_unit.py -v\n",
        );
        assert_eq!(
            extract_required_command(obj).as_deref(),
            Some(concat!(
                "cd repo && source .venv/bin/activate && ",
                "python -m pytest tests/test_vision_unit.py -v",
            )),
        );
    }
}
