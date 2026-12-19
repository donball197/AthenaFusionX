//! Write-gate helpers: truncation detection and deliverable contract checking.

/// Classify a deliverable body for the WRITE_TRUNCATION gate. Returns
/// (unclosed_fence, dangling_tail, tiny). `semantic` gates the tail/tiny
/// checks on the mission class.
///
/// NOTE (incident plan a6aa2926, 2026-11-29): the previous heuristic
/// required content to END with one of '.', ')', '!', '?', '`', '"'. A
/// mission that mandates its own terminator (e.g. the exact final line
/// `END OF REPORT`) can never satisfy that list, so two complete
/// deliverables were rejected as "cut off mid-sentence". The test is now
/// positive: only tails that dangle mid-structure are flagged.
fn ends_with_dangling_phrase(tail_lower: &str) -> bool {
    const DANGLING_PHRASES: &[&str] = &[
        "like",
        "such as",
        "including",
        "for example",
        "for instance",
        "e.g",
        "i.e",
        "via",
        "contains",
        "cites",
        "equals",
    ];
    DANGLING_PHRASES.iter().any(|p| {
        if tail_lower == *p {
            return true;
        }
        if let Some(prefix) = tail_lower.strip_suffix(p) {
            prefix.chars().next_back().is_some_and(|c| c.is_whitespace() || c == '(')
        } else {
            false
        }
    })
}

pub(super) fn deliverable_truncation_flags(content: &str, semantic: bool) -> (bool, bool, bool) {
    let unclosed_fence = content.matches("```").count() % 2 == 1;
    let tail = content.trim_end();
    let tail_lower = tail.to_ascii_lowercase();
    let last_line = tail.lines().last().unwrap_or("");
    let unclosed_last_line_paren = last_line.matches('(').count() > last_line.matches(')').count();
    let dangling_tail = tail.ends_with(['(', '[', '{', ',', ';', ':', '=', '\\'])
        || tail.ends_with("...")
        || tail_lower.ends_with("e.g.")
        || tail_lower.ends_with("i.e.")
        || ends_with_dangling_phrase(&tail_lower)
        || unclosed_last_line_paren
        || content.matches('`').count() % 2 == 1;
    let truncated_ending = semantic && !tail.is_empty() && dangling_tail;
    let tiny = content.trim().len() < 500 && semantic;
    // A stub under 200 bytes is always suspicious for a semantic deliverable --
    // the model overcorrected after a truncation rejection. Flag it even if
    // `semantic` is false so the gate can reject and request a full report.
    let tiny = tiny || content.trim().len() < 200;
    (unclosed_fence, truncated_ending, tiny)
}

fn is_section_list_intro(ll: &str) -> bool {
    ll.contains("section")
        || ll.contains("exact order")
        || ll.contains("in order")
        || ll.contains("must include")
        || ll.contains("must contain")
        || ((ll.contains(".md") || ll.contains(".txt") || ll.contains("report"))
            && (ll.contains("containing")
                || ll.contains("contain")
                || ll.contains("with:")
                || ll.contains("following")))
}

fn expected_numbered_sections(scoped_objective: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = scoped_objective.lines().map(str::trim).collect();
    let Some(start_idx) = lines
        .iter()
        .position(|l| is_section_list_intro(&l.to_ascii_lowercase()))
    else {
        return Vec::new();
    };
    let mut best_run: Vec<(usize, String)> = Vec::new();
    let mut cur_run: Vec<(usize, String)> = Vec::new();
    let mut expected_num = 1usize;

    for line in &lines[start_idx..] {
        let prefix = format!("{}. ", expected_num);
        if let Some(rest) = line.strip_prefix(&prefix) {
            let label = rest
                .split([':', '(', ';'])
                .next()
                .unwrap_or(rest)
                .trim()
                .trim_matches(['*', '`', ' '])
                .to_string();
            cur_run.push((expected_num, label));
            expected_num += 1;
        } else if !cur_run.is_empty() {
            if cur_run.len() > best_run.len() {
                best_run = std::mem::take(&mut cur_run);
            } else {
                cur_run.clear();
            }
            expected_num = 1;
            if let Some(rest) = line.strip_prefix("1. ") {
                let label = rest
                    .split([':', '(', ';'])
                    .next()
                    .unwrap_or(rest)
                    .trim()
                    .trim_matches(['*', '`', ' '])
                    .to_string();
                cur_run.push((1, label));
                expected_num = 2;
            }
        }
    }
    if cur_run.len() > best_run.len() {
        best_run = cur_run;
    }
    if best_run.len() >= 3 {
        best_run
    } else {
        Vec::new()
    }
}

fn contains_numbered_section_marker(
    content: &str,
    num: usize,
    label: &str,
) -> bool {
    let label_lower = label.trim().to_ascii_lowercase();
    content.lines().any(|line| {
        if is_num_sec_heading(line, num, label) {
            return true;
        }
        if label_lower.len() >= 4 {
            let t = line.trim().trim_start_matches(['#', '*', '-', ' ']);
            return t.to_ascii_lowercase().starts_with(&label_lower);
        }
        false
    })
}

fn contains_file_line_citation(s: &str) -> bool {
    let b = s.as_bytes();
    for (i, &ch) in b.iter().enumerate() {
        let next_dig = b.get(i + 1).is_some_and(u8::is_ascii_digit);
        if ch != b':' || !next_dig {
            continue;
        }
        let mut j = i;
        let mut steps = 0usize;
        while j > 0 && steps < 8 && b[j - 1].is_ascii_alphanumeric() {
            j -= 1;
            steps += 1;
        }
        if j > 1
            && b[j - 1] == b'.'
            && (1..=6).contains(&steps)
            && b[j].is_ascii_alphabetic()
            && (b[j - 2].is_ascii_alphanumeric() || matches!(b[j - 2], b'_' | b'-' | b'/'))
        {
            return true;
        }
    }
    false
}

fn is_num_sec_heading(line: &str, num: usize, label: &str) -> bool {
    let t = line.trim().trim_start_matches(['#', '*', '-', ' ']);
    let lower = t.to_ascii_lowercase();
    let dot = format!("{}.", num);
    let paren = format!("{})", num);
    if lower.starts_with(&dot) || lower.starts_with(&paren) {
        return true;
    }
    let lbl = label.trim().to_ascii_lowercase();
    let has_hash = line.trim_start().starts_with('#');
    has_hash && lbl.len() >= 4 && lower.contains(&lbl)
}

fn sections_asking_file_line(src: &str, sections: &[(usize, String)]) -> (Vec<usize>, bool) {
    let mut per_sec = Vec::new();
    let mut global_req = false;
    let mut cur: Option<usize> = None;
    for raw in src.lines() {
        let t = raw.trim();
        for &(num, _) in sections {
            if t.starts_with(&format!("{}. ", num)) {
                cur = Some(num);
                break;
            }
        }
        if t.to_ascii_lowercase().contains("file:line") {
            if let Some(n) = cur {
                if !per_sec.contains(&n) {
                    per_sec.push(n);
                }
            } else {
                global_req = true;
            }
        }
    }
    (per_sec, global_req)
}

