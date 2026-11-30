use super::extract_required_command;

#[test]
fn commas_inside_a_quoted_argument_do_not_truncate_the_command() {
    let d = r#"Run python3 -c "import math_ops; print(math_ops.divide(10, 0))" using execute_command, patch math_ops.py using patch_function so that dividing by zero returns 0, and re-run the command until it exits successfully with status 0."#;
    assert_eq!(
        extract_required_command(d).as_deref(),
        Some(r#"python3 -c "import math_ops; print(math_ops.divide(10, 0))""#)
    );
}

#[test]
fn unquoted_stoppers_still_apply() {
    let d = "Execute cargo check -p math_utils to verify that the AST patch compiles cleanly with zero errors.";
    assert_eq!(extract_required_command(d).as_deref(), Some("cargo check -p math_utils"));
}

#[test]
fn negated_commands_are_not_extracted() {
    assert!(extract_required_command("Do not run git commands.").is_none());
    assert!(extract_required_command("Never execute `rm -rf /`.").is_none());
    assert!(extract_required_command("Do not run any command: `git status`.").is_none());
}

#[test]
fn negated_clause_does_not_suppress_subsequent_positive_command() {
    let d = "Do not run git commands. Execute cargo check -p math_utils to verify.";
    assert_eq!(extract_required_command(d).as_deref(), Some("cargo check -p math_utils"));
}
