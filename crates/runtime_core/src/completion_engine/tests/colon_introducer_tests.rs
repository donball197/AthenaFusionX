use super::extract_required_command;

#[test]
fn run_colon_introducer_with_quoted_commas_extracts_the_command() {
    let d = r#"Use the execute_command tool to run: python3 -c "import math_ops; print(math_ops.divide(10, 0))", and when it fails with a ZeroDivisionError, use the patch_function tool to modify math_ops.py so that dividing by zero returns 0, then re-run the execute_command until it exits successfully with status 0."#;
    assert_eq!(
        extract_required_command(d).as_deref(),
        Some(r#"python3 -c "import math_ops; print(math_ops.divide(10, 0))""#)
    );
}
