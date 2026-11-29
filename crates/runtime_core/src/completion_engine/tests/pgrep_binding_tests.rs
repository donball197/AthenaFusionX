use super::*;
#[test]
fn run_exactly_pgrep_binds() {
    assert_eq!(
        extract_required_command("Run exactly: pgrep -af nexus-ide-backend").as_deref(),
        Some("pgrep -af nexus-ide-backend")
    );
}