pub(super) fn deliverable_contract_defects(objective: &str, content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    let scoped = objective
        .split("\nROOT DIRECTIVE CONTEXT:")
        .next()
        .unwrap_or(objective)
        .split("\nLINEAGE CONTEXT:")
        .next()
        .unwrap_or(objective);
    let scoped_lower = scoped.to_ascii_lowercase();
    let content_trimmed = content.trim_end();
    let line_count = content_trimmed.lines().count();
    if content_trimmed.len() >= 400 && line_count <= 3 {
        let hash_n_note = if content_trimmed.contains("#n") {
            " (replace literal `#n` with real JSON `\\n` newline escapes)"
        } else {
            ""
        };
        defects.push(format!(
            "deliverable collapsed onto {} line(s) for {} bytes{}; format with real Markdown newlines and section headings",
            line_count,
            content_trimmed.len(),
            hash_n_note
        ));
    }

    let terminator_scope = scoped
        .split("\nMANDATORY NODE SUCCESS CRITERIA:")
        .next()
        .unwrap_or(scoped);
    let mandates_term = |src: &str, terminator: &str| -> bool {
        let term_lines: Vec<&str> = src.lines().collect();
        let term_lower = terminator.to_ascii_lowercase();
        let has_dir = |s: &str| {
            let sl = s.to_ascii_lowercase();
            sl.contains("exact line")
                || sl.contains("end the file")
                || sl.contains("end with")
                || sl.contains("ending with")
        };
        term_lines.iter().enumerate().any(|(idx, raw_line)| {
            let trimmed = raw_line.trim();
            if trimmed == terminator {
                return true;
            }
            let lower = trimmed.to_ascii_lowercase();
            if let Some(pos) = lower.find(&term_lower) {
                let prefix = &lower[..pos];
                let ws = prefix.len().saturating_sub(48);
                if has_dir(&prefix[ws..]) {
                    return true;
                }
                if pos <= 2 && idx > 0 && has_dir(term_lines[idx - 1]) {
                    return true;
                }
            }
            false
        })
    };
    let root_term_scope = objective
        .find("\nROOT DIRECTIVE CONTEXT:")
        .and_then(|rs| {
            let rt = &objective[rs + "\nROOT DIRECTIVE CONTEXT:".len()..];
            let rp = rt.split("\nLINEAGE CONTEXT:").next().unwrap_or(rt);
            let root_lower = rp.to_ascii_lowercase();
            let shares_deliv = scoped_lower
                .split_whitespace()
                .map(|w| {
                    let t = w.trim_matches(|c: char| {
                        matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':')
                    });
                    t.strip_prefix("write_ok:").unwrap_or(t)
                })
                .any(|w| {
                    (w.ends_with(".md") || w.ends_with(".txt"))
                        && root_lower.contains(w)
                });
            if shares_deliv
                || scoped_lower.contains("synthesize")
                || scoped_lower.contains("deliverable")
                || scoped_lower.contains("audit report")
            {
                Some(
                    rp.split("\nMANDATORY NODE SUCCESS CRITERIA:")
                        .next()
                        .unwrap_or(rp),
                )
            } else {
                None
            }
        });

    for terminator in ["END OF REPORT", "ANALYSIS_OK"] {
        let mandated = mandates_term(terminator_scope, terminator)
            || root_term_scope
                .is_some_and(|rp| mandates_term(rp, terminator));
        if mandated && !content_trimmed.ends_with(terminator) {
            defects.push(format!(
                "missing mandated terminator `{}` at end of file",
                terminator
            ));
        }
    }

    let mut section_src = terminator_scope;
    let mut sections = expected_numbered_sections(scoped);
    if sections.is_empty() {
        if let Some(rs) = objective.find("\nROOT DIRECTIVE CONTEXT:") {
            let rt = &objective[rs + "\nROOT DIRECTIVE CONTEXT:".len()..];
            let rp = rt.split("\nLINEAGE CONTEXT:").next().unwrap_or(rt);
            let root_sections = expected_numbered_sections(rp);
            let root_lower = rp.to_ascii_lowercase();
            let shares_deliverable = scoped_lower
                .split_whitespace()
                .map(|w| {
                    let t = w.trim_matches(|c: char| {
                        matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':')
                    });
                    t.strip_prefix("write_ok:").unwrap_or(t)
                })
                .any(|w| {
                    (w.ends_with(".md") || w.ends_with(".txt"))
                        && root_lower.contains(w)
                });
            if !root_sections.is_empty()
                && (shares_deliverable
                    || scoped_lower.contains("synthesize")
                    || scoped_lower.contains("deliverable")
                    || scoped_lower.contains("audit report"))
            {
                sections = root_sections;
                section_src = rp.split("\nMANDATORY NODE SUCCESS CRITERIA:").next().unwrap_or(rp);
            }
        }
    }
    let (sec_fl, global_fl) = sections_asking_file_line(section_src, &sections);
    if !sections.is_empty() {
        let missing: Vec<String> = sections
            .iter()
            .filter(|(n, l)| !contains_numbered_section_marker(content, *n, l))
            .map(|(n, l)| format!("{}. {}", n, l))
            .collect();
        if !missing.is_empty() {
            defects.push(format!("missing required section(s): {}", missing.join(", ")));
        } else if !sec_fl.is_empty() {
            let doc_lines: Vec<&str> = content.lines().collect();
            let mut starts: Vec<(usize, usize, &str)> = Vec::new();
            for (num, label) in &sections {
                if let Some(idx) = doc_lines.iter().position(|l| is_num_sec_heading(l, *num, label))
                {
                    starts.push((*num, idx, label.as_str()));
                }
            }
            for &req_num in &sec_fl {
                if let Some(&(_, s_idx, label)) = starts.iter().find(|&&(n, _, _)| n == req_num) {
                    let e_idx = starts
                        .iter()
                        .filter(|&&(n, idx, _)| n != req_num && idx > s_idx)
                        .map(|&(_, idx, _)| idx)
                        .min()
                        .unwrap_or(doc_lines.len());
                    let body = doc_lines[s_idx..e_idx].join("\n");
                    if !contains_file_line_citation(&body) {
                        defects.push(format!(
                            "section `{}. {}` asks for `file:line` citations but contains none (cite real `path/file.ext:LINE`)",
                            req_num, label
                        ));
                    }
                }
            }
        }
    }
    if (global_fl || (sections.is_empty() && !sec_fl.is_empty()))
        && !contains_file_line_citation(content)
    {
        defects.push(
            "missing required `file:line` citations (cite real `path/file.ext:LINE`)".to_string(),
        );
    }
    if !content.trim().is_empty() {
        check_cited_file_lines_on_disk(
            objective, content, &mut defects,
        );
        check_inspected_source_coverage(
            objective, content, &sections, &mut defects,
        );
        let diff_req_lower = objective
            .split("\nLINEAGE CONTEXT:")
            .next()
            .unwrap_or(objective)
            .to_ascii_lowercase();
        let _ = &scoped_lower;
        if !content.contains("NO_DEFECT")
            && (diff_req_lower.contains("exact minimal diff")
                || diff_req_lower.contains("minimal diff")
                || diff_req_lower.contains("proposed patch design"))
        {
            // W-01: parse strict unified-diff structure inside closed ```diff fences.
            fn parse_unified_hunk_header(line: &str) -> Option<(usize, usize)> {
                let rest = line.strip_prefix("@@ ")?;
                let end = rest.find(" @@")?;
                let range_part = rest[..end].trim();
                let mut parts = range_part.split_whitespace();
                let old_part = parts.next()?.strip_prefix('-')?;
                let new_part = parts.next()?.strip_prefix('+')?;
                if parts.next().is_some() {
                    return None;
                }
                let parse_range = |r: &str| -> Option<usize> {
                    let mut it = r.split(',');
                    let _start: usize = it.next()?.parse().ok()?;
                    let count: usize = match it.next() {
                        Some(c) => c.parse().ok()?,
                        None => 1,
                    };
                    if it.next().is_some() {
                        return None;
                    }
                    Some(count)
                };
                Some((parse_range(old_part)?, parse_range(new_part)?))
            }

            // Returns Ok(is_structural_noop) or Err(reason).
            fn validate_fenced_unified_diff(lines: &[&str]) -> Result<bool, String> {
                let mut idx = 0usize;
                let mut saw_minus_hdr = false;
                let mut saw_plus_hdr = false;
                let mut saw_hunk = false;
                let mut minus_lines: Vec<&str> = Vec::new();
                let mut plus_lines: Vec<&str> = Vec::new();

                while idx < lines.len() {
                    let line = lines[idx];
                    if line.starts_with("diff --git ") || line.starts_with("index ") {
                        idx += 1;
                        continue;
                    }
                    if line.starts_with("--- ") {
                        saw_minus_hdr = true;
                        saw_plus_hdr = false;
                        idx += 1;
                        continue;
                    }
                    if line.starts_with("+++ ") {
                        if !saw_minus_hdr {
                            return Err("+++ header without preceding --- header".to_string());
                        }
                        saw_plus_hdr = true;
                        idx += 1;
                        continue;
                    }
                    if line.starts_with("@@ ") {
                        if !(saw_minus_hdr && saw_plus_hdr) {
                            return Err("hunk header missing ---/+++ file headers".to_string());
                        }
                        let (old_expected, new_expected) =
                            parse_unified_hunk_header(line)
                            .ok_or_else(|| format!(
                                "malformed @@ hunk header: {line}"
                            ))?;
                        saw_hunk = true;
                        idx += 1;
                        let mut old_seen = 0usize;
                        let mut new_seen = 0usize;
                        while idx < lines.len() {
                            let hline = lines[idx];
                            if hline.starts_with("@@ ")
                                || hline.starts_with("--- ")
                                || hline.starts_with("diff --git ")
                            {
                                break;
                            }
                            if hline == r"\ No newline at end of file" {
                                idx += 1;
                                continue;
                            }
                            if let Some(rest) = hline.strip_prefix('-') {
                                old_seen += 1;
                                minus_lines.push(rest);
                            } else if let Some(rest) = hline.strip_prefix('+') {
                                new_seen += 1;
                                plus_lines.push(rest);
                            } else if hline.starts_with(' ') {
                                old_seen += 1;
                                new_seen += 1;
                            } else {
                                let sample: String = hline.chars().take(80).collect();
                                return Err(format!(
                                    "invalid non-diff line inside unified hunk: {sample:?}"
                                ));
                            }
                            idx += 1;
                        }
                        if old_seen != old_expected || new_seen != new_expected {
                            return Err(format!(
                                "hunk line counts do not match @@ header ({line}: saw old={old_seen}, new={new_seen}; expected old={old_expected}, new={new_expected})"
                            ));
                        }
                        continue;
                    }
                    let sample: String = line.chars().take(80).collect();
                    return Err(format!(
                        "non-unified-diff content inside ```diff block: {sample:?}"
                    ));
                }

                if !(saw_minus_hdr && saw_plus_hdr && saw_hunk) {
                    return Err(format!(
                        "missing unified ---/+++ headers or @@ hunk (---={saw_minus_hdr}, +++={saw_plus_hdr}, @@={saw_hunk})"
                    ));
                }
                if minus_lines.is_empty() && plus_lines.is_empty() {
                    return Err("hunk contains no changed lines".to_string());
                }
                // W-02: exact raw line equality is a structural heuristic only,
                // NOT a proof of semantic equivalence.
                let is_structural_noop =
                    !minus_lines.is_empty() && minus_lines == plus_lines;
                Ok(is_structural_noop)
            }

            let mut in_fence = false;
            let mut fence_is_diff = false;
            let mut fence_lines: Vec<&str> = Vec::new();
            let mut has_diff_hunk = false;
            let mut has_noop_diff = false;
            let mut diff_parse_err: Option<String> = None;
            let mut unclosed_diff_fence = false;
            let mut has_unified_hdr = false;
            let mut has_raw_minus = false;
            let mut has_raw_plus = false;

            for line in content.lines() {
                let t = line.trim_start();
                if let Some(rest) = t.strip_prefix("```") {
                    if !in_fence {
                        in_fence = true;
                        fence_is_diff = rest.trim().to_ascii_lowercase().starts_with("diff");
                        fence_lines.clear();
                    } else {
                        if fence_is_diff {
                            match validate_fenced_unified_diff(&fence_lines) {
                                Ok(true) => has_noop_diff = true,
                                Ok(false) => has_diff_hunk = true,
                                Err(msg) => {
                                    if diff_parse_err.is_none() {
                                        diff_parse_err = Some(msg);
                                    }
                                }
                            }
                        }
                        in_fence = false;
                        fence_is_diff = false;
                        fence_lines.clear();
                    }
                    continue;
                }
                if in_fence {
                    if fence_is_diff {
                        fence_lines.push(line);
                    }
                } else {
                    if t.starts_with("@@ ") {
                        has_unified_hdr = true;
                    }
                    if line.starts_with('-') && !line.starts_with("---") && !line.starts_with("- ") {
                        has_raw_minus = true;
                    }
                    if line.starts_with('+') && !line.starts_with("+++") && !line.starts_with("+ ") {
                        has_raw_plus = true;
                    }
                }
            }
            if in_fence && fence_is_diff {
                unclosed_diff_fence = true;
            }

            if has_noop_diff && !has_diff_hunk {
                defects.push(
                    "proposed diff matches the structural no-op heuristic (removed lines equal added lines; heuristic only, not a proof of semantic equivalence); provide a genuine minimal fix or report `NO_DEFECT`"
                        .to_string(),
                );
            } else if !has_diff_hunk && unclosed_diff_fence {
                defects.push(
                    "objective requests an exact minimal diff, but ```diff fence is unclosed; close the fenced block with a real diff hunk or report `NO_DEFECT`"
                        .to_string(),
                );
            } else if !has_diff_hunk && has_unified_hdr && (has_raw_minus || has_raw_plus) {
                defects.push(
                    "proposed diff must be wrapped in a fenced ```diff code block with a real diff hunk (not bare `-`/`+` lines)"
                        .to_string(),
                );
            } else if !has_diff_hunk {
                if let Some(reason) = diff_parse_err {
                    defects.push(format!(
                        "objective requests an exact minimal diff, but ```diff block has no real diff hunk ({reason}); provide a valid unified diff or report `NO_DEFECT`"
                    ));
                } else {
                    defects.push(
                        "objective requests an exact minimal diff, but report contains no real diff hunk (closed ```diff block with ---/+++ headers and valid @@ hunk); provide the diff or report `NO_DEFECT`"
                            .to_string(),
                    );
                }
            }
        }
    }

    defects
}
fn extract_line_file_citations(line: &str) -> Vec<(String, usize)> {
    const EXTS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".go", ".c", ".cpp", ".h",
        ".toml",
    ];
    let mut out = Vec::new();
    let b = line.as_bytes();
    for (i, &ch) in b.iter().enumerate() {
        if ch != b':' || !b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            continue;
        }
        let mut e = i + 1;
        while e < b.len() && b[e].is_ascii_digit() {
            e += 1;
        }
        let Ok(lno) = line[i + 1..e].parse::<usize>() else {
            continue;
        };
        let mut s = i;
        while s > 0
            && (b[s - 1].is_ascii_alphanumeric()
                || matches!(b[s - 1], b'_' | b'-' | b'/' | b'.'))
        {
            s -= 1;
        }
        let path = &line[s..i];
        if EXTS.iter().any(|ext| path.ends_with(ext)) {
            out.push((path.to_string(), lno));
        }
    }
    out
}

