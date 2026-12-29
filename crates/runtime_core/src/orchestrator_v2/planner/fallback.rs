use super::deliverables::extract_write_targets_from_directive;
use super::rewrites::directive_has_audit_intent;
use super::PlannerAgent;
use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
use anyhow::Result;
use std::collections::HashMap;

impl PlannerAgent {
    pub(super) fn create_search_memory_graph(directive: &str) -> TaskGraph {
        let mut nodes = HashMap::new();

        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: directive.to_string(),
                success_criteria: vec!["SEARCH_MEMORY_OK".to_string()],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );

        TaskGraph { nodes }
    }

    /// Detect directives that require deterministic programmatic mathematics.
    ///
    /// Require both:
    ///   1. a mathematical operation/verification verb, and
    ///   2. a mathematical structure/property term.
    ///
    /// This avoids hijacking ordinary analytical prose merely because it
    /// contains words such as "verify" or "compute".
    pub(super) fn is_mathematical_derivation_directive(directive: &str) -> bool {
        let lower = directive.to_lowercase();

        let action = crate::completion_engine::any_word_unnegated(
            lower.as_str(),
            &["compute", "derive", "verify"],
        );

        // "ALL/ANY" is matched textually on purpose.
        let mathematical_structure = crate::completion_engine::any_word_unnegated(
            lower.as_str(),
            &[
                "matrix",
                "table",
                "algebra",
                "commutative",
                "idempotent",
                "duality",
                "equation",
                "equations",
                "ordering",
                "property",
                "properties",
            ],
        ) || lower.contains("mathematical")
            || lower.contains("arithmetic")
            || lower.contains("all/any")
            || lower.contains("all / any");

        // Software vocabulary that should *not* kill a pure algebra request.
        // We only treat a directive as software-oriented when it is primarily
        // about source inspection / repository work, not when it merely
        // mentions "script", "enum", or "write" as the vehicle for the math.
        let software_word = crate::completion_engine::any_word_unnegated(
            lower.as_str(),
            &[
                "struct",
                "trait",
                "crate",
                "module",
                "function",
                "source",
                "implementation",
                "repository",
                "code",
                "workspace",
                "queue",
                "event",
                "task",
                "database",
                "schema",
                "migration",
                "api",
                "endpoint",
                "test",
                "build",
                "compiler",
                "scheduler",
            ],
        );

        let software_path =
            [".rs", ".toml", ".yaml", ".yml", "src/", "crates/", "apps/", "cargo.toml"]
                .iter()
                .any(|term| lower.contains(term));

        let software_phrase = ["lookup table", "hash table", "routing table", "state machine"]
            .iter()
            .any(|term| lower.contains(term));

        let software_artifact = software_word || software_path || software_phrase;

        // Source-review verbs still suppress the fast path.
        let source_review = crate::completion_engine::any_word_unnegated(
            lower.as_str(),
            &["inspect", "inspection", "review", "audit", "examine"],
        );

        // Already-supplied tables must not be re-derived.
        let table_phrase = ["all table", "any table", "truth table", "full 6x6", "6x6 table"]
            .iter()
            .any(|term| lower.contains(term));
        let supply_verb = ["supplied", "provided", "given", "shown", "below"]
            .iter()
            .any(|term| lower.contains(term));
        let supplied_results = table_phrase && supply_verb;

        // Explicit "write a script that verifies the algebra" is still math.
        // Only pure software / source-review directives are excluded.
        // A focused Assessment algebra verification is allowed to inspect
        // the supplied table, even when the directive says "reviewing".
        // Preserve the exclusion for ordinary "review the Assessment" tasks.
        let assessment_algebra_verification = action
            && mathematical_structure
            && lower.contains("assessment")
            && lower.contains("all")
            && lower.contains("any")
            && (lower.contains("commutative")
                || lower.contains("idempotent")
                || lower.contains("duality"))
            && !lower.contains("review the assessment")
            && !software_artifact;

        if assessment_algebra_verification {
            return true;
        }

        action
            && mathematical_structure
            && !software_artifact
            && !source_review
            && !supplied_results
    }

    // The Python program parses the ALL table from the original directive.
    // It does not silently replace that table with the Rust implementation.
    const MATHEMATICAL_VERIFICATION_PY: &'static str = r###"
