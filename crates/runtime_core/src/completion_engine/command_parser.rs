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
            if between.chars().count() <= 100
                && !between.contains(". ")
                && !between.contains('\n')
            {
                let remainder = &after[start + 1..];
                if let Some(close) = remainder.find('`') {
                    let command = remainder[..close].trim();
                    if !command.is_empty() {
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
        "grep", "rg", "python", "python3", "node", "npm", "yarn", "rustc", "make", "docker",
        "bash", "sh",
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
                let line = tail.lines().next().unwrap_or("");
                let first_word = line.split_whitespace().next().unwrap_or("");

                if KNOWN_BINARIES.iter().any(|binary| first_word.eq_ignore_ascii_case(binary)) {
                    let command = truncate_at_unquoted_stopper(line, STOPPERS);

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
        if RAW_LEADERS.contains(&first) {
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

