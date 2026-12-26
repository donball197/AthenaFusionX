#[cfg(test)]
#[allow(unused_imports)]
use super::is_report_artifact;
use super::{is_ident, is_word_char, strip_lineage, SKIP};

/// One definition line: `(name, is_pub)`. `pub(crate)`/`pub(super)` count as
/// NOT public. Call sites, `use`, and `impl` lines are not definitions.
fn definition_on(t: &str) -> Option<(String, bool)> {
    let mut rest = t;
    let mut is_pub = false;
    if let Some(r) = rest.strip_prefix("pub") {
        if r.starts_with('(') {
            rest = r[r.find(')')? + 1..].trim_start();
        } else if r.starts_with(char::is_whitespace) {
            is_pub = true;
            rest = r.trim_start();
        } else {
            return None;
        }
    }
    loop {
        if let Some(r) = rest.strip_prefix("async ").or_else(|| rest.strip_prefix("unsafe ")) {
            rest = r.trim_start();
        } else if let Some(r) = rest.strip_prefix("const fn ") {
            rest = r.trim_start();
            return definition_name("fn", rest).map(|n| (n, is_pub));
        } else {
            break;
        }
    }
    for kw in ["fn", "struct", "enum", "trait", "type", "const", "static", "mod", "union"] {
        if let Some(r) = rest.strip_prefix(kw) {
            if r.starts_with(char::is_whitespace) {
                let name: String =
                    r.trim_start().chars().take_while(|&c| is_word_char(c)).collect();
                if is_ident(&name) {
                    return Some((name, is_pub));
                }
            }
        }
    }
    if is_pub {
        // public field: `pub name: Type`
        let name: String = rest.chars().take_while(|&c| is_word_char(c)).collect();
        let after = rest[name.len()..].trim_start();
        if is_ident(&name) && after.starts_with(':') && !after.starts_with("::") {
            return Some((name, true));
        }
    }
    None
}

fn definition_name(_kw: &str, rest: &str) -> Option<String> {
    let name: String = rest.chars().take_while(|&c| is_word_char(c)).collect();
    if is_ident(&name) {
        Some(name)
    } else {
        None
    }
}

fn public_definitions(corpus: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for line in corpus.lines() {
        let t = strip_line_number_prefix(line.trim_start()).trim_start();
        if let Some(rest) = t.strip_prefix("pub use ") {
            let body = rest.trim().trim_end_matches(';');
            let items: Vec<&str> = match (body.find('{'), body.rfind('}')) {
                (Some(a), Some(b)) if b > a => body[a + 1..b].split(',').collect(),
                _ => vec![body],
            };
            for it in items {
                let it = it.trim();
                let name = it.rsplit(" as ").next().unwrap_or(it);
                let name = name.rsplit("::").next().unwrap_or(name).trim();
                if is_ident(name) {
                    out.insert(name.to_string());
                }
            }
            continue;
        }
        if let Some((name, true)) = definition_on(t) {
            out.insert(name);
        }
    }
    out
}