import sys

states = ["SC", "SP", "RC", "RP", "NP", "NN"]
index = {state: i for i, state in enumerate(states)}

directive = __DIRECTIVE_JSON__
canonical_all = __CANONICAL_JSON__
dual_values = __DUAL_JSON__
dual = dict(zip(states, dual_values))

def parse_supplied_all(text):
    lines = text.splitlines()
    marker = next(
        (i for i, line in enumerate(lines)
         if "ALL table" in line.lower()),
        None,
    )
    if marker is None:
        raise ValueError("Could not find the supplied ALL table.")

    header = None
    for i in range(marker + 1, len(lines)):
        if lines[i].strip().split() == states:
            header = i
            break

    if header is None:
        raise ValueError("Could not find the six-state ALL table header.")

    rows = []
    cursor = header + 1
    while cursor < len(lines) and len(rows) < len(states):
        tokens = lines[cursor].strip().split()
        cursor += 1
        if not tokens:
            continue
        if len(tokens) != 7:
            raise ValueError(
                "Malformed ALL row; expected a row label and six values: "
                + " ".join(tokens)
            )
        if tokens[0] != states[len(rows)]:
            raise ValueError(
                "Unexpected ALL row label: " + tokens[0]
            )
        if any(value not in states for value in tokens[1:]):
            raise ValueError("Unknown state in supplied ALL table.")
        rows.append(tokens[1:])

    if len(rows) != 6:
        raise ValueError("Supplied ALL table does not contain six rows.")
    return rows

def derive_any(all_table):
    return [
        [
            dual[
                all_table[index[dual[a]]][index[dual[b]]]
            ]
            for b in states
        ]
        for a in states
    ]

def properties(all_table):
    any_table = derive_any(all_table)

    all_commutative = all(
        all_table[i][j] == all_table[j][i]
        for i in range(6) for j in range(6)
    )
    all_idempotent = all(
        all_table[i][i] == states[i] for i in range(6)
    )
    rc_absorbing = all(
        all_table[index["RC"]][i] == "RC"
        and all_table[i][index["RC"]] == "RC"
        for i in range(6)
    )

    rank = {"SC": 0, "SP": 1, "NP": 2, "NN": 3}
    non_rejection = ["SC", "SP", "NP", "NN"]
    ordering = all(
        all_table[index[a]][index[b]]
        == min((a, b), key=lambda state: rank[state])
        for a in non_rejection for b in non_rejection
    )

    any_commutative = all(
        any_table[i][j] == any_table[j][i]
        for i in range(6) for j in range(6)
    )
    any_idempotent = all(
        any_table[i][i] == states[i] for i in range(6)
    )
    sc_absorbing = all(
        any_table[index["SC"]][i] == "SC"
        and any_table[i][index["SC"]] == "SC"
        for i in range(6)
    )

    duality_failures = []
    for a in states:
        for b in states:
            lhs = dual[any_table[index[a]][index[b]]]
            rhs = all_table[index[dual[a]]][index[dual[b]]]
            if lhs != rhs:
                duality_failures.append((a, b, lhs, rhs))

    dual_involution = all(dual[dual[state]] == state for state in states)

    return any_table, {
        "ALL_COMMUTATIVE": all_commutative,
        "ALL_IDEMPOTENT": all_idempotent,
        "RC_ABSORBING_ALL": rc_absorbing,
        "ORDER_SC_GT_SP_GT_NP_GT_NN": ordering,
        "ANY_COMMUTATIVE": any_commutative,
        "ANY_IDEMPOTENT": any_idempotent,
        "SC_ABSORBING_ANY": sc_absorbing,
        "DUALITY_ALL_36": len(duality_failures) == 0,
        "DUAL_INVOLUTION": dual_involution,
        "DUALITY_FAILURES": duality_failures,
    }

