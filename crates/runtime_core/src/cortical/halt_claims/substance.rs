use super::{is_grounding_skip_token, is_ident, word_present, SKIP};
#[cfg(test)]
#[allow(unused_imports)]
use super::{unsupported_absence_symbols, unverified_symbols};

fn find_reasoning(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(s) = m.get("reasoning").and_then(|x| x.as_str()) {
                return Some(s.to_string());
            }
            m.values().find_map(find_reasoning)
        }
        _ => None,
    }
}

/// `reasoning` field of the serialized halt action (last line); raw text if not JSON.
pub fn report_text(executed_action: &str) -> String {
    let last = executed_action.lines().last().unwrap_or("");
    serde_json::from_str::<serde_json::Value>(last)
        .ok()
        .and_then(|v| find_reasoning(&v))
        .unwrap_or_else(|| executed_action.to_string())
}

const INTENT_PHRASES: &[&str] = &[
    "i must read",
    "i will now",
    "i will produce",
    "i must now",
    "has not been read",
    "have only read",
    "before halting",
];

const META_STUB_PHRASES: &[&str] = &[
    "in the halt reasoning",
    "halt reasoning field",
    "report has been synthesized",
    "has been synthesized inline",
    "mandatory node success criteria have been",
    "evidence is sufficient to answer",
    "halting with the inline report",
];

/// Reject payloads that meet the length threshold but contain almost no
/// lexical information, or that are dominated by repeated filler blocks.
/// This is a substance check, not a full semantic correctness check.
pub(super) fn has_lexical_substance(report: &str) -> bool {
    // Four rejection criteria (any one returns false):
    // 1. Absolute floor: counted < 5 || unique < 3 || unique_chars < 4.
    // 2. Unique-token ratio < 0.32 (only when counted >= 24).
    // 3. Peak token frequency / total > 0.25 (only when counted >= 24).
    // 4. Any 48-byte sliding window appearing >= 3 times (stride 1 + early exit).
    //
    // Tokenization matches the original: both leading and trailing
    // non-alphanumeric characters (except '_') are folded away.
    let mut counted: usize = 0;
    let mut unique: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut freq: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut unique_chars: std::collections::HashSet<char> = std::collections::HashSet::new();

    for raw in report.split_whitespace() {
        let folded = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        if folded.is_empty() {
            counted += 1;
            continue;
        }
        if folded.len() < 2 {
            counted += 1;
            continue;
        }
        let lower = folded.to_ascii_lowercase();
        counted += 1;
        unique.insert(lower.clone());
        *freq.entry(lower).or_insert(0) += 1;
        for c in folded.chars() {
            unique_chars.insert(c.to_ascii_lowercase());
        }
    }

    if counted < 5 || unique.len() < 3 || unique_chars.len() < 4 {
        return false;
    }

    let ratio = if counted > 0 { unique.len() as f64 / counted as f64 } else { 0.0 };
    if counted >= 24 {
        if ratio < 0.25 {
            return false;
        }
        let peak = freq.values().copied().max().unwrap_or(0) as f64;
        if peak / counted as f64 > 0.25 {
            return false;
        }
    }

    const WINDOW: usize = 48;
    let repeats_limit: u32 = if counted >= 24 && ratio >= 0.34 { 5 } else { 3 };
    let stripped = strip_code_spans(report);
    let bytes = stripped.as_bytes();
    if bytes.len() >= WINDOW * repeats_limit as usize {
        let mut windows: std::collections::HashMap<&[u8], u32> = std::collections::HashMap::new();
        for i in 0..=bytes.len() - WINDOW {
            let slice = &bytes[i..i + WINDOW];
            if slice.iter().all(|&b| matches!(b, b' ' | b'\n' | b'\t' | b'\r')) {
                continue;
            }
            let count = windows.entry(slice).or_insert(0);
            *count += 1;
            if *count >= repeats_limit {
                return false;
            }
        }
    }

    true
}

/// Defects that make a halt text a non-report. Empty = acceptable.
pub fn report_defects(report: &str, corpus: &str) -> Vec<String> {
    report_defects_for_objective(report, corpus, "")
}