fn line_backtick_idents(line: &str, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let parts: Vec<&str> = line.split('`').collect();
    for seg in parts.iter().skip(1).step_by(2) {
        let trimmed = seg.trim();
        if trimmed.is_empty()
            || trimmed.contains(' ')
            || trimmed.contains('/')
            || trimmed == path
        {
            continue;
        }
        let leaf = trimmed
            .rsplit("::")
            .next()
            .unwrap_or(trimmed)
            .rsplit('.')
            .next()
            .unwrap_or(trimmed)
            .trim_end_matches("()");
        if leaf.len() >= 6
            && leaf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push(leaf.to_string());
        }
    }
    out
}

fn extract_known_source_paths(objective: &str, content: &str) -> Vec<String> {
    const EXTS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".go", ".c", ".cpp", ".h", ".toml",
    ];
    let mut out = Vec::new();
    for src in [objective, content] {
        for tok in src.split_whitespace() {
            let w = tok.trim_matches(|c: char| {
                matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':' | '(' | ')')
            });
            let base = match w.rsplit_once(':') {
                Some((p, n))
                    if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => p,
                _ => w,
            };
            let clean = base.trim_start_matches("./");
            if clean.contains('/')
                && EXTS.iter().any(|e| clean.ends_with(e))
                && !out.iter().any(|x| x == clean)
            {
                out.push(clean.to_string());
            }
        }
    }
    out
}

