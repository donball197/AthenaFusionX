use super::*;

#[test]
fn raw_shell_objective_binds_exact_command() {
    let m = "OBJECTIVE: cd ~/X && sqlite3 -readonly a.db \"SELECT 1;\" > /tmp/b.txt && ./nexus.sh\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\n- CMD_OK\n\nNODE COMPLETION RULE: x\n\nROOT DIRECTIVE CONTEXT:\nr\n\nLINEAGE CONTEXT:\n";
    let c = SubgoalCompletionEngine::infer_contract("t", m);
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::CommandExecutionVerified { command }
                if command.starts_with("cd ~/X && sqlite3")
        )),
        "{:?}",
        c.conditions
    );
    assert!(!c.conditions.contains(&CompletionCondition::CommandMarkerAcquired));
}

#[test]
fn prose_objective_starting_with_find_is_not_a_command() {
    assert!(extract_required_command("Find all usages of foo in src/").is_none());
}

#[test]
fn run_prose_colon_shell_command_binds_exact_command() {
    let m = "Run pytest to verify the newly created unit tests: cd glm-5.3-flash-from-scratch && source .venv/bin/activate && python -m pytest tests/test_vision_unit.py -v";
    let c = SubgoalCompletionEngine::infer_contract("task_3", m);
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::CommandExecutionVerified { command }
                if command == "cd glm-5.3-flash-from-scratch && source .venv/bin/activate && python -m pytest tests/test_vision_unit.py -v"
        )),
        "{:?}",
        c.conditions
    );
    assert!(!c.conditions.contains(&CompletionCondition::CommandMarkerAcquired));
}

#[test]
fn run_pytest_by_executing_colon_strips_prose_prefix() {
    let m = "Run pytest on the newly created test file by executing: cd glm-5.3-flash-from-scratch && source .venv/bin/activate && python -m pytest tests/test_vision_embed_errors.py -q";
    let got = extract_required_command(m);
    assert_eq!(
        got.as_deref(),
        Some("cd glm-5.3-flash-from-scratch && source .venv/bin/activate && python -m pytest tests/test_vision_embed_errors.py -q")
    );
}

#[test]
fn multiline_numbered_run_colon_shell_command_binds_exact_command() {
    let m = "4. After writing the file, run:\n   cd glm-5.3-flash-from-scratch && source .venv/bin/activate && python -m pytest tests/test_vision_unit.py -v\n\nReport success only when tests pass.";
    let c = SubgoalCompletionEngine::infer_contract("task_1", m);
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::CommandExecutionVerified { command }
                if command == "cd glm-5.3-flash-from-scratch && source .venv/bin/activate && python -m pytest tests/test_vision_unit.py -v"
        )),
        "{:?}",
        c.conditions
    );
    assert!(!c.conditions.contains(&CompletionCondition::CommandMarkerAcquired));
}

#[test]
fn verify_with_pytest_binds_exact_command() {
    let raw = "Write tests and verify they pass with pytest -q sub/tests/test_x.py.";
    assert_eq!(extract_required_command(raw).as_deref(), Some("pytest -q sub/tests/test_x.py"));
    let m = "OBJECTIVE: Write tests into sub/tests/test_x.py\n\nMANDATORY NODE SUCCESS CRITERIA:\n- WRITE_OK:sub/tests/test_x.py\n- COMMAND_OK:pytest -q sub/tests/test_x.py";
    let c = SubgoalCompletionEngine::infer_contract("t", m);
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::CommandExecutionVerified { command }
                if command == "pytest -q sub/tests/test_x.py"
        )),
        "{:?}",
        c.conditions
    );
}

#[test]
fn planner_node_mission_rebinds_rustc() {
    let m = "OBJECTIVE: Create tmp/stress/a2/lib.rs. Compile it standalone with rustc --test and run the test binary.\nASSIGNED ROLE: CodeAnalyzer\n\nMANDATORY NODE SUCCESS CRITERIA:\n- CMD_OK: rustc --test -o tmp/stress/a2/tmp/stress/a2/libtest tmp/stress/a2/lib.rs && ./tmp/stress/a2/libtest\n\nNODE COMPLETION RULE: x\n\nROOT DIRECTIVE CONTEXT:\nr\n\nLINEAGE CONTEXT:\n";
    let c = SubgoalCompletionEngine::infer_contract("t", m);
    assert!(
        c.conditions.iter().any(|x| matches!(
            x,
            CompletionCondition::CommandExecutionVerified { command }
                if command == "rustc --test tmp/stress/a2/lib.rs -o /tmp/nexus_rtest && /tmp/nexus_rtest"
        )),
        "{:?}",
        c.conditions
    );
}
