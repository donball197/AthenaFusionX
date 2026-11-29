use super::{CompletionCondition, SubgoalCompletionEngine};
use crate::agent_protocol::AgentAction;

fn typed_patch(contract: &super::SubgoalContract) -> Option<(&str, &str, Option<&str>)> {
    contract.conditions.iter().find_map(|c| match c {
        CompletionCondition::PatchPathAcquired { kind, path, function_name } => {
            Some((kind.as_str(), path.as_str(), function_name.as_deref()))
        }
        _ => None,
    })
}

fn agent(json: serde_json::Value) -> AgentAction {
    serde_json::from_value(json).expect("AgentAction JSON")
}

#[test]
fn diff_patch_criterion_parses_to_typed_variant() {
    let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - DIFF_PATCH_OK:bins/ide_backend\n\n\
                       NODE COMPLETION RULE: x";
    let c = SubgoalCompletionEngine::infer_contract("t", mission);
    assert_eq!(typed_patch(&c), Some(("DIFF_PATCH_OK", "bins/ide_backend", None)));
}

#[test]
fn patch_function_criterion_parses_path_and_fn() {
    let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - PATCH_FUNCTION_OK:crates/foo.rs:foo\n\n\
                       NODE COMPLETION RULE: x";
    let c = SubgoalCompletionEngine::infer_contract("t", mission);
    assert_eq!(typed_patch(&c), Some(("PATCH_FUNCTION_OK", "crates/foo.rs", Some("foo"))));
}

#[test]
fn wrong_kind_evidence_does_not_satisfy_diff_patch_criterion() {
    let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - DIFF_PATCH_OK:bins/ide_backend\n\n\
                       NODE COMPLETION RULE: x";
    let c = SubgoalCompletionEngine::infer_contract("t", mission);
    // [PATCH_FUNCTION_OK] must NOT satisfy a DIFF_PATCH_OK criterion.
    let fn_ev =
        "[PATCH_FUNCTION_OK] bins/ide_backend:init\nUpdated function 'init' in bins/ide_backend\n";
    assert!(!SubgoalCompletionEngine::evaluate(&c, fn_ev, 1.0));
    // Correct kind satisfies.
    let diff_ev = "[DIFF_PATCH_OK] Applied changes to bins/ide_backend\n";
    assert!(SubgoalCompletionEngine::evaluate(&c, diff_ev, 1.0));
}

#[test]
fn advancement_is_kind_exclusive() {
    let mission = "OBJECTIVE: x\nASSIGNED ROLE: CodeModifier\n\n\
                       MANDATORY NODE SUCCESS CRITERIA:\n\
                       - DIFF_PATCH_OK:src/foo.rs\n\n\
                       NODE COMPLETION RULE: x";
    let session = crate::cognition::epistemic_session::EpistemicSession::new(mission);
    // Precondition: contract carries typed DIFF_PATCH_OK condition.
    assert_eq!(typed_patch(&session.contract), Some(("DIFF_PATCH_OK", "src/foo.rs", None)),);

    let diff = agent(serde_json::json!({
        "type": "diff_patch", "path": "src/foo.rs", "search": "a", "replace": "b"
    }));
    let pf = agent(serde_json::json!({
        "type": "patch_function", "path": "src/foo.rs", "function_name": "foo", "new_body": "fn foo() {}"
    }));
    let rl = agent(serde_json::json!({
        "type": "replace_lines", "path": "src/foo.rs", "start_line": 1, "end_line": 1, "replacement": "x"
    }));

    let advance = |a: &AgentAction| {
        crate::cortical::contract_advance::action_advances_unmet_contract_condition(
            a, &session, mission,
        )
    };
    assert!(advance(&diff), "DiffPatch must advance DIFF_PATCH_OK");
    assert!(!advance(&pf), "PatchFunction must NOT advance DIFF_PATCH_OK");
    assert!(!advance(&rl), "ReplaceLines must NOT advance DIFF_PATCH_OK");
}
