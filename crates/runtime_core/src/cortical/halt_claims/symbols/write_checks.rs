use super::matching::*;
use super::super::{is_report_artifact, strip_lineage};

fn proposed_diff_scope_start(content: &str) -> Option<usize> {
    let mut off = 0usize;
    let mut in_fence = false;
    let mut first_diff_off: Option<usize> = None;
    for raw_line in content.split_inclusive('\n') {
        let line_off = off;
        off += raw_line.len();
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let t = line.trim_start();
        let lower = t.to_ascii_lowercase();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                if rest.trim().to_ascii_lowercase().starts_with("diff") && first_diff_off.is_none()
                {
                    first_diff_off = Some(line_off);
                }
            } else {
                in_fence = false;
            }
        } else if !in_fence {
            let is_heading = t.starts_with('#');
            let body = t.trim_start_matches('#').trim_start();
            let is_sec5_heading = (body.starts_with("5.") || body.starts_with("5)"))
                && (is_heading
                    || lower.contains("patch")
                    || lower.contains("diff")
                    || lower.contains("fix"));
            let is_proposed_heading = is_heading
                && (lower.contains("proposed patch")
                    || lower.contains("minimal diff")
                    || lower.contains("patch location"));
            if is_sec5_heading || is_proposed_heading {
                return Some(line_off);
            }
        }
    }
    first_diff_off
}

pub fn write_report_unsupported_absences(
    path: &str,
    content: &str,
    local_evidence: &str,
) -> Vec<String> {
    if !is_report_artifact(path) {
        return Vec::new();
    }
    let corpus = verification_corpus(local_evidence, "");
    let Some(scope_start) = proposed_diff_scope_start(content) else {
        return unsupported_absence_symbols(content, &corpus, local_evidence);
    };
    let diff_declared = diff_declared_idents(content);
    let mut out = unsupported_absence_symbols(&content[..scope_start], &corpus, local_evidence);
    for sym in unsupported_absence_symbols(&content[scope_start..], &corpus, local_evidence) {
        if diff_declared.contains(&sym) {
            continue;
        }
        if !out.iter().any(|existing| existing == &sym) {
            out.push(sym);
            if out.len() >= 5 {
                break;
            }
        }
    }
    out
}

fn diff_declared_idents(content: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut in_fence = false;
    let mut fence_is_diff = false;
    for line in content.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_is_diff = rest.trim().to_ascii_lowercase().starts_with("diff");
            } else {
                in_fence = false;
                fence_is_diff = false;
            }
            continue;
        }
        if !in_fence || !fence_is_diff || !t.starts_with('+') || t.starts_with("+++") {
            continue;
        }
        let body = t[1..].trim_start();
        let tokens: Vec<&str> = body.split_whitespace().collect();
        let mut i = 0usize;
        while i < tokens.len() {
            let tok = tokens[i];
            if tok == "pub" || tok.starts_with("pub(") || tok == "async" || tok == "unsafe" {
                i += 1;
                continue;
            }
            if tok == "extern" {
                i += 1;
                if i < tokens.len() && tokens[i].starts_with('"') {
                    i += 1;
                }
                continue;
            }
            if tok == "const" && tokens.get(i + 1) == Some(&"fn") {
                i += 1;
                continue;
            }
            break;
        }
        let Some(&kw) = tokens.get(i) else {
            continue;
        };
        if !matches!(kw, "fn" | "struct" | "enum" | "trait" | "type" | "const" | "static" | "mod") {
            continue;
        }
        let Some(&raw_name) = tokens.get(i + 1) else {
            continue;
        };
        let name: String =
            raw_name.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if is_ident(&name) {
            out.insert(name);
        }
    }
    out
}