/// Splits backticked identifiers in a report into `(grounded, ungrounded)`.
/// A name is grounded only if `corpus` holds a PUBLIC definition of it
/// (`pub fn|struct|enum|trait|type|const|static|mod NAME`, `pub NAME:` field, or
/// a `pub use ... NAME` re-export). Call sites, imports, `impl` headers and
/// `pub(crate)`/private items do not count. Stricter than `unverified_symbols`;
/// use it only when the mission asks for public items.
/// Returns true for tokens that should NOT be treated as claimable
/// public definitions. Audit reports legitimately name standard library
/// types, standard methods, string-literal statuses, FFI/WASM conventions,
/// and canonical entry points -- none of which are `pub fn` / `pub struct`
/// items in the project source. Requiring a project-level `pub` definition
/// for each of them makes the grounding gate unsatisfiable for a
/// comprehensive audit report.
pub(crate) fn is_grounding_skip_token(name: &str) -> bool {
    matches!(
        name,
        // Std types and traits.
        "String" | "Result" | "Option" | "Vec" | "HashMap" | "HashSet"
            | "Arc" | "Mutex" | "RwLock" | "Handle" | "JoinHandle"
            | "Drop" | "Iterator" | "Clone" | "Debug" | "Default"
            | "Send" | "Sync" | "Any" | "Box" | "Duration" | "Instant"
            | "Add" | "Sub" | "Mul" | "Div" | "Copy" | "Eq" | "PartialEq"
            | "Ord" | "PartialOrd" | "Display" | "From" | "Into"
            | "TryFrom" | "TryInto" | "checked_add" | "saturating_add"
            | "wrapping_add" | "overflowing_add" | "int" | "float" | "str"
            | "bool" | "None" | "number" | "string" | "bigint" | "boolean"
            | "void" | "never" | "unknown" | "any" | "i8" | "i16" | "i32"
            | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" | "f32" | "f64"
        // Std methods and combinators.
            | "unwrap" | "expect" | "clone" | "to_string" | "from_str" | "parse"
            | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default"
            | "ok_or" | "ok_or_else" | "and_then" | "or_else" | "map_err"
            | "position" | "rposition" | "find_map" | "filter_map"
            | "flat_map" | "flatten" | "enumerate"
            | "iter_mut" | "into_iter" | "is_empty"
            | "starts_with" | "ends_with" | "trim_start" | "trim_end"
            | "to_owned" | "as_ref" | "as_mut" | "as_deref"
            | "or_insert" | "or_insert_with" | "or_default"
            | "spawn" | "spawn_blocking" | "try_current" | "exit" | "drop"
            | "abort" | "panic" | "flush" | "read" | "write"
        // Entry points, FFI, libc, WASM conventions.
            | "main" | "_start" | "start_server" | "init"
            | "flock" | "setuid" | "setgid" | "getuid" | "getgid"
        // Status literal vocabulary and evidence markers.
            | "Active" | "Aborted" | "Completed" | "Pending" | "Failed" | "Running"
            | "FRACTURE" | "PERSISTENCE" | "INCOMPLETE" | "COMPLETE"
            | "READ_OK" | "WRITE_OK" | "CMD_OK" | "CMD_FAILED"
            | "SEARCH_CODE_OK" | "SEARCH_CHECKED_OK" | "SEARCH_MEMORY_OK"
            | "READ_CHUNK_OK" | "READ_FUNCTION_OK" | "PATCH_FUNCTION_OK"
            | "PATCH_IDEMPOTENT_OK" | "DIFF_PATCH_OK" | "REPLACE_LINES_OK"
            | "WRITE_NOOP" | "WRITE_ACCEPTED" | "WRITE_CONFORMANCE_FAILED"
            | "WRITE_TRUNCATION" | "WRITE_TRUNCATION_TERMINAL"
            | "CRITIC_VETO" | "CRITIC_BYPASS" | "HALT_PRE_GATE"
            | "HALT_REJECTED" | "HALT_REJECTED_REPORT" | "PARSE_FAULT"
            | "FACT_OVERRIDE" | "PROTECTED_PATH_GATE"
            | "HALT" | "DAG_LINEAGE_OK" | "ANALYSIS_OK" | "NO_DEFECT" | "TIMEOUT"
        // Standard CLI inspection tools legitimately cited in audit reports.
            | "find" | "grep" | "rg" | "git" | "cargo" | "ls"
            | "cat" | "sed" | "nl" | "wc" | "head" | "tail"
        // Report section labels.
            | "Scope" | "Summary" | "Evidence" | "Conclusion"
    ) || name.starts_with('_')
}

pub fn check_pub_claims(report: &str, corpus: &str) -> (Vec<String>, Vec<String>) {
    let public = public_definitions(corpus);
    let (mut ok, mut bad): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for span in report.split('`').skip(1).step_by(2) {
        let span = span.trim().trim_end_matches("()");
        let claimed = match claimed_name(span) {
            Some(n) => n,
            None => continue,
        };
        let name = claimed.as_str();
        if SKIP.contains(&name) || is_grounding_skip_token(name) {
            continue;
        }
        let bucket = if public.contains(name) { &mut ok } else { &mut bad };
        if !bucket.iter().any(|b| b == name) {
            bucket.push(name.to_string());
        }
    }
    (ok, bad)
}

fn all_definitions(corpus: &str) -> std::collections::HashSet<String> {
    let mut out = public_definitions(corpus);
    for line in corpus.lines() {
        let t = strip_line_number_prefix(line.trim_start()).trim_start();
        if let Some((name, _)) = definition_on(t) {
            out.insert(name);
        }
    }
    out
}

