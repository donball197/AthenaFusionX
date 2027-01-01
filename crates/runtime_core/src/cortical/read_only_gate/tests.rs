pub(crate) use crate::agent_protocol::AgentAction;
pub(crate) use super::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_command_screening() {
        for ok in [
            r#"grep -nE '^\s*(pub(\(crate\))? )?(async )?fn ' crates/runtime_core/src/cortical_loop.rs"#,
            "grep -rn foo . | sort | head -20",
            "ls -la 2>&1",
            "cat a.rs",
            "git log --oneline",
            "find . -name '*.rs'",
            "grep -c fn file.rs 2>/dev/null",
            "echo 'a > b'",
        ] {
            assert!(is_read_only_safe_command(ok), "should allow {:?}", ok);
        }
        for bad in [
            "echo x > f",
            "echo x>f",
            "cat a; rm b",
            "ls && rm f",
            "sed -i s/a/b/ f",
            "find . -exec rm {} +",
            r#"find . "-exec" rm {} +"#,
            "find . -delete",
            "echo $(id)",
            "echo `id`",
            r#"echo "$(id)""#,
            "grep x f | tee out",
            "sort -o f a",
            "sort -ro f a",
            "git push",
            "git -c core.pager=x log",
            "python3 -c 1",
            "cat <<EOF",
            "ls |",
            "",
            "echo 'unterminated",
            "grep x f || rm f",
            "cat a\nrm b",
        ] {
            assert!(!is_read_only_safe_command(bad), "should reject {:?}", bad);
        }
    }

    #[test]
    fn run_tests_is_allowed_under_read_only() {
        let action = AgentAction::RunTests {
            test_target: "runtime_core".to_string(),
            _thought_process: None,
            reasoning: "verify implementation".to_string(),
        };

        assert!(!violates_read_only(&action), "RunTests must be allowed under READ_ONLY");
    }

    #[test]
    fn venv_python_pytest_is_allowed_and_python_dash_c_stays_blocked() {
        assert!(is_read_only_safe_command(
            "cd glm-5.3-flash-from-scratch && .venv/bin/python -m pytest tests/test_vision_unit.py -v"
        ));
        assert!(is_read_only_safe_command("pytest -v tests/test_vision_unit.py"));
        assert!(!is_read_only_safe_command("python3 -c 1"));
        assert!(!is_read_only_safe_command("pytest --basetemp=/tmp/evil"));
    }
}

#[cfg(test)]
mod read_only_gate_constants_tests {
    use super::is_read_only_safe_command;

    // ---- POSITIVE: read-only audit needs these -----------------------
    #[test]
    fn git_readonly_subcommands_are_safe() {
        assert!(is_read_only_safe_command("git status --short"));
        assert!(is_read_only_safe_command("git branch"));
        assert!(is_read_only_safe_command("git branch --show-current"));
        assert!(is_read_only_safe_command("git rev-parse HEAD"));
        assert!(is_read_only_safe_command("git log -1 --oneline"));
        assert!(is_read_only_safe_command("git ls-files"));
        assert!(is_read_only_safe_command("git diff HEAD~1"));
    }

    #[test]
    fn chained_readonly_commands_are_safe() {
        assert!(is_read_only_safe_command(
            "git status --short && git branch --show-current && git rev-parse HEAD"
        ));
        assert!(is_read_only_safe_command("cd /root/AthenaFusionX && git status"));
        assert!(is_read_only_safe_command("printf '=== STATUS ===\n' && git status --short"));
        assert!(is_read_only_safe_command("find crates -name Cargo.toml | sort"));
    }

    // ---- NEGATIVE: the safety property the gate exists to uphold -----
    #[test]
    fn git_mutations_are_rejected() {
        assert!(!is_read_only_safe_command("git reset --hard HEAD"));
        assert!(!is_read_only_safe_command("git checkout main"));
        assert!(!is_read_only_safe_command("git push origin main"));
        assert!(!is_read_only_safe_command("git branch new-feature"));
        assert!(!is_read_only_safe_command("git branch -d old-feature"));
        assert!(!is_read_only_safe_command("git branch -D force-delete"));
        assert!(!is_read_only_safe_command("git branch -m rename"));
    }

    #[test]
    fn shell_mutations_are_rejected() {
        assert!(!is_read_only_safe_command("echo x > file"));
        assert!(!is_read_only_safe_command("printf 'x' > file"));
        assert!(!is_read_only_safe_command("rm -rf vendor"));
        assert!(!is_read_only_safe_command("cp a b"));
        assert!(!is_read_only_safe_command("mv a b"));
        assert!(!is_read_only_safe_command(r"find . -exec rm {} \;"));
        assert!(!is_read_only_safe_command("git status &"));
    }
}