fn is_proposed_or_fixture_symbol(content: &str, sym: &str) -> bool {
    const OS_SIGNALS: &[&str] = &[
        "SIGKILL", "SIGTERM", "SIGINT", "SIGHUP", "SIGQUIT", "SIGABRT", "SIGSEGV", "SIGPIPE",
        "SIGSTOP", "SIGCONT",
    ];
    if OS_SIGNALS.contains(&sym) {
        return true;
    }
    let scope_start = proposed_diff_scope_start(content);
    let is_diff_declared = diff_declared_idents(content).contains(sym);
    let is_single_upper = sym.len() == 1 && sym.chars().all(|c| c.is_ascii_uppercase());
    let needle = format!("`{}`", sym);
    let mut off = 0usize;
    let mut in_fence = false;
    let mut fence_is_diff = false;
    let mut seen = 0usize;
    let mut exempted = 0usize;
    let mut fixture_declared = false;

    const PROPOSAL_CUES: &[&str] = &[
        "add one helper",
        "add a helper",
        "add helper",
        "new helper",
        "new function",
        "new method",
        "proposed helper",
        "proposed function",
        "proposed method",
        "helper named",
        "function named",
        "method named",
        "introduce ",
        "define a ",
        "add a test",
        "new test",
        "test named",
        "for example",
        "e.g.",
        "synthetic",
        "placeholder",
        "dummy ",
        "whose `id` is",
        "whose id is",
        "id is `",
        "id: `",
        "identifier `",
        "named `",
        "description `",
        "description is ",
        "description: ",
        "label `",
        "label is ",
    ];

    for raw_line in content.split_inclusive('\n') {
        let line_off = off;
        off += raw_line.len();
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_is_diff = rest.trim().to_ascii_lowercase().starts_with("diff");
            } else {
                in_fence = false;
                fence_is_diff = false;
            }
            continue;
        }
        if !line.contains(&needle) {
            continue;
        }
        seen += 1;
        let in_diff_add = in_fence && fence_is_diff && t.starts_with('+') && !t.starts_with("+++");
        let lower = line.to_ascii_lowercase();
        let proposes_helper = (lower.contains("add ")
            || lower.contains("new ")
            || lower.contains("proposed ")
            || lower.contains("introduce ")
            || lower.contains("create "))
            && (lower.contains("helper")
                || lower.contains("function")
                || lower.contains("method")
                || lower.contains("test"));
        let fixture_letter = is_single_upper
            && (lower.contains("task")
                || lower.contains("node")
                || lower.contains("step")
                || lower.contains("dep")
                || lower.contains("fails"));
        if fixture_letter {
            fixture_declared = true;
        }
        let in_proposed_scope = scope_start.is_some_and(|start| line_off >= start);
        if in_diff_add
            || (in_proposed_scope && is_diff_declared)
            || proposes_helper
            || fixture_letter
            || PROPOSAL_CUES.iter().any(|cue| lower.contains(cue))
        {
            exempted += 1;
        }
    }
    if is_single_upper && fixture_declared {
        return true;
    }
    seen > 0 && seen == exempted
}

