//! Deliverable truncation classification and size-budget hints.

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

pub(in crate::cortical_loop) fn deliverable_truncation_flags(
    content: &str,
    semantic: bool,
) -> (bool, bool, bool) {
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
    let body = content.trim();
    let clean_term =
        tail_lower.contains("end of report") || tail.ends_with(['.', '`', '|', '!', '?']);
    let short_complete = body.len() >= 200
        && body.contains('\n')
        && !unclosed_fence
        && !truncated_ending
        && clean_term;
    let tiny = body.len() < 200 || (body.len() < 500 && semantic && !short_complete);
    (unclosed_fence, truncated_ending, tiny)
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
pub(in crate::cortical_loop) fn build_size_hint(content: &str) -> String {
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
        format!(
            "Your draft is only {} bytes -- this looks like a stub. Do NOT write a stub after a truncation rejection. Write the FULL report at 2,500-5,000 bytes with every required section and the mandated terminator.\n",
            content_len
        )
    } else {
        String::new()
    }
}

/// Build the rejection observation for a truncated/incomplete deliverable.
pub(in crate::cortical_loop) fn build_rejection_observation(
    path: &str,
    content: &str,
    reason: &str,
    size_hint: &str,
) -> String {
    if reason.contains("citation `") {
        return format!(
            "[WRITE_TRUNCATION] write_file `{}` rejected for a bad citation, not truncation{}.\n\
             Correct that line number (use the nearest line named above), then re-emit the entire file in one call.\n",
            path, reason
        );
    }
    if size_hint.is_empty()
        && !reason.contains("unclosed")
        && !reason.contains("mid-structure")
        && !reason.contains("too short")
    {
        return format!(
            "[WRITE_TRUNCATION] write_file `{}` rejected for deliverable contract requirements, not truncation{}.\n\
             Satisfy the missing requirement(s) named above and re-emit the entire file in one call.\n",
            path, reason
        );
    }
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
