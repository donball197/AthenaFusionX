fn passed_counts(text: &str) -> Vec<u64> {
    let lower = text.to_ascii_lowercase();
    let raw: Vec<&str> = lower.split_whitespace().collect();
    let w: Vec<&str> =
        raw.iter().map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric())).collect();
    let mut out = Vec::new();
    for i in 1..w.len() {
        if w[i] == "passed" || w[i] == "passing" {
            let j = if i >= 2 && matches!(w[i - 1], "test" | "tests") { i - 2 } else { i - 1 };
            if !raw[j..i].iter().any(|t| t.ends_with([',', ';', ':', '.'])) {
                out.extend(w[j].parse::<u64>().ok());
            }
        }
        if i >= 2 && w[i - 2] == "pass" && w[i - 1] == "count" {
            out.extend(w[i].parse::<u64>().ok());
        }
    }
    out
}

/// Pass counts claimed in `report` that no command output in `evidence` shows.
pub fn pass_count_conflicts(report: &str, evidence: &str) -> Vec<String> {
    let mut real = Vec::new();
    let mut real_tests: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut in_cmd = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if t.starts_with('[') && !t.starts_with(crate::evidence_markers::tag::CMD_HASH) {
            in_cmd = t.starts_with(crate::evidence_markers::tag::CMD_OK)
                || t.starts_with(crate::evidence_markers::tag::CMD_FAILED)
                || t.starts_with(crate::evidence_markers::tag::CMD_ERR);
        }
        if in_cmd
            && t.starts_with("test ")
            && (t.ends_with(" ... ok") || t.ends_with(" ... FAILED") || t.ends_with(" ... ignored"))
        {
            if let Some(name) = t.strip_prefix("test ").and_then(|r| r.split_whitespace().next()) {
                real_tests.insert(name.to_string());
            }
        }
        if in_cmd && (t.starts_with("test result:") || t.contains(" passed in ")) {
            real.extend(passed_counts(line));
        }
    }
    if real.is_empty() {
        if !evidence.contains(crate::evidence_markers::tag::CMD_PREFIX) {
            return Vec::new();
        }
        return passed_counts(report)
            .into_iter()
            .map(|n| format!("claimed {n} passed, but no command output shows a test run"))
            .collect();
    }
    let sum: u64 = real.iter().sum();
    let mut conflicts: Vec<String> = passed_counts(report)
        .into_iter()
        .filter(|n| *n != sum && !real.contains(n))
        .map(|n| format!("claimed {n} passed, command output shows {real:?}"))
        .collect();
    if !real_tests.is_empty() {
        let words: Vec<&str> = report.split_whitespace().collect();
        for w in words.windows(4) {
            if w[0].trim_matches(['"', '\'', '`']) == "test"
                && w[2] == "..."
                && (w[3].starts_with("ok") || w[3].starts_with("FAILED"))
                && !real_tests.contains(w[1])
            {
                conflicts.push(format!(
                    "claimed test `{}` did not appear in command output ({real_tests:?})",
                    w[1]
                ));
            }
        }
    }
    conflicts
}