/// Deterministic check: does a `[HALT]` statement's parenthesized `root cause (...)`
/// contradict the on-disk report artifact? Returns `Some(reason)` on contradiction.
pub fn halt_root_cause_conflicts_with_artifact(
    halt_text: &str,
    artifact_body: &str,
) -> Option<String> {
    let h_lower = halt_text.to_ascii_lowercase();
    let rc_clause = if let Some(pos) = h_lower.find("root cause (") {
        let start = pos + "root cause (".len();
        let rel_end = h_lower[start..].find(')')?;
        h_lower[start..start + rel_end].trim()
    } else {
        let pos = h_lower.find("root cause:")?;
        let start = pos + "root cause:".len();
        let rest = h_lower[start..].trim_start_matches([' ', '\t', '\r', '\n']);
        let end = rest.find("\n\n").or_else(|| rest.find("\n## ")).unwrap_or(rest.len()).min(400);
        rest[..end].trim()
    };
    if rc_clause.is_empty() {
        return None;
    }

    let art_lower = artifact_body.to_ascii_lowercase();
    let sec1_end = art_lower
        .find(
            "
## 2",
        )
        .or_else(|| {
            art_lower.find(
                "
2.",
            )
        })
        .or_else(|| {
            art_lower.find(
                "
2)",
            )
        })
        .unwrap_or(art_lower.len());
    let sec1 = &art_lower[..sec1_end];

    const STOP: &[&str] = &[
        "failure", "error", "status", "state", "issue", "defect", "report", "check", "value",
        "logic", "wrong", "never", "always", "could", "would", "should", "which", "there", "their",
        "where", "being", "while", "after", "before", "without", "because", "cause", "tasks",
        "nodes", "files", "lines", "calls", "returns", "handled", "handling", "missing", "valid",
        "invalid", "during", "when", "from", "into", "with", "that", "this", "then", "does",
        "have",
    ];

    let rc_files: Vec<&str> = rc_clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.' && c != '/' && c != '-')
        .filter_map(|raw| {
            let trimmed = raw.trim_matches(['.', '-', '/']);
            let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
            if base.ends_with(".rs")
                || base.ends_with(".py")
                || base.ends_with(".ts")
                || base.ends_with(".go")
            {
                Some(base)
            } else {
                None
            }
        })
        .collect();
    let missing_files: Vec<&str> =
        rc_files.iter().copied().filter(|f| !sec1.contains(*f)).collect();
    if !rc_files.is_empty() && !missing_files.is_empty() {
        return Some(format!(
            "halt root cause cites file(s) {:?} which do not appear in Section 1 of the report on disk",
            missing_files
        ));
    }

    let tokens: Vec<&str> = rc_clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 5 && !STOP.contains(t))
        .collect();
    if tokens.is_empty() {
        return None;
    }

    let missing_idents: Vec<&str> =
        tokens.iter().copied().filter(|t| t.contains('_') && !art_lower.contains(t)).collect();
    if !missing_idents.is_empty() {
        return Some(format!(
            "halt root cause cites {:?}, which does not appear in the report on disk (halt claims `{}`)",
            missing_idents, rc_clause
        ));
    }

    if tokens.len() >= 2 {
        let any_in_sec1 = tokens.iter().any(|t| {
            let stem = &t[..t.len().min(5)];
            sec1.contains(stem)
        });
        if !any_in_sec1 {
            return Some(format!(
                "halt root cause (`{}`) shares no key terms ({:?}) with Section 1 of the report on disk",
                rc_clause, tokens
            ));
        }
    }
    None
}

pub fn write_report_unverified_with_suggestions(
    path: &str,
    content: &str,
    local_evidence: &str,
    objective: &str,
    allow_objective_corpus: bool,
) -> Vec<(String, Option<String>)> {
    if !is_report_artifact(path) {
        return Vec::new();
    }
    let mut corpus = verification_corpus(local_evidence, "");
    if allow_objective_corpus {
        corpus.push('\n');
        corpus.push_str(strip_lineage(objective));
    }
    let obj_clean = strip_lineage(objective);
    unverified_symbols(content, &corpus)
        .into_iter()
        .filter(|s| !is_proposed_or_fixture_symbol(content, s) && !word_present(obj_clean, s))
        .map(|s| {
            let hint = suggest_verified_similar(&s, &corpus).filter(|h| {
                // Avoid silly hints like `child` -> `Build` on short lowercase names.
                let s_lower = s.chars().next().is_some_and(|c| c.is_ascii_lowercase());
                let h_upper = h.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                !(s_lower && h_upper && s.len() <= 6)
            });
            (s, hint)
        })
        .collect()
}

pub fn write_report_unverified_symbols(
    path: &str,
    content: &str,
    local_evidence: &str,
    objective: &str,
    allow_objective_corpus: bool,
) -> Vec<String> {
    write_report_unverified_with_suggestions(
        path,
        content,
        local_evidence,
        objective,
        allow_objective_corpus,
    )
    .into_iter()
    .map(|(s, _)| s)
    .collect()
}

pub fn unverified_symbols_in_halt(report: &str, corpus: &str) -> Vec<String> {
    unverified_symbols(report, corpus)
        .into_iter()
        .filter(|s| !is_proposed_or_fixture_symbol(report, s))
        .collect()
}
