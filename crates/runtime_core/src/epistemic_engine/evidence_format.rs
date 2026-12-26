use super::EpistemicEngine;

impl EpistemicEngine {
    /// Prefixes `[READ_OK]` / `[READ_CHUNK_OK]` body lines with `L<n>:`
    /// for LLM prompts without altering stored session evidence.
    pub(crate) fn number_read_bodies_for_prompt(evidence: &str) -> String {
        let parse_chunk_start = |ts: &str| -> usize {
            ts.split("| Lines ")
                .nth(1)
                .and_then(|rest| rest.split('-').next())
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(1)
        };
        let is_stop = |t: &str| -> bool {
            [
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                "[PROPOSITION]",
                crate::evidence_markers::tag::WRITE_OK,
                "[WRITE_ACCEPTED]",
                crate::evidence_markers::tag::CMD_OK,
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::SEARCH_CHECKED_OK,
                "[CONTENT TRUNCATED",
                "[INHERITED_EVIDENCE_BODY_",
                "[END_INHERITED",
                crate::evidence_markers::tag::HALT,
                crate::evidence_markers::tag::CRITIC_VETO,
                "[CONFORMANCE",
                "ARTIFACT CONTENT (",
                "[VERIFY_READ",
                "[WRITE_TRUNCATION]",
                "[PARSE_FAULT]",
                "[END PINNED",
                "[... ",
                "... [",
            ]
            .iter()
            .any(|p| t.starts_with(p))
        };

        let mut out = String::with_capacity(evidence.len() + 1024);
        let mut pending = false;
        let mut next_line: Option<usize> = None;
        let mut first_body = false;

        for line in evidence.lines() {
            let ts = line.trim_start();
            if ts.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK) {
                pending = true;
                next_line = Some(parse_chunk_start(ts));
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if ts.starts_with(crate::evidence_markers::tag::READ_OK) {
                pending = true;
                next_line = Some(1);
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if pending {
                out.push_str(line);
                out.push('\n');
                if ts == "FULL FILE CONTENT:" || ts == "CONTENT:" {
                    pending = false;
                    first_body = true;
                } else if ts == "DIRECTORY LISTING:" || is_stop(ts) {
                    pending = false;
                    next_line = None;
                }
                continue;
            }
            if let Some(n) = next_line {
                if is_stop(ts) {
                    next_line = None;
                    first_body = false;
                    out.push_str(line);
                    out.push('\n');
                    continue;
                }
                if first_body {
                    first_body = false;
                    let prefix = format!("L{}: ", n);
                    if line.starts_with(&prefix) {
                        next_line = None;
                        out.push_str(line);
                        out.push('\n');
                        continue;
                    }
                }
                out.push_str(&format!("L{}: {}\n", n, line));
                next_line = Some(n.saturating_add(1));
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !evidence.ends_with('\n') && out.ends_with('\n') {
            out.pop();
        }
        out
    }

    pub(crate) fn compress_preserving_reads(evidence: &str, head: usize, tail: usize) -> String {
        Self::compress_preserving_reads_budget(evidence, head, tail, 100_000)
    }

    pub(crate) fn compress_preserving_reads_budget(
        evidence: &str,
        head: usize,
        tail: usize,
        max_pinned_total: usize,
    ) -> String {
        Self::compress_preserving_reads_budget_cap(evidence, head, tail, max_pinned_total, 30_000)
    }

    /// Same as `compress_preserving_reads_budget` with an explicit per-read cap.
    /// The final HALT verifier uses a larger cap so files of ~50-80 KB are
    /// judged whole instead of being cut mid-function.
    pub(crate) fn compress_preserving_reads_budget_cap(
        evidence: &str,
        head: usize,
        tail: usize,
        max_pinned_total: usize,
        max_region: usize,
    ) -> String {
        let n_read_regions = evidence
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                t.starts_with(crate::evidence_markers::tag::READ_OK)
                    || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            })
            .map(|l| l.trim())
            .collect::<std::collections::HashSet<_>>()
            .len()
            .max(1);
        let per_region_cap = (max_pinned_total / n_read_regions).clamp(3_000, max_region);

        let starts_read_region = |line: &str| {
            let t = line.trim_start();
            t.starts_with(crate::evidence_markers::tag::READ_OK)
                || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        };

        let starts_grep_cmd = |line: &str| {
            line.trim_start().strip_prefix("[CMD_OK] Command: ").is_some_and(|cmd| {
                cmd.split(['|', '&', ';']).any(|seg| {
                    let mut toks = seg.split_whitespace();

                    matches!(toks.next(), Some("grep") | Some("rg"))
                        && toks.any(|f| {
                            f == "--line-number"
                                || (f.starts_with('-') && !f.starts_with("--") && f.contains('n'))
                        })
                })
            })
        };

        let starts_pinned_region = |line: &str| {
            starts_read_region(line)
                || starts_grep_cmd(line)
                || line.trim_start().starts_with("ARTIFACT CONTENT (")
                || line.trim_start().starts_with("[CMD_ERR]")
                || line.trim_start().starts_with("[EXPECTED_COMPILE_ERROR]")
        };

        let ends_region = |line: &str| {
            const ENDERS: &[&str] = &[
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                crate::evidence_markers::tag::WRITE_OK,
                crate::evidence_markers::tag::CMD_OK,
                "[CMD_ERR]",
                "[EXPECTED_COMPILE_ERROR]",
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::SEARCH_MEMORY_OK,
                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK,
                crate::evidence_markers::tag::DIFF_PATCH_OK,
                crate::evidence_markers::tag::REPLACE_LINES_OK,
                crate::evidence_markers::tag::RUN_TESTS_OK,
                crate::evidence_markers::tag::COMPILE_OK,
                "[PROPOSITION]",
                "[HALT",
                crate::evidence_markers::tag::CRITIC_VETO,
                "[CRITIC_FACT_OVERRIDE]",
                "[HALT_REJECTED]",
                "[PHYSICAL SESSION EVIDENCE]",
            ];

            let t = line.trim_start();

            ENDERS.iter().any(|m| t.starts_with(m)) && !starts_pinned_region(t)
        };

        enum Seg {
            Pinned(String),
            Plain(String),
        }

        let lines: Vec<&str> = evidence.lines().collect();
        let mut segs: Vec<Seg> = Vec::new();
        let mut i = 0;

        while i < lines.len() {
            if starts_pinned_region(lines[i]) {
                let mut region = String::new();

                while i < lines.len() {
                    let cur = lines[i];

                    if !region.is_empty() && (ends_region(cur) || starts_pinned_region(cur)) {
                        break;
                    }

                    region.push_str(cur);
                    region.push('\n');
                    i += 1;
                }
                let pinned = if region.chars().count() > per_region_cap {
                    let kept: String = region.chars().take(per_region_cap).collect();
                    format!(
                        "{}\n[... READ BODY CAPPED AT {} CHARS IN JUDGE WINDOW ...]",
                        kept, per_region_cap
                    )
                } else {
                    region.trim_end_matches('\n').to_string()
                };
                segs.push(Seg::Pinned(pinned));
            } else {
                segs.push(Seg::Plain(lines[i].to_string()));
                i += 1;
            }
        }

        let plain_total: usize = segs
            .iter()
            .map(|s| match s {
                Seg::Plain(l) => l.len() + 1,
                Seg::Pinned(_) => 0,
            })
            .sum();
        let render = |s: &Seg| match s {
            Seg::Plain(l) => l.clone(),
            Seg::Pinned(r) => r.clone(),
        };
        if plain_total <= head + tail {
            return segs.iter().map(render).collect::<Vec<_>>().join("\n");
        }

        let n = segs.len();
        let mut head_end = 0usize;
        let mut used = 0usize;
        while head_end < n && used < head {
            if let Seg::Plain(l) = &segs[head_end] {
                used += l.len() + 1;
            }
            head_end += 1;
        }
        let mut tail_start = n;
        used = 0;
        while tail_start > head_end && used < tail {
            if let Seg::Plain(l) = &segs[tail_start - 1] {
                used += l.len() + 1;
            }
            tail_start -= 1;
        }

        let mut out: Vec<String> = Vec::new();
        for s in &segs[..head_end] {
            out.push(render(s));
        }
        let middle = &segs[head_end..tail_start];
        if middle.iter().any(|s| matches!(s, Seg::Plain(_))) {
            out.push("[... MIDDLE EVIDENCE COMPRESSED ...]".to_string());
        }
        for s in middle {
            if matches!(s, Seg::Pinned(_)) {
                out.push(render(s));
            }
        }
        for s in &segs[tail_start..] {
            out.push(render(s));
        }
        out.join("\n")
    }

    /// Evidence history as the CRITIC may see it. Prior critic verdicts and
    /// halt rejections are feedback for the STRATEGIST, not evidence for the
    /// critic: keeping them let the critic restate its previous verdict as a
    /// fresh one (observed echo: a veto about "no defect found" issued
    /// against a proposal that DID report a defect).
    pub(crate) fn critic_visible_history(evidence_history: &str) -> String {
        // Strip stale auto-halt rejection hints and veto feedback up to the
        // next recognized evidence marker, preserving glued reads and
        // blank lines / marker-like text inside read content.
        let is_evidence_marker = |t: &str| {
            const MARKERS: &[&str] = &[
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                crate::evidence_markers::tag::READ_FUNCTION_OK,
                crate::evidence_markers::tag::WRITE_OK,
                crate::evidence_markers::tag::WRITE_NOOP,
                "[WRITE_ACCEPTED]",
                crate::evidence_markers::tag::CMD_OK,
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::SEARCH_CHECKED_OK,
                crate::evidence_markers::tag::SEARCH_MEMORY_OK,
                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK,
                crate::evidence_markers::tag::DIFF_PATCH_OK,
                crate::evidence_markers::tag::REPLACE_LINES_OK,
                crate::evidence_markers::tag::RUN_TESTS_OK,
                crate::evidence_markers::tag::COMPILE_OK,
                "[PROPOSITION]",
                "[HALT",
                "[CRITIC_FACT_OVERRIDE]",
                "[PHYSICAL SESSION EVIDENCE]",
                "[MIRROR_DELEGATION_",
                "[VERIFY_READ_PENDING]",
                "[NODE PHASE]",
                "[CITATION PREFLIGHT]",
                "[CONTRACT_FIRST_FORCED]",
                "[RECON_REQUESTED]",
                "[ACTION FAILED]",
                "[DAG LINEAGE",
                "[CONTENT TRUNCATED",
            ];

            MARKERS.iter().any(|m| t.starts_with(m))
        };

        let mut out: Vec<&str> = Vec::new();
        let mut skipping_feedback = false;

        for line in evidence_history.lines() {
            let t = line.trim_start();

            if t.starts_with("[AUTO_HALT_REJECT]") {
                continue;
            }

            if t.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
                || t.starts_with("[HALT_REJECTED")
                || t.starts_with("[HALT_PRE_GATE_HINT]")
                || t.starts_with("[PRIOR_CONFORMANCE_FAILED]")
                || t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                || t.starts_with("[WRITE_TRUNCATION]")
                || t.starts_with("[CONFORMANCE_PROGRESS]")
            {
                skipping_feedback = true;
                continue;
            }

            if skipping_feedback {
                if !is_evidence_marker(t) {
                    continue;
                }

                skipping_feedback = false;
            }

            out.push(line);
        }

        while out.last().is_some_and(|line| line.trim().is_empty()) {
            out.pop();
        }

        out.join("\n")
    }
}