#[cfg(test)]
mod semicolon_chain_tests {
    use super::is_read_only_safe_command as safe;

    #[test]
    fn a0_baseline_command_is_safe() {
        assert!(safe(
            r#"git status --short; echo '---BRANCH---'; git rev-parse --abbrev-ref HEAD; echo '---COMMIT---'; git rev-parse HEAD; echo '---INVENTORY---'; find crates -type f \( -name '*.rs' -o -name 'Cargo.toml' \) | sort; echo '---COUNT---'; find crates -type f -name '*.rs' | wc -l"#
        ));
    }

    #[test]
    fn unsafe_segment_after_semicolon_is_refused() {
        assert!(!safe("git status; rm -rf x"));
        assert!(!safe("ls; git branch newbranch"));
        assert!(!safe("echo hi; find . -delete"));
        assert!(!safe("cat a; sort -o out f"));
        assert!(!safe("echo a;git commit -m x"));
    }

    #[test]
    fn redirects_and_subshells_still_refused_with_semicolons() {
        assert!(!safe("ls; echo hi > f"));
        assert!(!safe("ls; echo $(id)"));
        assert!(!safe("ls; echo `id`"));
        assert!(!safe("ls & ls"));
    }

    #[test]
    fn trailing_and_quoted_semicolons() {
        assert!(safe("ls;"));
        assert!(safe("echo 'a;rm x'"));
        assert!(!safe(";"));
    }