def print_table(label, table):
    print(label)
    print("    " + " ".join(states))
    for state, row in zip(states, table):
        print(state + "  " + " ".join(row))

def print_properties(label, values):
    print(label)
    for key, value in values.items():
        if key != "DUALITY_FAILURES":
            print(key + " " + str(value))
    if values["DUALITY_FAILURES"]:
        print("DUALITY_FAILURE_DETAILS", values["DUALITY_FAILURES"])

try:
    supplied_all = parse_supplied_all(directive)
except Exception as exc:
    print("VERIFICATION_INPUT_ERROR", str(exc))
    sys.exit(2)

if len(canonical_all) != 6 or any(len(row) != 6 for row in canonical_all):
    print("VERIFICATION_INPUT_ERROR Invalid canonical Rust table dimensions.")
    sys.exit(2)

if set(dual) != set(states) or any(value not in states for value in dual.values()):
    print("VERIFICATION_INPUT_ERROR Invalid canonical dual map.")
    sys.exit(2)

supplied_any, supplied_properties = properties(supplied_all)
canonical_any, canonical_properties = properties(canonical_all)

mismatches = []
for i, a in enumerate(states):
    for j, b in enumerate(states):
        supplied = supplied_all[i][j]
        canonical = canonical_all[i][j]
        if supplied != canonical:
            mismatches.append((a, b, supplied, canonical))

print_table("ALL TABLE", supplied_all)
print_table("ANY TABLE", supplied_any)
print_properties("SUPPLIED TABLE PROPERTIES", supplied_properties)

print_table("CANONICAL RUST ALL TABLE", canonical_all)
print_table("CANONICAL RUST ANY TABLE", canonical_any)
print_properties("CANONICAL RUST PROPERTIES", canonical_properties)

print("SUPPLIED_RUST_ALL_MISMATCHES", len(mismatches))
for row, column, supplied, canonical in mismatches:
    print(
        "TABLE_MISMATCH",
        "row=" + row,
        "column=" + column,
        "supplied=" + supplied,
        "rust=" + canonical,
    )