pub fn check_pub_claims_for_objective(
    report: &str,
    corpus: &str,
    objective: &str,
) -> (Vec<String>, Vec<String>) {
    let ol = objective.to_ascii_lowercase();
    let allow_non_pub = ol.contains("#[test]")
        || ol.contains("test")
        || ol.contains("caller")
        || ol.contains("calls it")
        || ol.contains("private");
    if !allow_non_pub {
        return check_pub_claims(report, corpus);
    }
    let public = public_definitions(corpus);
    let defined = all_definitions(corpus);
    let (mut ok, mut bad): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for span in report.split('`').skip(1).step_by(2) {
        let raw = span.trim().trim_end_matches("()");
        let explicit_pub = raw.starts_with("pub ");
        let Some(c) = claimed_name(raw) else { continue };
        let name = c.as_str();
        if SKIP.contains(&name) || is_grounding_skip_token(name) {
            continue;
        }
        if public.contains(name) {
            if !ok.iter().any(|x| x == name) {
                ok.push(name.into());
            }
        } else if !explicit_pub && defined.contains(name) {
            continue;
        } else if !bad.iter().any(|x| x == name) {
            bad.push(name.into());
        }
    }
    (ok, bad)
}

/// Backticked public-item claims in `report` that are not verified public in `corpus`.
#[cfg(test)]
fn unverified_pub_claims(report: &str, corpus: &str) -> Vec<String> {
    check_pub_claims(report, corpus).1
}

/// Single-file `search_code` hits: `13:pub struct X {` or context `14-    body`.
fn strip_line_number_prefix(line: &str) -> &str {
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return line;
    }
    match line[digits..].chars().next() {
        Some(':') | Some('-') => &line[digits + 1..],
        _ => line,
    }
}

/// Bare ident (`foo`, `Type::foo`) or keyword-led public claim (`pub fn foo`,
/// `pub async fn foo`, `pub struct Foo`). Paths, `pub use`, `pub(crate)`, prose → None.
fn claimed_name(span: &str) -> Option<String> {
    let bare = span.rsplit("::").next().unwrap_or("");
    if is_ident(bare) {
        return Some(bare.to_string());
    }
    let mut toks = span.split_whitespace();
    if toks.next() != Some("pub") {
        return None;
    }
    let mut t = toks.next()?;
    while t == "async" || t == "unsafe" || (t == "const" && toks.clone().next() == Some("fn")) {
        t = toks.next()?;
    }
    if !["fn", "struct", "enum", "trait", "type", "const", "static", "mod", "union"].contains(&t) {
        return None;
    }
    let name: String = toks.next()?.chars().take_while(|&c| is_word_char(c)).collect();
    if is_ident(&name) {
        Some(name)
    } else {
        None
    }
}

#[cfg(test)]
mod claim_form_tests {
    use super::*;

