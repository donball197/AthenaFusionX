use super::*;

#[test]
fn run_exactly_binds_sqlite_command() {
    let m = "Run exactly: sqlite3 -readonly nexus_daemon.db \"SELECT status, COUNT(*) FROM plan_runs GROUP BY status;\"";
    assert_eq!(
            extract_required_command(m).as_deref(),
            Some("sqlite3 -readonly nexus_daemon.db \"SELECT status, COUNT(*) FROM plan_runs GROUP BY status;\"")
        );
}

#[test]
fn schema_and_count_commands_do_not_collide() {
    let a = extract_required_command("Run exactly: sqlite3 -readonly x.db \".schema plan_runs\"");
    let b = extract_required_command("Run exactly: sqlite3 -readonly x.db \"SELECT 1;\"");
    assert_ne!(a, b);
}