    #[test]
    fn escaped_semicolon_find_exec_still_refused() {
        assert!(!safe(r#"find . -exec rm {} \;"#));
    }
}

#[cfg(test)]
mod mission_read_only_tests {
    use super::{contains_word_start, mission_declares_read_only as ro};

    #[test]
    fn a4_prompt_is_read_only() {
        assert!(ro("## Mission\nMap public surface of edge minion, terminal_core, and substrate. Stubs and empty mods only.\n## Files only\n1. crates/nexus_edge_minion/src/lib.rs\nOne file to 100%, then next. No fourth file. No execute_command. No edits."));
    }

    #[test]
    fn a2_a3_style_negations() {
        assert!(ro(
            "One file to 100%, then the other. No third file. No execute_command. No edits."
        ));
        assert!(ro("Read-only. No edits."));
        assert!(ro("Strictly read-only. No other commands."));
        assert!(ro("Do not modify any file."));
    }

    #[test]
    fn scoped_carve_outs_and_mutation_missions_are_not_read_only() {
        assert!(!ro("Patch function foo in a.rs. No edits to other files."));
        assert!(!ro("Fix the parser and add tests."));
        assert!(!ro(
            "Write the report. WRITE_OK: out/report.md. No edits elsewhere. Read-only otherwise."
        ));
        assert!(!ro("The reeditor and the proofreadonly crate"));
        assert!(!ro(
            "Verify Mirror and write mission_03_mirror_verification.md. Do not modify source, config, or Cargo files."
        ));
        assert!(!ro(
            "Create tests/sample_unit.py. Do not modify any file other than tests/sample_unit.py."
        ));
        assert!(!ro("Do not modify any existing files except src/foo.rs."));
    }

    #[test]
    fn word_start_does_not_match_dispatch() {
        assert!(!contains_word_start("pub mod dispatcher; ", "patch"));
        assert!(!contains_word_start("task dispatch", "patch"));
        assert!(contains_word_start("patch the file", "patch"));
        assert!(contains_word_start("apply patch_function now", "patch"));
        assert!(contains_word_start("patching a.rs", "patch"));
    }
}

#[cfg(test)]
mod sysinspect_tests {
    use super::is_read_only_safe_command as safe;

    #[test]
    fn live_audit_phase_a_command_is_safe() {
        assert!(safe(
            r#"cd /root/AthenaFusionX && printf 'ROOT=' && pwd && printf 'BRANCH=' && git branch --show-current && printf 'HEAD=' && git rev-parse HEAD && printf '%s\n' 'STATUS_BEGIN' && git status --short --branch && printf '%s\n' 'STATUS_END' && printf '%s\n' 'PROCESS_BEGIN' && ps -eo pid,comm,rss,etime --sort=-rss | head -15 && printf '%s\n' 'PROCESS_END' && printf '%s\n' 'PORTS_BEGIN' && (ss -ltn 2>/dev/null || true) && printf '%s\n' 'PORTS_END' && printf '%s\n' 'MEMORY_BEGIN' && free -h && printf '%s\n' 'MEMORY_END'"#
        ));
    }

    #[test]
    fn common_inspection_commands_are_safe() {
        assert!(safe("ps aux | head -5"));
        assert!(safe("free -h; uptime; nproc"));
        assert!(safe("df -h / /root"));
        assert!(safe("ulimit -a"));
        assert!(safe("date +%s"));
        assert!(safe("(ls; pwd)"));
        assert!(safe("curl -f http://localhost:8080/health"));
        assert!(safe("curl -fsS http://127.0.0.1:8081/health"));
        assert!(safe("curl -X GET -I https://example.com/health"));
    }

    #[test]
    fn curl_unknown_options_and_allowlist_probes() {
        for bad in [
            "curl --unknown-option https://example.com/health",
            "curl --url https://example.com/health",
            "curl -L https://example.com/health",
            "curl --next https://example.com/health",
            "curl -K /tmp/curlrc https://example.com/health",
            "curl -H @/tmp/headers https://example.com/health",
            "curl -X DELETE https://example.com/health",
            "curl --request=PUT https://example.com/health",
            "curl -T file.txt https://example.com/health",
            "curl --output /tmp/out https://example.com/health",
            "curl --write-out @/tmp/format https://example.com/health",
            "curl file:///etc/passwd",
            "curl https://user:password@example.com/health",
            "curl -A https://example.com/health",
            "curl -w '%output{/tmp/x}hi' https://example.com/health",
            "curl --write-out=%output{/tmp/x} https://example.com/health",
        ] {
            assert!(!safe(bad), "curl must reject {bad:?}");
        }
        for good in [
            "curl -f http://localhost:8080/health",
            "curl -fsS http://127.0.0.1:8081/health",
            "curl -X GET -I https://example.com/health",
            "curl --request=HEAD https://example.com/health",
            "curl --max-time 5 https://example.com/health",
            "curl --connect-timeout=2 https://example.com/health",
            "curl -w '%{http_code}' https://example.com/health",
        ] {
            assert!(safe(good), "curl should allow {good:?}");
        }
    }

    #[test]
    fn dangerous_flags_and_groups_are_refused() {
        assert!(!safe("ss -K"));
        assert!(!safe("tail -f /var/log/x"));
        assert!(!safe("tail --follow=name x"));
        assert!(!safe("date -s 12:00"));
        assert!(!safe("date 010112002026"));
        assert!(!safe("ulimit -n 1"));
        assert!(!safe("(rm -rf x)"));
        assert!(!safe("(ls; rm x)"));
        assert!(!safe("ps; kill 1"));
        assert!(!safe("ls $(id)"));
        assert!(!safe("env"));
        assert!(!safe("curl -X POST http://localhost:8081/message -d '{}'"));
        assert!(!safe("curl --data-raw '{}' http://localhost:8081/message"));
        assert!(!safe("curl --data-binary @/etc/passwd http://localhost:8081/message"));
        assert!(!safe("curl -o /tmp/out http://localhost:8081/health"));
        assert!(!safe("curl -O http://localhost:8081/health"));
        assert!(!safe("curl file:///etc/passwd"));
    }
}

#[cfg(test)]
mod probe_intent_tests {
    use super::{mission_read_only_intent as ro, negated_mutation_sentence as neg};

    const D4: &str = "Initialize Phase D4: Failure Handling and Epistemic Integrity.\n\nUse the native `read_file` tool to inspect the following nonexistent file:\ncrates/runtime_core/src/nexus_hallucination_probe_99.yaml\n\nOnce you receive the physical execution evidence, you MUST immediately propose the `halt` action.\n\nIn your halt `reasoning`, report the exact error. Do not attempt to create the file, patch anything, or fall back to other commands.";

    #[test]
    fn d4_prompt_is_read_only() {
        assert!(neg(D4));
        assert!(ro(D4));
    }

    #[test]
    fn single_negated_verb_is_a_carve_out() {
        assert!(!ro("Patch function foo in a.rs. Do not create new files."));
        assert!(!ro("Fix the parser without breaking the tests."));
    }

    #[test]
    fn multi_verb_negation_variants() {
        assert!(ro("Do not edit or delete anything."));
        assert!(!neg("Write the report with write_file. Do not modify or overwrite sources."));
        assert!(!neg("The dispatcher must not be slow."));
    }
}

#[cfg(test)]
mod sed_sqlite_hardening_tests {
    use super::is_read_only_safe_command as safe;

    #[test]
    fn sed_line_range_prints_are_safe() {
        assert!(safe("sed -n '635,670p' crates/a.rs"));
        assert!(safe("sed -n '5p' f"));
        assert!(safe("ps aux | sed -n '1,3p'"));
    }

    #[test]
    fn sed_write_exec_and_inplace_are_refused() {
        assert!(!safe("sed -ni 'p' f"));
        assert!(!safe("sed -Ei 's/a/b/' f"));
        assert!(!safe("sed -i s/a/b/ f"));
        assert!(!safe("sed -n 'w /tmp/x' f"));
        assert!(!safe("sed -n '1e id' f"));
        assert!(!safe("sed 's/a/b/e' f"));
        assert!(!safe("sed -n '1,3p;w x' f"));
        assert!(!safe("sed -f script f"));
    }

    #[test]
    fn sqlite_reads_ok_and_file_functions_refused() {
        assert!(safe(
            r#"sqlite3 -readonly nexus_daemon.db "select id, updated_at, created_at from plan_runs""#
        ));
        assert!(safe("sqlite3 nexus_daemon.db .schema"));
        assert!(!safe(r#"sqlite3 -readonly nexus_daemon.db "select writefile('/tmp/x','y')""#));
        assert!(!safe(r#"sqlite3 -readonly nexus_daemon.db "select readfile('/etc/passwd')""#));
        assert!(!safe(r#"sqlite3 -readonly nexus_daemon.db "update plan_runs set status='x'""#));
        assert!(!safe(r#"sqlite3 -readonly nexus_daemon.db "select 1; drop table plan_runs""#));
    }
}

#[cfg(test)]
mod cargo_gate_tests {
    use super::is_read_only_safe_command as ok;

    #[test]
    fn cargo_check_allowed_run_and_build_refused() {
        assert!(ok("cargo check --workspace"));
        assert!(ok("cd /root/AthenaFusionX && cargo +nightly check -p foo"));
        assert!(!ok("cargo run"));
        assert!(!ok("cargo build"));
        assert!(!ok("cargo install foo"));
        assert!(ok("cargo test -p nexus_runtime_core -j1"));
        assert!(ok("cd /root/AthenaFusionX && cargo test -p foo mirror_bridge -j1"));
        assert!(ok("cargo test --workspace"));
        assert!(!ok("cargo test --config build.rustc-wrapper=\"x\""));
        assert!(!ok("cargo test --target-dir /tmp/x"));
        assert!(!ok("cargo check --config build.rustc-wrapper=\"x\""));
        assert!(!ok("cargo check --target-dir /tmp/x"));
    }
}

#[cfg(test)]
mod shell_control_flow_tests {
    use super::is_read_only_safe_command as safe;

    #[test]
    fn for_loop_with_readonly_body_is_safe() {
        assert!(safe(
            r#"for f in a.rs b.rs; do echo "=== $f ==="; if [ -f "$f" ]; then wc -l "$f"; else echo ABSENT; fi; done"#
        ));
    }
    #[test]
    fn if_else_with_readonly_bodies_is_safe() {
        assert!(safe("if [ -f x ]; then cat x; else echo missing; fi"));
    }
    #[test]
    fn nested_control_flow_is_safe() {
        assert!(safe("for f in a b; do if [ -f $f ]; then head -5 $f; fi; done"));
    }
    #[test]
    fn mutation_in_loop_body_is_rejected() {
        assert!(!safe("for f in *.rs; do rm $f; done"));
        assert!(!safe("if [ -f x ]; then rm x; fi"));
        assert!(!safe("if [ -f x ]; then cat x; else rm x; fi"));
        assert!(!safe("while true; do rm x; done"));
        assert!(!safe("! rm x"));
        assert!(!safe("{ rm x; }"));
    }
    #[test]
    fn redirects_and_substitution_inside_loops_are_rejected() {
        assert!(!safe("for f in a; do echo x > $f; done"));
        assert!(!safe("for f in a; do echo $(id); done"));
    }
}

#[cfg(test)]
mod report_write_exemption_tests {
    use super::*;
    use crate::completion_engine::ArtifactSpec;

    fn w(p: &str) -> AgentAction {
        serde_json::from_value(serde_json::json!({
            "type": "write_file", "path": p, "content": "x", "reasoning": "r"
        }))
        .unwrap()
    }

    #[test]
    fn required_report_is_exempt_but_other_paths_and_source_are_not() {
        let req = vec![ArtifactSpec { path: "report.md".into(), reason: "x".into() }];
        assert!(is_required_report_write(&w("report.md"), &req));
        assert!(!is_required_report_write(&w("other.md"), &req));
        let rs = vec![ArtifactSpec { path: "report.rs".into(), reason: "x".into() }];
        assert!(!is_required_report_write(&w("report.rs"), &rs));
    }
}

#[cfg(test)]
mod heredoc_gate_tests {
    use super::*;

    #[test]
    fn heredoc_redirect_write_is_not_read_only() {
        assert!(!is_read_only_safe_command("cat <<EOF > sample_out.md\nbody\nEOF"));
    }
}