    const SEARCH: &str = r#"[SEARCH_CODE_OK] Path: crates/runtime_core/src/executor.rs | Query: 'pub '
MATCHES:
11-
12-#[derive(Debug, PartialEq, Clone)]
13:pub enum FsmState {
57:pub fn sanitize(path: &str) -> Result<PathBuf> {
276-impl RoboticExecutor {
277:    pub fn new(api_key: String) -> Self {
289:    pub async fn execute_motor_command(
33:fn canonicalize_or_parent(p: &Path) -> Result<PathBuf> {
40:pub const fn make() -> u8 {
"#;

    #[test]
    fn keyword_led_spans_are_checked_against_single_file_search_hits() {
        let report = "`pub enum FsmState` `pub fn sanitize` `pub async fn execute_motor_command` `pub fn new` `pub const fn make` `pub fn canonicalize_or_parent` `pub fn invented`";
        let (ok, bad) = check_pub_claims(report, SEARCH);
        assert_eq!(ok, vec!["FsmState", "sanitize", "execute_motor_command", "new", "make"]);
        assert_eq!(bad, vec!["canonicalize_or_parent", "invented"]);
    }

    #[test]
    fn restricted_use_and_path_spans_claim_nothing() {
        let (ok, bad) = check_pub_claims(
            "`pub(crate) fn hidden` `pub use a::B;` `src/x.rs` `prose words`",
            SEARCH,
        );
        assert!(ok.is_empty() && bad.is_empty());
    }

    #[test]
    fn line_number_prefix_stripping() {
        assert_eq!(strip_line_number_prefix("13:pub x"), "pub x");
        assert_eq!(strip_line_number_prefix("14-    body"), "    body");
        assert_eq!(strip_line_number_prefix("11-"), "");
        assert_eq!(strip_line_number_prefix("84"), "84");
        assert_eq!(strip_line_number_prefix("--"), "--");
        assert_eq!(strip_line_number_prefix("pub fn z()"), "pub fn z()");
    }
}

/// True when the mission asks for public items (so the strict check applies).
pub fn wants_pub_items(objective: &str) -> bool {
    let o = strip_lineage(objective).to_ascii_lowercase();
    ["pub fn", "pub struct", "pub enum", "pub trait", "public item", "public api"]
        .iter()
        .any(|k| o.contains(k))
}

#[cfg(test)]
mod pub_claim_tests {
    use super::*;

    const EVIDENCE: &str = r#"[READ_OK] crates/runtime_core/src/epistemic_engine.rs
FULL FILE CONTENT:
use crate::json_parser::sanitize_json_escapes;
pub struct CriticResponse {
    pub critique: String,
    pub confidence_modifier: f32,
}
pub struct EpistemicEngine;
impl EpistemicEngine {
    pub async fn safe_api_call(
        client: &Client,
    ) -> Result<String> {
    pub(crate) fn strip_thought_tags(s: &str) -> String {
    pub(crate) fn compress_preserving_reads(evidence: &str) -> String {
        let read_targets =
            crate::completion_engine::extract_all_named_targets(scoped_problem, "READ_OK:");
        if crate::completion_engine::any_word_unnegated(&problem_lower, &["search"]) {
fn canonicalize_or_parent(p: &Path) -> Result<PathBuf> {
pub fn sanitize(path: &str) -> Result<PathBuf> {
pub enum FsmState {
use crate::cortical_loop::CorticalLoop;
use crate::cognition::epistemic_session::EpistemicSession;
impl CorticalLoop {
    pub(crate) fn apply_ast_unaddressable_recovery(
pub use client::ApiClient;
pub use config::{NexusConfig, Other as Renamed};
pub mod agent_protocol;
pub(crate) mod cortical;
"#;

    #[test]
    fn flags_every_bad_name_from_the_live_report() {
        let report = "`CriticResponse` `EpistemicEngine` `safe_api_call` `strip_thought_tags` `compress_preserving_reads` `canonicalize_or_parent` `any_word_unnegated` `extract_all_named_targets` `create_search_memory_graph` `CorticalLoop` `EpistemicSession` `apply_ast_unaddressable_recovery`";
        let mut bad = unverified_pub_claims(report, EVIDENCE);
        bad.sort();
        let mut want = vec![
            "strip_thought_tags",
            "compress_preserving_reads",
            "canonicalize_or_parent",
            "any_word_unnegated",
            "extract_all_named_targets",
            "create_search_memory_graph",
            "CorticalLoop",
            "EpistemicSession",
            "apply_ast_unaddressable_recovery",
        ];
        want.sort();
        assert_eq!(bad, want);
    }

    #[test]
    fn accepts_real_public_items_fields_reexports_and_modules() {
        let report = "`CriticResponse`, `critique`, `confidence_modifier`, `EpistemicEngine::safe_api_call()`, `sanitize`, `FsmState`, `ApiClient`, `NexusConfig`, `Renamed`, `agent_protocol`";
        assert!(unverified_pub_claims(report, EVIDENCE).is_empty());
    }

    #[test]
    fn restricted_modules_do_not_count_as_public() {
        assert_eq!(unverified_pub_claims("`cortical`", EVIDENCE), vec!["cortical"]);
    }

    #[test]
    fn spans_with_spaces_paths_or_fences_are_ignored() {
        let report = "`pub use client::ApiClient;` `src/lib.rs` ```sh\nfind . | wc -l\n```";
        assert!(unverified_pub_claims(report, EVIDENCE).is_empty());
    }

    #[test]
    fn artifact_and_mission_detection() {
        assert!(is_report_artifact("analysis_report.txt"));
        assert!(!is_report_artifact("crates/runtime_core/src/lib.rs"));
        assert!(wants_pub_items("list 3-5 `pub fn` or pub struct names"));
        assert!(!wants_pub_items("summarize the module structure"));
    }

    #[test]
    fn placeholder_report_has_no_grounded_items() {
        let (ok, bad) = check_pub_claims("placeholder\n", EVIDENCE);
        assert!(ok.is_empty() && bad.is_empty());
        let (ok, bad) = check_pub_claims("`sanitize` and `CorticalLoop`", EVIDENCE);
        assert_eq!(ok, vec!["sanitize"]);
        assert_eq!(bad, vec!["CorticalLoop"]);
    }
}

#[cfg(test)]
mod wants_pub_items_dry_run {
    use super::*;

    const NODE4_OBJECTIVE: &str = "Write a comprehensive report named `full_system_audit.md` containing: - Orphaned files and dead code found via cargo warnings. - Exact locations of stubs, placeholders, and technical debt. - Identification of any duplicated logic across crates. - Concrete architectural advice for advancing the system to live, unmonitored production runs.";

    const ROOT_DIRECTIVE: &str = "OBJECTIVE: Perform a full system analysis of the bins/ apps/ and crates/ directories. Audit for orphaned files, stubs, duplicate logic, and production readiness. Step 1: Execute exactly `cargo check --workspace`. Step 2: Search the codebase for \"todo!\" and \"unimplemented!\" macros. Step 3: Read bins/ide_backend/src/main.rs and crates/runtime_core/src/task_manager.rs. Step 4: Write a comprehensive report named `full_system_audit.md`.";

    const NODE3_LINEAGE: &str = "---\n[DEPENDENCY LINEAGE FROM task_3]:\n[DAG NODE COMPLETE] Objective: Read bins/ide_backend/src/main.rs and crates/runtime_core/src/task_manager.rs\nBelief: 0.95\nEvidence:\n- [Supports] [READ_OK] crates/runtime_core/src/task_manager.rs\n[PROPOSITION] crates/runtime_core/src/task_manager.rs -> Defined symbols: pub struct TaskContext\n- [Supports] [HALT] READ_OK criteria are satisfied...\n---\n";

    fn composite_mission() -> String {
        format!(
            "OBJECTIVE: {}\nASSIGNED ROLE: CodeAnalyzer\n\n\
             MANDATORY NODE SUCCESS CRITERIA:\n- WritePathAcquired {{ path: \"full_system_audit.md\" }}\n\n\
             NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced before this node can be considered complete.\n\n\
             ROOT DIRECTIVE CONTEXT:\n{}\n\n\
             LINEAGE CONTEXT:\n{}",
            NODE4_OBJECTIVE, ROOT_DIRECTIVE, NODE3_LINEAGE
        )
    }

    #[test]
    fn components_are_not_pub_item_requests() {
        assert!(
            !wants_pub_items(NODE4_OBJECTIVE),
            "node 4's own objective does NOT ask for public API items"
        );
        assert!(
            !wants_pub_items(ROOT_DIRECTIVE),
            "the root directive does NOT ask for public API items"
        );
        assert!(
            NODE3_LINEAGE.contains("pub struct"),
            "sanity: lineage DOES contain 'pub struct' from upstream evidence"
        );
    }

    #[test]
    fn composite_mission_no_longer_fires_the_gate() {
        let composite = composite_mission();
        assert!(
            !wants_pub_items(&composite),
            "FIX CONFIRMED: composite mission no longer triggers wants_pub_items"
        );
    }

    #[test]
    fn genuine_pub_item_missions_still_fire() {
        assert!(
            wants_pub_items("List the pub fn items in src/lib.rs"),
            "REGRESSION: real pub-fn missions must still trigger the gate"
        );
        assert!(
            wants_pub_items("Enumerate the public API of nexus_runtime_core"),
            "REGRESSION: 'public API' missions must still trigger"
        );
        assert!(
            wants_pub_items("Output every pub struct Name in the crate"),
            "REGRESSION: 'pub struct' missions must still trigger"
        );
    }

    #[test]
    fn strip_lineage_is_what_makes_it_work() {
        let composite = composite_mission();
        let stripped_len = strip_lineage(&composite).len();
        assert!(
            stripped_len < composite.len(),
            "strip_lineage must shorten a lineage-bearing mission"
        );
        let stripped = &composite[..stripped_len];
        assert!(
            !stripped.to_ascii_lowercase().contains("pub struct"),
            "after stripping, the string no longer contains 'pub struct'"
        );
    }

    #[test]
    fn strip_lineage_picks_the_earliest_marker() {
        let text =
            "OBJECTIVE: foo\n\nLINEAGE CONTEXT:\n[DEPENDENCY LINEAGE FROM t]:\npub struct Bar";
        let cut = strip_lineage(text);
        assert!(!cut.contains("pub struct"));
        assert!(cut.contains("OBJECTIVE: foo"));
    }
}
