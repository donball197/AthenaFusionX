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