fn resolve_cited_file_text(
    cited: &str,
    known: &[String],
) -> Option<(String, String)> {
    if let Ok(text) = std::fs::read_to_string(cited) {
        return Some((cited.to_string(), text));
    }
    let norm = cited.trim_start_matches("./");
    let suffix = format!("/{}", norm);
    let mut matches: Vec<&str> = Vec::new();
    for cand in known {
        let cn = cand.trim_start_matches("./");
        if (cn == norm || cn.ends_with(&suffix))
            && !matches.contains(&cn)
            && std::path::Path::new(cn).is_file()
        {
            matches.push(cn);
        }
    }
    if matches.len() == 1 {
        let resolved = matches[0];
        if let Ok(text) = std::fs::read_to_string(resolved) {
            return Some((resolved.to_string(), text));
        }
    }
    None
}

fn strip_comments_and_strings(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            break;
        }
        if c == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        if c == '\'' {
            if chars.get(i + 1) == Some(&'\\')
                && chars.get(i + 3) == Some(&'\'')
            {
                i += 4;
                continue;
            }
            if chars.get(i + 2) == Some(&'\'') {
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn line_inside_symbol_block(
    flines: &[&str],
    sym_line: usize,
    target_line: usize,
    path: &str,
) -> bool {
    if sym_line == 0
        || sym_line >= target_line
        || target_line > flines.len()
    {
        return false;
    }
    let start_idx = sym_line - 1;
    let target_idx = target_line - 1;
    if path.ends_with(".py") {
        let head = flines[start_idx].trim_start();
        if !(head.starts_with("def ")
            || head.starts_with("async def ")
            || head.starts_with("class "))
        {
            return false;
        }
        let base_indent = flines[start_idx].len() - head.len();
        for line in &flines[start_idx + 1..=target_idx] {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - trimmed.len();
            if indent <= base_indent {
                return false;
            }
        }
        return true;
    }
    let mut depth: i32 = 0;
    let mut seen_open = false;
    let span = &flines[start_idx..=target_idx];
    let last_rel = span.len() - 1;
    for (rel, line) in span.iter().enumerate() {
        if !seen_open && rel > 12 {
            return false;
        }
        let cleaned = strip_comments_and_strings(line);
        for ch in cleaned.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    seen_open = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if !seen_open && cleaned.trim().ends_with(';') {
            return false;
        }
        if seen_open && depth <= 0 && rel < last_rel {
            return false;
        }
    }
    seen_open && depth >= 0
}

fn check_cited_file_lines_on_disk(
    objective: &str,
    content: &str,
    defects: &mut Vec<String>,
) {
    let known = extract_known_source_paths(objective, content);
    for raw_line in content.lines() {
        for (path, lno) in extract_line_file_citations(raw_line) {
            let Some((resolved_path, text)) =
                resolve_cited_file_text(&path, &known)
            else {
                continue;
            };
            let flines: Vec<&str> = text.lines().collect();
            if lno == 0 || lno > flines.len() {
                defects.push(format!(
                    "citation `{}:{}` is out of range ({} lines)",
                    path,
                    lno,
                    flines.len()
                ));
                continue;
            }
            let multi_file_line = extract_line_file_citations(raw_line).len() > 1;
            let idents = if multi_file_line {
                Vec::new()
            } else {
                line_backtick_idents(raw_line, &path)
                    .into_iter()
                    .filter(|sym| {
                        // Skip bare PascalCase type/enum variant names in prose (e.g.
                        // `Pending`, `Failed`, `DagManager`); they are routinely discussed
                        // next to any line inside a function. Explicit `` `sym` (line N) ``
                        // claims are still checked below.
                        let is_pascal = sym.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                            && !sym.contains('_');
                        !is_pascal
                    })
                    .collect()
            };
            let mut in_file: Vec<(String, Vec<usize>)> = Vec::new();
            for sym in idents {
                let hits: Vec<usize> = flines
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, l)| {
                        if l.contains(&sym) { Some(idx + 1) } else { None }
                    })
                    .collect();
                if !hits.is_empty() {
                    in_file.push((sym, hits));
                }
            }
            if !in_file.is_empty() {
                let any_near = in_file.iter().any(|(_, hits)| {
                    hits.iter().any(|&h| {
                        h.abs_diff(lno) <= 25
                            || line_inside_symbol_block(
                                &flines,
                                h,
                                lno,
                                &resolved_path,
                            )
                    })
                });
                if !any_near {
                    let (sym, hits) = &in_file[0];
                    let near = hits
                        .iter()
                        .min_by_key(|&&h| h.abs_diff(lno))
                        .copied()
                        .unwrap_or(hits[0]);
                    defects.push(format!(
                        concat!(
                            "citation `{}:{}` pairs `{}` which is not near ",
                            "line {} (nearest in `{}` is line {})"
                        ),
                        path, lno, sym, lno, resolved_path, near
                    ));
                }
            }
            if extract_line_file_citations(raw_line).len() == 1 {
                let lower_line = raw_line.to_ascii_lowercase();
                for seg in raw_line.split('`').skip(1).step_by(2) {
                    let sym = seg
                        .trim()
                        .rsplit("::")
                        .next()
                        .unwrap_or("")
                        .trim_end_matches("()");
                    if sym.len() < 6
                        || !sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        continue;
                    }
                    let pat = format!("`{}` (line ", seg.trim().to_ascii_lowercase());
                    if let Some(pos) = lower_line.find(&pat) {
                        let digits: String = lower_line[pos + pat.len()..]
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect();
                        if let Ok(sym_lno) = digits.parse::<usize>() {
                            let sym_hits: Vec<usize> = flines
                                .iter()
                                .enumerate()
                                .filter_map(|(i, l)| l.contains(sym).then_some(i + 1))
                                .collect();
                            if sym_hits.is_empty() {
                                defects.push(format!(
                                    "citation attributes `{}` (line {}) to `{}` which does not contain `{}`",
                                    sym, sym_lno, resolved_path, sym
                                ));
                            } else if !sym_hits.iter().any(|&h| {
                                h.abs_diff(sym_lno) <= 25
                                    || line_inside_symbol_block(&flines, h, sym_lno, &resolved_path)
                            }) {
                                defects.push(format!(
                                    "citation `{}` (line {}) in `{}` does not match line {} (nearest is line {})",
                                    sym, sym_lno, resolved_path, sym_lno, sym_hits[0]
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod rule_of_law_write_gate_tests {
    use super::{check_cited_file_lines_on_disk, deliverable_contract_defects};

    #[test]
    fn catches_wrong_file_test_attribution_on_single_file_line() {
        let tmp = std::env::temp_dir().join("athena_rule_of_law_graph.rs");
        std::fs::write(&tmp, "fn fail_task() {}
").unwrap();
        let report = format!(
            "- `{}:1`: `fail_task` verified by `stops_when_incomplete_graph_has_no_failed_tasks` (line 141).
",
            tmp.display()
        );
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&tmp);
        assert!(
            defs.iter().any(|d| d.contains("stops_when_incomplete_graph_has_no_failed_tasks")),
            "{defs:?}"
        );
    }

    #[test]
    fn requires_diff_unless_no_defect() {
        let obj = "Find defect.
5. Proposed patch location and exact minimal diff design.";
        let prose_only = "1. Root
`x`
2. Ev
`x`
3. Trig
`x`
4. Repro
`x`
5. Proposed patch location and exact minimal diff design
Change it later.
";
        let defs = deliverable_contract_defects(obj, prose_only);
        assert!(defs.iter().any(|d| d.contains("minimal diff")), "{defs:?}");

        let no_defect = "1. Root
NO_DEFECT
5. Proposed patch location and exact minimal diff design
No patch needed.
";
        let ok_defs = deliverable_contract_defects(obj, no_defect);
        assert!(!ok_defs.iter().any(|d| d.contains("minimal diff")), "{ok_defs:?}");
    }

    #[test]
    fn enforces_diff_from_root_directive_and_rejects_markdown_bullets() {
        let obj = "Write audit.md with proposed patch.\n\nROOT DIRECTIVE CONTEXT:\n5. Proposed patch location and exact minimal diff design.\nLINEAGE CONTEXT:\nnone";
        let bullets_only = "1. Root\n`x`\n5. Proposed patch\n- Remove old line\n+ Add bullet text\n";
        let defs = deliverable_contract_defects(obj, bullets_only);
        assert!(defs.iter().any(|d| d.contains("real diff hunk")), "{defs:?}");

        let with_diff = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-old();\n+new();\n```\n";
        let ok = deliverable_contract_defects(obj, with_diff);
        assert!(!ok.iter().any(|d| d.contains("real diff hunk")), "{ok:?}");
    }

    #[test]
    fn proximity_check_ignores_pascal_enum_variants_in_prose() {
        let tmp = std::env::temp_dir().join("athena_rol3_exec.rs");
        std::fs::write(
            &tmp,
            "enum S { Pending, Failed }
".to_string() + &"
".repeat(45) + "fn err_arm() {}
",
        )
        .unwrap();
        let report = format!("- `{}:47`: returns early leaving siblings `Pending`.
", tmp.display());
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&tmp);
        assert!(defs.is_empty(), "{defs:?}");
    }
}

fn required_inspected_sources(objective: &str) -> Vec<String> {
    const EXTS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".go", ".c", ".cpp", ".h",
    ];
    let root = objective
        .split("\nROOT DIRECTIVE CONTEXT:")
        .nth(1)
        .unwrap_or("");
    let mut srcs = Vec::new();
    for block in [objective, root] {
        let head = block
            .split("\nMANDATORY NODE SUCCESS CRITERIA:")
            .next()
            .unwrap_or(block)
            .split("\nLINEAGE CONTEXT:")
            .next()
            .unwrap_or(block);
        let mut in_read_list = false;
        for raw in head.lines() {
            let t = raw.trim();
            let tl = t.to_ascii_lowercase();
            if tl.contains("read in full")
                || tl.contains("read completely")
                || tl.contains("read these")
            {
                in_read_list = true;
            } else if in_read_list && t.is_empty() {
                in_read_list = false;
            }
            if !in_read_list {
                continue;
            }
            for tok in t.split_whitespace() {
                let w = tok.trim_matches(|c: char| {
                    matches!(
                        c,
                        '`' | '"' | '\u{27}' | ',' | '.' | ';' | ':' | '-'
                    )
                });
                if w.contains('/')
                    && EXTS.iter().any(|e| w.ends_with(e))
                    && !srcs.contains(&w.to_string())
                {
                    srcs.push(w.to_string());
                }
            }
        }
    }
    srcs
}

fn check_inspected_source_coverage(
    objective: &str,
    content: &str,
    sections: &[(usize, String)],
    defects: &mut Vec<String>,
) {
    if sections.len() < 3 || content.trim().is_empty() {
        return;
    }
    let req = required_inspected_sources(objective);
    if req.len() < 3 {
        return;
    }
    let doc_lines: Vec<&str> = content.lines().collect();
    let sec2 = sections
        .get(1)
        .and_then(|(n, l)| {
            doc_lines.iter().position(|line| is_num_sec_heading(line, *n, l))
        })
        .unwrap_or(0);
    if sec2 == 0 {
        return;
    }
    let body_lower = doc_lines[sec2..].join("\n").to_ascii_lowercase();
    let missing: Vec<String> = req
        .into_iter()
        .filter(|p| {
            let full = p.to_ascii_lowercase();
            let base = std::path::Path::new(p)
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            !body_lower.contains(&full)
                && (base.is_empty() || !body_lower.contains(&base))
        })
        .collect();
    if !missing.is_empty() {
        defects.push(format!(
            "analysis sections omit required inspected file(s): {}",
            missing.join(", ")
        ));
    }
}


/// Extract section headings from a draft report for size-budget guidance.
fn extract_sections(content: &str) -> Vec<String> {
    content
        .lines()
        .filter(|l| {
            let t = l.trim();
            t.starts_with('#')
                || (t.len() > 2 && t.as_bytes()[0].is_ascii_digit() && t.as_bytes()[1] == b'.')
        })
        .map(|l| l.trim().trim_start_matches('#').trim().to_string())
        .take(20)
        .collect()
}

/// Build the size hint for a draft deliverable. When the draft is severely
/// oversized, lists its sections and gives a concrete per-section budget so
/// the model can trim surgically instead of overcorrecting to a stub.
pub(super) fn build_size_hint(content: &str) -> String {
    let content_len = content.len();
    if content_len >= 7000 {
        let sections = extract_sections(content);
        let per_section = if sections.is_empty() {
            String::new()
        } else {
            let budget = 5000 / sections.len().max(1);
            format!(
                "\nYOUR DRAFT HAS {} SECTIONS:\n{}\nPER-SECTION BUDGET: ~{} bytes each (max 3 bullets per section).\n",
                sections.len(),
                sections
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("[{}] {}", i + 1, s))
                    .collect::<Vec<_>>()
                    .join("\n"),
                budget
            )
        };
        format!(
            "CRITICAL: Your draft ({} bytes) hit the ~8,000-byte single tool-call ceiling and was CUT OFF by the substrate before completing. This will keep failing.\n\
             HARD REQUIREMENT: the ENTIRE report including END OF REPORT must be under 5,500 bytes.\n\
             {}\
             To achieve this: (1) each numbered section = max 3 bullet points; (2) no tables; (3) no repeated context; (4) cite symbols inline like `fn_name` at file.rs not full paths; (5) cut section 7 to a single sentence listing unverified items.\n\
             Do NOT respond with a stub or summary -- write the FULL report at the reduced size.\n",
            content_len,
            per_section
        )
    } else if content_len >= 5500 {
        format!(
            "WARNING: Your draft is {} bytes. Reports over 5,500 bytes risk truncation by the tool-call substrate. Reduce to under 5,000 bytes.\n",
            content_len
        )
    } else if content_len < 200 {
        format!("Your draft is only {} bytes -- this looks like a stub. Do NOT write a stub after a truncation rejection. Write the FULL report at 2,500-5,000 bytes with every required section and the mandated terminator.\n", content_len)
    } else {
        String::new()
    }
}

/// Build the rejection observation for a truncated/incomplete deliverable.
pub(super) fn build_rejection_observation(
    path: &str,
    content: &str,
    reason: &str,
    size_hint: &str,
) -> String {
    format!(
        "[WRITE_TRUNCATION] write_file `{}` rejected: content is {} bytes{}.\n\
         {}\
         The deliverable must include every required section and end cleanly with any mission-mandated terminator (such as END OF REPORT).\n\
         Format with Markdown \\n newlines, and use backticks (`) instead of double quotes (\") for literal phrases inside prose so JSON tool arguments do not truncate.\n\
         Re-emit the entire file in one call.\n",
        path,
        content.len(),
        reason,
        size_hint
    )
}

#[cfg(test)]
mod write_truncation_gate_tests {
    use super::deliverable_truncation_flags;

    fn long_report(terminator: &str) -> String {
        format!(
            "# Audit\n\n{}\n\n{}\n",
            "All required files were read in full and every claim was verified against the source text. "
                .repeat(8),
            terminator
        )
    }

    #[test]
    fn mandated_end_of_report_terminator_is_complete() {
        let content = long_report("END OF REPORT");
        assert_eq!(deliverable_truncation_flags(&content, true), (false, false, false));
    }

    #[test]
    fn sentence_terminated_report_is_complete() {
        let content = long_report("All checks passed.");
        assert_eq!(deliverable_truncation_flags(&content, true), (false, false, false));
    }

    #[test]
    fn dangling_punctuation_is_truncated() {
        let content = long_report("let x =");
        let (fence, ending, tiny) = deliverable_truncation_flags(&content, true);
        assert!(!fence && ending && !tiny);
    }

    #[test]
    fn unclosed_fence_is_flagged() {
        let content =
            format!("{}\n```rust\nfn main() {{}}", long_report("END OF REPORT").trim_end());
        assert!(deliverable_truncation_flags(&content, true).0);
    }

    #[test]
    fn unbalanced_backticks_flag_tail() {
        let content = long_report("Uses `symbol oddly");
        assert!(deliverable_truncation_flags(&content, true).1);
    }

    #[test]
    fn tiny_semantic_report_is_flagged() {
        assert!(deliverable_truncation_flags("done.", true).2);
    }

    #[test]
    fn tiny_non_semantic_is_allowed() {
        // Over 200 bytes but under 500: non-semantic content passes the
        // tiny check. Under 200 is flagged as a stub regardless of semantic.
        let content = "done. ".repeat(40);
        assert_eq!(deliverable_truncation_flags(&content, false), (false, false, false));
    }

    #[test]
    fn stub_under_200_bytes_flagged_even_non_semantic() {
        assert!(deliverable_truncation_flags("done.", false).2);
    }

    #[test]
    fn dangling_phrases_like_cutoff_is_flagged() {
        let content = long_report("forces a halt when [CRITIC_VETO] contains phrases like ");
        let (fence, ending, tiny) = deliverable_truncation_flags(&content, true);
        assert!(!fence);
        assert!(ending, "expected `phrases like ` cutoff to be flagged");
        assert!(!tiny);
    }

    #[test]
    fn deliverable_contract_defects_catches_missing_sections_and_terminator() {
        let obj = "Write report to out.md.\nRequired report sections in exact order:\n1. Completion decision functions: details\n2. Evidence flow: details\n3. Bypass paths: details\n4. Verified defects: details\nEnd the file with the exact line:\nEND OF REPORT";
        let truncated = "1. Completion decision functions: ok\n2. Evidence flow: ok\n3. Bypass paths: stopped at phrases like ";
        let defects = super::deliverable_contract_defects(obj, truncated);
        assert!(defects.iter().any(|d| d.contains("END OF REPORT")), "{defects:?}");
        assert!(defects.iter().any(|d| d.contains("4. Verified defects")), "{defects:?}");

        let complete = "1. Completion decision functions: ok\n2. Evidence flow: ok\n3. Bypass paths: ok\n4. Verified defects: ok\nEND OF REPORT";
        assert!(super::deliverable_contract_defects(obj, complete).is_empty());
    }

    #[test]
    fn deliverable_contract_defects_inherits_numbered_sections_from_root_for_synthesis() {
        let synth_obj = "Synthesize gathered evidence into mission_01_completion_audit.md. End the file with 'END OF REPORT'.\n\nROOT DIRECTIVE CONTEXT:\nWrite mission_01_completion_audit.md.\nRequired report sections in exact order:\n1. Completion decision functions: details\n2. Evidence flow: details\n3. Bypass paths: details\n4. Verified defects: details\nLINEAGE CONTEXT:\n[READ_OK] x.rs";
        let missing_sec4 = "1. Completion decision functions: ok\n2. Evidence flow: ok\n3. Bypass paths: ok\nEND OF REPORT";
        let defects = super::deliverable_contract_defects(synth_obj, missing_sec4);
        assert!(defects.iter().any(|d| d.contains("4. Verified defects")), "{defects:?}");
    }

    #[test]
    fn deliverable_contract_defects_rejects_collapsed_single_line_report() {
        let obj = "Write mission_01_completion_audit.md.\nRequired report sections in exact order:\n1. Completion decision functions: details\n2. Evidence flow: details\n3. Bypass paths: details\n4. Verified defects: details\nEnd the file with the exact line:\nEND OF REPORT";
        let single_line = format!(
            "1. Completion decision functions: {} 2. Evidence flow: ok 3. Bypass paths: ok 4. Verified defects: ok END OF REPORT",
            "detail ".repeat(70)
        );
        let defects = super::deliverable_contract_defects(obj, &single_line);
        assert!(defects.iter().any(|d| d.contains("collapsed onto 1 line(s)")), "{defects:?}");
    }

    #[test]
    fn end_of_report_with_analysis_ok_criteria_does_not_mandate_analysis_ok_terminator() {
        let obj = "Synthesize the audit into mission_01_completion_audit.md, ending with the exact line END OF REPORT.\n\nMANDATORY NODE SUCCESS CRITERIA:\nANALYSIS_OK\nWRITE_OK:mission_01_completion_audit.md";
        let complete = "1. Completion decision functions: ok\nEND OF REPORT";
        assert!(super::deliverable_contract_defects(obj, complete).is_empty());
    }

    #[test]
    fn deliverable_contract_defects_enforces_file_line_per_section() {
        let obj = concat!(
            "Synthesize into out.md. The report must include:\n",
            "1. Files inspected: list files.\n",
            "2. Mechanism comparison: modeled in code (file:line).\n",
            "3. Concrete failure scenarios: file:line evidence.\n",
            "End with: END OF REPORT"
        );
        let miss3 = concat!(
            "## 1. Files Inspected\n- a.rs\n",
            "## 2. Mechanism Comparison\n- `verifier.rs:255`\n",
            "## 3. Concrete Failure Scenarios\n- `critic.rs` gap\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(obj, miss3);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].contains("3. Concrete failure scenarios"));
        let ok = concat!(
            "## 1. Files Inspected\n- a.rs\n",
            "## 2. Mechanism Comparison\n- `verifier.rs:255`\n",
            "## 3. Concrete Failure Scenarios\n- `critic.rs:118`\n",
            "END OF REPORT"
        );
        assert!(super::deliverable_contract_defects(obj, ok).is_empty());
        assert!(!super::contains_file_line_citation("127.0.0.1:8080"));
        assert!(!super::contains_file_line_citation("file.rs:line"));
    }

    #[test]
    fn write_ok_token_and_containing_inherit_file_line_gate() {
        let obj = concat!(
            "OBJECTIVE: Read and analyze completion_engine.rs.\n",
            "MANDATORY NODE SUCCESS CRITERIA:\n",
            "- WRITE_OK:audit_report.md\n\n",
            "ROOT DIRECTIVE CONTEXT:\n",
            "Write `audit_report.md` containing:\n",
            "1. Files inspected.\n",
            "2. Mechanism comparison (`file:line`).\n",
            "3. Concrete failure scenarios (`file:line`).\n",
            "End with: `END OF REPORT`"
        );
        let bad = concat!(
            "## 1. Files Inspected\n- completion_engine.rs\n",
            "## 2. Mechanism Comparison\n- No line citation.\n",
            "## 3. Concrete Failure Scenarios\n- No line citation.\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(obj, bad);
        assert_eq!(d.len(), 2, "{d:?}");
        let no_term = bad.strip_suffix("END OF REPORT").unwrap();
        let d2 = super::deliverable_contract_defects(obj, no_term);
        assert_eq!(d2.len(), 3, "{d2:?}");
        assert!(d2.iter().any(|x| x.contains("terminator")), "{d2:?}");
    }

    #[test]
    fn validates_real_file_line_proximity_and_inspected_coverage() {
        let tmp = std::env::temp_dir().join("wg_real_src_test.rs");
        let mut lines = vec!["// header".to_string(); 145];
        lines[138] = "pub fn target_gate() {}".to_string();
        std::fs::write(&tmp, lines.join("\n")).unwrap();
        let tp = tmp.to_string_lossy().to_string();

        let obj = concat!(
            "Read in full:\n",
            "- src/a.rs\n- src/b.rs\n- src/c.rs\n\n",
            "Write report containing:\n",
            "1. Files inspected.\n",
            "2. Mechanism (`file:line`).\n",
            "3. Failures (`file:line`).\n",
            "End with: `END OF REPORT`"
        );
        let bad = format!(
            concat!(
                "## 1. Files Inspected\n- src/a.rs\n- src/b.rs\n",
                "- src/c.rs\n",
                "## 2. Mechanism\n- `target_gate` (`{tp}:105`) on `src/a.rs`",
                "\n",
                "## 3. Failures\n- `target_gate` (`{tp}:139`) on `src/a.rs`",
                "\nEND OF REPORT"
            ),
            tp = tp
        );
        let d = super::deliverable_contract_defects(obj, &bad);
        assert!(d.iter().any(|x| x.contains("line 139")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("src/b.rs")), "{d:?}");

        let ok = format!(
            concat!(
                "## 1. Files Inspected\n- src/a.rs\n- src/b.rs\n",
                "- src/c.rs\n",
                "## 2. Mechanism\n- `target_gate` (`{tp}:139`) in ",
                "`src/a.rs`, `src/b.rs`\n",
                "## 3. Failures\n- `target_gate` (`{tp}:139`) in `src/c.rs`",
                "\nEND OF REPORT"
            ),
            tp = tp
        );
        assert!(super::deliverable_contract_defects(obj, &ok).is_empty());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn resolves_short_cited_paths_via_known_sources() {
        let dir = std::env::temp_dir().join(format!(
            "af_short_cite_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("short_target_mod.rs");
        let mut src = String::new();
        for _ in 0..139 {
            src.push_str("// filler\n");
        }
        src.push_str("pub fn short_cite_fn() {}\n");
        std::fs::write(&file, &src).unwrap();
        let fp = file.display().to_string();
        let obj = format!(
            concat!(
                "Read in full:\n- {fp}\n\n",
                "Synthesize into out.md:\n",
                "1. Mechanism comparison (file:line).\n",
                "END OF REPORT"
            ),
            fp = fp
        );
        let bad = concat!(
            "## 1. Mechanism Comparison\n",
            "- `short_cite_fn` (`short_target_mod.rs:20`)\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(&obj, bad);
        assert!(
            d.iter().any(|x| x.contains("line 20") && x.contains("140")),
            "{d:?}"
        );
        let ok = concat!(
            "## 1. Mechanism Comparison\n",
            "- `short_cite_fn` (`short_target_mod.rs:140`)\n",
            "END OF REPORT"
        );
        assert!(super::deliverable_contract_defects(&obj, ok).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn must_contain_in_order_parses_sections_and_rejects_prose() {
        let obj = concat!(
            "`mission_05_reliability_defect.md` must contain, in order:\n",
            "1. Root cause (`file:line`).\n",
            "2. Supporting code evidence.\n",
            "3. Trigger conditions & why safeguards fail.\n",
            "4. Reproduction path.\n",
            "End with the exact line: END OF REPORT"
        );
        let three_sec = concat!(
            "### 1. Binary Path\nRoot cause noted in prose.\n",
            "### 2. Execution\nEvidence in prose.\n",
            "### 3. State\nReproduction path skipped.\n",
            "END OF REPORT"
        );
        let d = super::deliverable_contract_defects(obj, three_sec);
        assert!(
            d.iter().any(|x| x.contains("4. Reproduction path")),
            "{d:?}"
        );
        let ok = concat!(
            "1. Root cause\n`a.rs:10`\n",
            "2. Supporting code evidence\n`a.rs:10`\n",
            "3. Trigger conditions\nDetails\n",
            "4. Reproduction path\nSteps\n",
            "END OF REPORT"
        );
        assert!(super::deliverable_contract_defects(obj, ok).is_empty());
    }

    #[test]
    fn allows_citation_inside_multiline_fn_block_only() {
        let tmp = std::env::temp_dir().join("wg_block_span_test.rs");
        let mut lines = vec!["// filler".to_string(); 120];
        lines[10] = "pub fn long_fn() {".to_string();
        lines[60] = "    let x = 1;".to_string();
        lines[80] = "}".to_string();
        lines[105] = "pub fn other_fn() {}".to_string();
        std::fs::write(&tmp, lines.join("\n")).unwrap();
        let tp = tmp.to_string_lossy().to_string();
        let obj = format!(
            concat!(
                "Read in full:\n- {tp}\nWrite report:\n",
                "1. Root (`file:line`).\nEND OF REPORT"
            ),
            tp = tp
        );
        let inside = format!("1. Root\n- `long_fn` at `{tp}:61`\nEND OF REPORT");
        assert!(
            super::deliverable_contract_defects(&obj, &inside).is_empty()
        );
        let out = format!("1. Root\n- `long_fn` at `{tp}:106`\nEND OF REPORT");
        let d = super::deliverable_contract_defects(&obj, &out);
        assert!(d.iter().any(|x| x.contains("not near line 106")), "{d:?}");
        let _ = std::fs::remove_file(&tmp);
    }
}


#[cfg(test)]
mod unified_diff_gate_tests {
    use super::deliverable_contract_defects;

    const OBJ: &str = "Write audit.md with proposed patch.\n\nROOT DIRECTIVE CONTEXT:\n5. Proposed patch location and exact minimal diff design.\nLINEAGE CONTEXT:\nnone";

    #[test]
    fn accepts_valid_unified_diff_with_context() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,3 +10,3 @@ fn f()\n let a = 1;\n-let b = 2;\n+let b = 3;\n let c = 4;\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.is_empty(), "{defs:?}");
    }

    #[test]
    fn rejects_prose_bullets_inside_diff_fence() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n- remove old bug\n+ add new fix\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("real diff hunk")), "{defs:?}");
    }

    #[test]
    fn rejects_headerless_diff_fence() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n-old();\n+new();\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("real diff hunk")), "{defs:?}");
    }

    #[test]
    fn rejects_mismatched_hunk_line_counts() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,1 @@\n-old();\n+new();\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("line counts")), "{defs:?}");
    }

    #[test]
    fn rejects_empty_and_unclosed_diff_fence() {
        let empty = "1. Root\n`x`\n5. Proposed patch\n```diff\n```\n";
        let d1 = deliverable_contract_defects(OBJ, empty);
        assert!(d1.iter().any(|d| d.contains("real diff hunk")), "{d1:?}");

        let unclosed = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a();\n+b();\n";
        let d2 = deliverable_contract_defects(OBJ, unclosed);
        assert!(d2.iter().any(|d| d.contains("unclosed")), "{d2:?}");
    }

    #[test]
    fn flags_structural_noop_with_heuristic_disclaimer() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-same();\n+same();\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("structural no-op heuristic")), "{defs:?}");
    }

    #[test]
    fn indentation_change_is_not_flagged_as_structural_noop() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.py\n+++ b/x.py\n@@ -1,1 +1,1 @@\n-  x()\n+    x()\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.is_empty(), "{defs:?}");
    }
}