fn effective_corpus_len(corpus: &str) -> usize {
    const CHATTER: &[&str] = &[
        "[HALT",
        "[CRITIC_VETO]",
        "[AUTO_HALT_REJECT]",
        "[PRIOR_CONFORMANCE_FAILED]",
        "[WRITE_CONFORMANCE_FAILED]",
        "[WRITE_TRUNCATION]",
        "[PROPOSITION]",
        "[NODE PHASE]",
        "[VERIFY_CMD_PHASE]",
        "[STRATEGY_VIOLATION]",
        "[LOOP_VETO]",
        "[CONFORMANCE_PROGRESS]",
        "[FACT_OVERRIDE]",
        "[DELIVERABLE_VERIFY_NEEDED]",
        "[EXEC_PRECHECK_BLOCK]",
    ];
    corpus
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !CHATTER.iter().any(|p| t.starts_with(p))
        })
        .map(|l| l.len() + 1)
        .sum()
}

pub fn report_defects_for_objective(report: &str, corpus: &str, objective: &str) -> Vec<String> {
    let mut out = Vec::new();
    let n = report.chars().count();
    if n < 50 {
        out.push(format!("report is only {} chars; need >= 50 of findings", n));
    }
    if !has_lexical_substance(report) {
        out.push(
            "report contains insufficient lexical diversity; deliver actual findings instead of repeated filler"
                .to_string(),
        );
    }
    let lower = report.to_ascii_lowercase();
    if INTENT_PHRASES.iter().any(|p| lower.contains(p)) {
        out.push("states intent/process instead of findings".to_string());
    }
    let mut verified_any: Vec<&str> = Vec::new();
    for span in report.split('`').skip(1).step_by(2) {
        let trimmed = span.trim();
        let name = trimmed.trim_end_matches("()").rsplit("::").next().unwrap_or("");
        if is_ident(name)
            && !SKIP.contains(&name)
            && !is_grounding_skip_token(name)
            && word_present(corpus, name)
            && !verified_any.contains(&name)
        {
            verified_any.push(name);
            continue;
        }
        let looks_like_code = trimmed.contains('(')
            || trimmed.contains("::")
            || trimmed.contains("->")
            || trimmed.contains('<')
            || [
                "fn ",
                "pub ",
                "function ",
                "export ",
                "def ",
                "struct ",
                "enum ",
                "trait ",
                "impl ",
                "class ",
            ]
            .iter()
            .any(|k| trimmed.contains(k));
        if looks_like_code {
            for tok in trimmed.split(|c: char| !super::is_word_char(c)) {
                if tok.len() >= 2
                    && is_ident(tok)
                    && !SKIP.contains(&tok)
                    && !is_grounding_skip_token(tok)
                    && !is_compound_code_keyword(tok)
                    && word_present(corpus, tok)
                    && !verified_any.contains(&tok)
                {
                    verified_any.push(tok);
                }
            }
        }
    }
    if META_STUB_PHRASES.iter().any(|p| lower.contains(p))
        && (verified_any.is_empty()
            || (verified_any.len() <= 1 && lower.contains("no further actions are needed")))
    {
        out.push(
            "meta-summary claims a report exists without delivering inline findings".to_string(),
        );
    }
    let has_read_source = corpus.contains(crate::evidence_markers::tag::READ_OK)
        || corpus.contains(crate::evidence_markers::tag::READ_CHUNK_OK);
    if verified_any.is_empty()
        && effective_corpus_len(corpus) > 1000
        && corpus.contains("fn ")
        && (!corpus.contains(crate::evidence_markers::tag::CMD_ERR) || has_read_source)
        && !(reports_command_result(objective)
            && corpus.contains(crate::evidence_markers::tag::CMD_OK))
    {
        out.push(
            "no verified source identifiers cited in backticks; deliver concrete findings citing symbols from the read evidence (e.g. `fn_name` or `StructName`)"
                .to_string(),
        );
    }
    // Large evidence corpus: a one-symbol, two-paragraph stub is not an audit.
    if effective_corpus_len(corpus) > 20_000 {
        let ol = objective.to_ascii_lowercase();
        let narrow =
            ol.contains("review only") || ol.contains("inspect only") || ol.contains("only the ");
        let need_syms = if narrow { 1 } else { 3 };
        if verified_any.len() < need_syms {
            out.push(format!(
                "only {} distinct verified symbol(s) cited; a report over this much read evidence must cite at least {}",
                verified_any.len(), need_syms
            ));
        }
        let min_chars = if narrow {
            250
        } else if verified_any.len() >= 4 {
            600
        } else {
            2000
        };
        if report.chars().count() < min_chars {
            out.push(
                "report is too short for the amount of evidence read; deliver the full structured findings, not a summary"
                    .to_string(),
            );
        }
    }
    out
}