# A contradiction is a verification result, not an execution failure.
# Exit successfully after all input and algebra checks have completed.
print("VERIFICATION_EXECUTED True")
print("VERIFICATION_COMPLETE True")
"###;

    pub(super) fn create_mathematical_verification_graph(directive: &str) -> TaskGraph {
        use nexus_evidence_requirements::Assessment;

        let canonical_all: Vec<Vec<String>> = Assessment::STATES
            .iter()
            .map(|a| Assessment::STATES.iter().map(|b| format!("{:?}", a.all(*b))).collect())
            .collect();
        let dual_states: Vec<String> =
            Assessment::STATES.iter().map(|state| format!("{:?}", state.dual())).collect();

        let directive_json =
            serde_json::to_string(directive).expect("directive JSON serialization");
        let canonical_json =
            serde_json::to_string(&canonical_all).expect("canonical table JSON serialization");
        let dual_json = serde_json::to_string(&dual_states).expect("dual map JSON serialization");

        let python = Self::MATHEMATICAL_VERIFICATION_PY
            .replace("__DIRECTIVE_JSON__", &directive_json)
            .replace("__CANONICAL_JSON__", &canonical_json)
            .replace("__DUAL_JSON__", &dual_json);

        let command = format!(
            "python3 - <<'ATHENAFUSIONX_MATH_VERIFY_EOF'\n{}\nATHENAFUSIONX_MATH_VERIFY_EOF",
            python
        );

        let objective = format!(
            "MATHEMATICAL_EXECUTION_VERIFIED: Execute `{}`. Parse and preserve the ALL table supplied in the directive, independently compare all 36 cells against the canonical Rust Assessment::all() table, derive ANY through duality, and calculate every requested algebraic property for both tables. Print complete tables, property results, and every mismatch. A mathematical contradiction is a valid verification finding; do not conceal it or convert it into an execution failure. DIRECTIVE: {}",
            command, directive
        );

        let mut nodes = std::collections::HashMap::new();
        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective,
                success_criteria: vec!["CMD_OK".to_string()],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );

        TaskGraph { nodes }
    }

    pub(super) fn fallback_success_criteria(directive: &str) -> Result<Vec<String>> {
        let lower = directive.to_lowercase();

        // Live host observations require physical command evidence.
        // Keep this aligned with SubgoalCompletionEngine so the DAG planner
        // and Cortex cannot assign contradictory completion contracts.
        if crate::completion_engine::is_host_observation_objective(directive) {
            return Ok(vec!["CMD_OK".to_string()]);
        }

        let read_only = crate::completion_engine::SubgoalCompletionEngine::infer_contract(
            "planner_fallback",
            directive,
        )
        .read_only;

        if !read_only {
            let artifacts = crate::completion_engine::extract_required_artifact_paths(directive);
            if !artifacts.is_empty() {
                let mut criteria: Vec<String> =
                    artifacts.into_iter().map(|a| format!("WRITE_OK:{}", a.path)).collect();
                if let Some(cmd) = crate::completion_engine::extract_required_command(directive) {
                    criteria.push(format!("COMMAND_OK:{}", cmd));
                } else if Self::objective_requires_command(directive) {
                    criteria.push("CMD_OK".to_string());
                }
                return Ok(criteria);
            }
        }

        let audit_report_fallback = directive_has_audit_intent(directive)
            && !extract_write_targets_from_directive(directive).is_empty()
            && crate::completion_engine::extract_required_command(directive).is_none();
        if Self::objective_requires_command(directive) && !audit_report_fallback {
            return Ok(vec!["CMD_OK".to_string()]);
        }

        let trim_tok = |token: &str| -> String {
            token
                .trim_matches(|c: char| {
                    matches!(c, '`' | '"' | '\'' | ',' | ';' | ':' | ')' | '(' | '.')
                })
                .to_string()
        };

        const FILE_EXTS: &[&str] = &[
            "md", "txt", "json", "yaml", "yml", "toml", "csv", "py", "rs", "ts", "tsx", "js",
            "jsx", "sh", "sql", "html", "css", "c", "cpp", "h", "hpp", "go", "java", "rb", "xml",
        ];
        if !read_only {
            for marker in ["write ", "save ", "export ", "create "] {
                if let Some(pos) = lower.find(marker) {
                    let remainder = directive[pos + marker.len()..].trim();
                    if let Some(path) = remainder.split_whitespace().map(trim_tok).find(|token| {
                        !token.starts_with("the")
                            && token.rsplit_once('.').is_some_and(|(stem, ext)| {
                                !stem.is_empty()
                                    && FILE_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e))
                            })
                    }) {
                        return Ok(vec![format!("WRITE_OK:{}", path)]);
                    }
                }
            }
        }

        for marker in ["read ", "inspect "] {
            if let Some(pos) = lower.find(marker) {
                let remainder = directive[pos + marker.len()..].trim();
                if let Some(path) = remainder
                    .split_whitespace()
                    .map(trim_tok)
                    .find(|token| token.contains('/') || token.ends_with(".rs"))
                {
                    return Ok(vec![format!("READ_OK:{}", path)]);
                }
            }
        }

        Err(anyhow::anyhow!(
            "Cannot construct a deterministic fallback success contract for directive."
        ))
    }

    pub(super) fn create_fallback_graph(directive: &str) -> Result<TaskGraph> {
        let mut nodes = HashMap::new();

        let success_criteria = match Self::fallback_success_criteria(directive) {
            Ok(criteria) => criteria,
            Err(error) => {
                tracing::warn!(
                    "Fallback planner cannot construct deterministic success contract: {}",
                    error
                );
                return Err(error);
            }
        };

        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: directive.to_string(),
                success_criteria,
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );

        Ok(TaskGraph { nodes })
    }
}