/// Recompute `@@ -a,b +c,d @@` counts from the hunk body inside ```diff fences,
/// and turn empty lines inside a hunk into context lines.
pub(crate) fn normalize_diff_hunk_headers(md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let (mut in_diff, mut in_hunk, mut i) = (false, false, 0usize);
    while i < lines.len() {
        let l = lines[i];
        if !in_diff {
            in_diff = l.trim_start().starts_with("```diff");
            out.push(l.to_string());
            i += 1;
            continue;
        }
        if l.trim_start().starts_with("```") {
            in_diff = false;
            in_hunk = false;
            out.push(l.to_string());
            i += 1;
            continue;
        }
        if l.starts_with("--- ") || l.starts_with("diff --git ") {
            in_hunk = false;
        }
        if let Some(rest) = l.strip_prefix("@@ ") {
            if let Some(end) = rest.find(" @@") {
                let tail = &rest[end + 3..];
                let mut p = rest[..end].split_whitespace();
                let start = |s: Option<&str>, c: char| -> Option<usize> {
                    s?.strip_prefix(c)?.split(',').next()?.parse().ok()
                };
                if let (Some(os), Some(ns)) = (start(p.next(), '-'), start(p.next(), '+')) {
                    let (mut o, mut n, mut j) = (0usize, 0usize, i + 1);
                    while j < lines.len() {
                        let h = lines[j];
                        if h.starts_with("@@ ")
                            || h.starts_with("--- ")
                            || h.starts_with("diff --git ")
                            || h.trim_start().starts_with("```")
                        {
                            break;
                        }
                        match h.chars().next() {
                            Some('+') => n += 1,
                            Some('-') => o += 1,
                            Some(' ') | None => {
                                o += 1;
                                n += 1;
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    out.push(format!("@@ -{},{} +{},{} @@{}", os, o, ns, n, tail));
                    in_hunk = true;
                    i += 1;
                    continue;
                }
            }
        }
        if in_hunk && l.is_empty() {
            out.push(" ".to_string());
        } else {
            out.push(l.to_string());
        }
        i += 1;
    }
    let mut s = out.join("\n");
    if md.ends_with('\n') {
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod normalize_hunk_tests {
    use super::normalize_diff_hunk_headers;

    #[test]
    fn fixes_hunk_counts() {
        let md = "```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -249,3 +249,3 @@\n ctx\n-old\n+new\n ctx2\n ctx3\n```\n";
        assert!(normalize_diff_hunk_headers(md).contains("@@ -249,4 +249,4 @@"));
    }
}

#[cfg(test)]
mod truncation_marker_tests {
    use super::*;

    /// strategize.rs counts this literal to decide when to fall back; keep it stable.
    #[test]
    fn rejection_observation_contains_counted_marker() {
        let content = "# r\n```diff\n- a\n";
        let hint = build_size_hint(content);
        let obs = build_rejection_observation("r.md", content, " (test)", &hint);
        assert!(obs.contains("[WRITE_TRUNCATION]"));
        assert!(!obs.contains("[WRITE_TRUNCATION_TERMINAL]"));
    }
}