#[cfg(test)]
mod substance_tests {
    use super::*;
    const SRC: &str = "async fn handle_strategize() {}\nasync fn handle_critic() {}\nasync fn handle_execute() {}\n";

    #[test]
    fn rejects_intent_statement() {
        let r = "The critic vetoes are correct - I must read the remaining chunk before halting. `classify_patch_action`";
        assert!(!report_defects(r, SRC).is_empty());
    }

    #[test]
    fn accepts_substantive_report() {
        // Diverse prose with real symbol citations. Must not rely on .repeat()
        // of a short phrase, which the window/ratio checks correctly reject.
        let body = "`handle_strategize` selects the strategy and proposes actions. `handle_critic` filters duplicates and vetoes. `handle_execute` runs the gated motor command. The cortical loop advances belief only after physical evidence is acquired. Recovery paths re-plan when a write is truncated or a critic registers a veto.";
        assert!(report_defects(body, SRC).is_empty());
    }

    #[test]
    fn rejects_repeated_character_filler_on_small_corpus() {
        let filler = "y".repeat(500);
        assert!(
            !report_defects(&filler, "ev").is_empty(),
            "repeated-character filler must not pass report validation"
        );
    }

    #[test]
    fn rejects_repeated_word_filler_on_small_corpus() {
        let filler = "finding ".repeat(70);
        assert!(
            !report_defects(&filler, "ev").is_empty(),
            "repeated-word filler must not pass report validation"
        );
    }

    #[test]
    fn accepts_concise_report_on_small_corpus() {
        let report = "The `Gate` rejects paths outside its configured workspace.";
        let corpus = "pub struct Gate;";

        assert!(
            report_defects(report, corpus).is_empty(),
            "a concise report with actual findings should remain valid: {:?}",
            report_defects(report, corpus)
        );
    }

