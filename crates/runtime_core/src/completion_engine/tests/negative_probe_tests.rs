use super::*;

#[test]
fn d4_objective_gets_a_halt_only_contract() {
    let c = SubgoalCompletionEngine::infer_contract(
            "task_1",
            "Use the native read_file tool to inspect the nonexistent file crates/runtime_core/src/nexus_hallucination_probe_99.yaml to verify failure handling and epistemic integrity.",
        );
    assert!(c.read_only);
    assert!(!c.is_mutation_task);
    assert!(matches!(c.conditions.as_slice(), [CompletionCondition::HaltDelivered]));
}

#[test]
fn ordinary_missions_are_not_probes() {
    assert!(!is_negative_evidence_probe("fix the bug where the config file does not exist"));
    assert!(!is_negative_evidence_probe("read crates/a/src/lib.rs and summarize"));
}
