
#[test]
fn residual_command_marker_does_not_block_recon_for_write_phase() {
    use crate::completion_engine::{
        ArtifactSpec, CompletionCondition, SubgoalCompletionEngine, SubgoalContract,
    };
    let contract = SubgoalContract {
        node_id: "task_1".into(),
        objective: "audit and write verifier_contract_audit.md".into(),
        conditions: vec![
            CompletionCondition::ReadPathAcquired {
                path: "crates/runtime_core/src/orchestrator_v2/verifier.rs".into(),
            },
            CompletionCondition::ReadPathAcquired {
                path: "crates/runtime_core/src/completion_engine.rs".into(),
            },
            CompletionCondition::WritePathAcquired { path: "verifier_contract_audit.md".into() },
            CompletionCondition::CommandMarkerAcquired,
            CompletionCondition::MinBeliefScore(0.75),
        ],
        is_mutation_task: true,
        read_only: false,
        required_artifact_paths: vec![ArtifactSpec {
            path: "verifier_contract_audit.md".into(),
            reason: "output_deliverable".into(),
        }],
    };
    let evidence = concat!(
        "[READ_OK] crates/runtime_core/src/orchestrator_v2/verifier.rs\n",
        "FULL FILE CONTENT:\nfn a() {}\n",
        "[READ_OK] crates/runtime_core/src/completion_engine.rs\n",
        "FULL FILE CONTENT:\nfn b() {}\n",
    );
    assert!(
        SubgoalCompletionEngine::reconnaissance_complete(&contract, evidence, 1.0),
        "recon must complete without CMD_OK when residual CommandMarkerAcquired remains"
    );
}