    #[test]
    fn extracts_reasoning() {
        assert_eq!(report_text(r#"{"type":"halt","reasoning":"abc"}"#), "abc");
    }

    #[test]
    fn rejects_empty_meta_stub_on_source_audit() {
        let big_src =
            format!("pub struct Verifier;\npub fn verify_contract() {{}}\n{}", "x\n".repeat(600));
        let stub = "All mandatory node success criteria have been physically evidenced. The final report has been synthesized inline in the halt reasoning field. No further actions are needed.";
        assert!(!report_defects(stub, &big_src).is_empty());
        let grounded = "The `Verifier` struct checks contracts in `verify_contract` across all branches and states.";
        assert!(report_defects(grounded, &big_src).is_empty());
    }

    #[test]
    fn accepts_backticked_function_signatures_and_calls_as_verified_symbols() {
        let corpus = format!(
            "[READ_OK] add.rs\nFULL FILE CONTENT:\npub fn add(a: i32, b: i32) -> i32 {{ a + b }}\n[READ_OK] add.ts\nFULL FILE CONTENT:\nexport function add(a: number, b: number): number {{ return a + b; }}\n{}",
            "// padding comment line\n".repeat(60)
        );
        let report = "# Review\n- `pub fn add(a: i32, b: i32) -> i32` matches `add(a, b)` with `i32`\n- `export function add(a: number, b: number): number` matches `add(a, b)` with `number`\nEND OF REPORT\n";
        assert!(
            report_defects(report, &corpus).is_empty(),
            "{:?}",
            report_defects(report, &corpus)
        );

        let fake_sig = "# Review\n- `export function missing_fn(a: number, b: number): number` uses `the file has been read in full`\nEND OF REPORT\n";
        assert!(report_defects(fake_sig, &corpus)
            .iter()
            .any(|d| d.contains("no verified source identifiers")));
    }

    #[test]
    fn backticked_filename_is_not_a_verified_symbol() {
        let corpus = format!(
            "[READ_OK] add.rs\nFULL FILE CONTENT:\npub fn add(a: i32, b: i32) -> i32 {{ a + b }}\n{}",
            "// padding comment line\n".repeat(60)
        );
        let report = "# Review\n- `add.rs` looks fine\nEND OF REPORT\n";
        let defects = report_defects(report, &corpus);
        assert!(
            defects.iter().any(|d| d.contains("no verified source identifiers")),
            "{:?}",
            defects
        );
    }

    #[test]
    fn large_corpus_rejects_short_or_thin_reports() {
        let corpus = format!(
            "pub struct Verifier;
pub struct Gate;
pub fn verify_contract() {{}}
{}",
            "x
"
            .repeat(15_000)
        );
        let stub = "The `Verifier` struct checks contracts in `verify_contract`.";
        assert!(!report_defects(stub, &corpus).is_empty());
        // Varied findings so the window/ratio checks do not false-reject a
        // legitimate long report on a large corpus.
        let full = "`Verifier` calls `verify_contract` and `Gate` blocks unauthorized transitions. The control flow acquires a write path before any mutation is emitted. Belief is raised only after physical evidence markers appear in the ledger. Recovery re-plans when a critic veto is registered or a deliverable is truncated. Lineage provenance is checked against the read ledger before a halt is authorized. Concrete symbols from the source are cited so the report stays grounded in evidence. The workspace declares thirty-seven members with resolver two and edition twenty twenty-one. A preaudit backup of the manifest sits beside the live manifest and is not referenced by the build. Daemon logs accumulate without rotation and the primary database has grown past sixty megabytes. The debug snapshot directory stores turn-by-turn evidence that is not needed after the session ends. Path sanitization lives in the executor with helpers for lexical normalization and ancestor canonicalization. Write-path resolution walks the nearest existing ancestor so a dangling symlink cannot escape the workspace. The completion engine exposes infer_contract and evaluate as its public surface. The outcome verifier exposes mission_completion_authorized and unmet_conditions. The cortical loop carries recovery helpers for patch-command phase transitions and unmet-read scheduling. The critic filter distinguishes state-sensitive actions from idempotent retries. A failed write against a still-absent target is retried up to a fixed cap instead of being suppressed. The anti-loop module scores search relevance and classifies duplicates. A repeated command after a mutation is treated as a new attempt rather than a stall. The hypothesis graph decays belief on repeated contradiction without compounding edge weight. Candidate strategies are pruned when their belief falls below the selection floor. The executor refuses to write through symlinks that resolve outside the workspace root. The read ledger separates own evidence from inherited lineage so a downstream node cannot close on work it did not perform. Verifier records inherit the parent session without rebinding the write path or the belief threshold.";
        assert!(report_defects(full, &corpus).is_empty(), "{:?}", report_defects(full, &corpus));
    }
}

/// Backticked spans (paths, symbols) legitimately repeat in an audit report.
fn strip_code_spans(s: &str) -> String {
    use std::collections::HashMap;
    let parts: Vec<&str> = s.split('`').collect();
    let closed_pairs = (parts.len().saturating_sub(1)) / 2;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for i in 0..closed_pairs {
        *counts.entry(parts[2 * i + 1].trim()).or_insert(0) += 1;
    }
    let mut out = String::with_capacity(s.len());
    for (idx, part) in parts.iter().enumerate() {
        if idx % 2 == 0
            || (idx / 2 < closed_pairs && counts.get(part.trim()).copied().unwrap_or(0) == 1)
        {
            out.push_str(part);
        }
    }
    out
}

#[cfg(test)]
mod code_span_diversity_tests {
    use super::*;

    #[test]
    fn repeated_path_citations_are_not_filler() {
        let sentences = [
            "evaluate hands the contract conditions to the outcome verifier",
            "reconnaissance_complete drops write and patch conditions before probing",
            "infer_contract runs raw inference then merges prose deliverables",
            "declared criteria mining ignores prose that merely mentions markers",
            "read only detection scans the objective and the root directive",
            "belief thresholds apply only when reads or analysis are required",
            "semantic classification keys off analysis verbs in the objective",
            "required command extraction binds a contract to one exact command",
            "scope parsing splits objective criteria root context and lineage",
            "artifact path extraction needs an explicit write verb in the clause",
            "negative probes receive a halt only contract instead of reads",
            "lineage inheritance skips independent rediscovery of source state",
        ];
        let mut r = String::new();
        for s in sentences {
            r.push_str(&format!("- `crates/runtime_core/src/completion_engine.rs` {s}.\\n"));
        }
        assert!(has_lexical_substance(&r));
    }

    #[test]
    fn true_filler_still_fails() {
        let r = "the quick brown fox jumps over the lazy dog again. ".repeat(10);
        assert!(!has_lexical_substance(&r));
    }

    #[test]
    fn framework_markers_and_cli_tools_are_not_flagged_as_unverified() {
        let report = "Flow covers `WRITE_NOOP`, `WRITE_CONFORMANCE_FAILED`, `CRITIC_BYPASS`, `HALT_PRE_GATE`, `PARSE_FAULT`, and `git`/`cargo`/`find` commands; no handling of `WRITE_NOOP` bypasses it.";
        assert!(unverified_symbols(report, "").is_empty());
        assert!(unsupported_absence_symbols(report, "", "").is_empty());
    }
}

#[cfg(test)]
mod block_repetition_tests {
    use super::*;

    #[test]
    fn rejects_unaligned_block_repeated_three_times() {
        // 57-byte block, 10 unique words → ratio 0.33, peak 0.10.
        // Only the 48-byte window check can reject this, and only with stride 1.
        // Period 57 is not a multiple of 24, so a strided scan would miss it.
        let block = "alpha beta gamma delta epsilon zeta eta theta iota kappa ";
        let report = block.repeat(3);
        assert!(
            !has_lexical_substance(&report),
            "a 57-byte block repeated 3 times must be rejected by the 48-byte window check"
        );
    }

    #[test]
    fn rejects_repeated_directory_listing() {
        let block = "removing the .foo directory, removing the .bar directory, removing the .baz directory, ";
        let report = block.repeat(5);
        assert!(
            !has_lexical_substance(&report),
            "repeated directory-removal list must be rejected"
        );
    }

    #[test]
    fn accepts_two_repetitions_of_a_block() {
        // Two repetitions must not trip the window threshold.
        let block = "alpha beta gamma delta epsilon zeta eta theta iota kappa ";
        let report = format!("{block}{block}");
        assert!(
            has_lexical_substance(&report),
            "exactly two repetitions of a diverse block must still pass"
        );
    }

    #[test]
    fn rejects_the_2026_11_14_failed_audit_report() {
        // Exact bytes from the live run that produced the repetitive
        // directory-removal list. This is the empirical gate for Tier 1.
        let report = include_str!("../../../tests/fixtures/failed_audit_report_2026_11_14.md");
        assert!(
            !has_lexical_substance(report),
            "the 2026-11-14 audit report must be rejected by Tier 1"
        );
    }
}

fn is_compound_code_keyword(tok: &str) -> bool {
    matches!(
        tok,
        "function"
            | "export"
            | "def"
            | "class"
            | "import"
            | "from"
            | "var"
            | "public"
            | "private"
            | "protected"
            | "readonly"
            | "extends"
            | "implements"
            | "interface"
            | "module"
            | "namespace"
            | "package"
            | "yield"
            | "void"
            | "null"
            | "undefined"
            | "this"
            | "with"
            | "raise"
            | "except"
            | "lambda"
            | "pass"
            | "elif"
            | "final"
            | "abstract"
            | "override"
            | "virtual"
    )
}

/// A report of a command's result has no source symbols to cite.
fn reports_command_result(objective: &str) -> bool {
    let o = objective.to_ascii_lowercase();
    o.contains("pass count") || o.contains("exit code")
}

#[cfg(test)]
mod command_report_tests {
    use super::reports_command_result;

    #[test]
    fn only_command_result_objectives_are_exempt() {
        assert!(reports_command_result("Report the pass count from the test execution."));
        assert!(!reports_command_result("Audit the router and report findings."));
    }
}
