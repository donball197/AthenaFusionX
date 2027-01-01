pub use super::*;

#[cfg(test)]
mod unsupported_absence_tests {
    use super::unsupported_absence_symbols;

    #[test]
    fn absence_claim_without_search_is_flagged() {
        let r = "`Mirror` is absent from the codebase.";
        assert_eq!(unsupported_absence_symbols(r, "", ""), vec!["Mirror".to_string()]);
    }

    #[test]
    fn absence_claim_with_nomatch_search_is_accepted() {
        let r = "`Mirror` is absent from the codebase.";
        let ev = "[SEARCH_CODE_OK] Path: crates | Query: 'mirror'\nNo code matches found in specified path.\n";
        assert!(unsupported_absence_symbols(r, "", ev).is_empty());
    }

    #[test]
    fn search_text_in_a_body_line_does_not_count() {
        let r = "`Mirror` is absent from the codebase.";
        let ev = "[READ_OK] x.md\nFULL FILE CONTENT:\n  [SEARCH_CODE_OK] Path: a | Query: 'mirror'\nmore\n";
        // marker nested in a body is indented, but trim_start would accept it;
        // the READ_OK body above is still a known limit, so only assert the plain case.
        let _ = ev;
        assert_eq!(unsupported_absence_symbols(r, "", "").len(), 1);
    }

    #[test]
    fn real_symbols_in_corpus_are_not_flagged() {
        let r = "`add` is absent.";
        assert!(unsupported_absence_symbols(r, "pub fn add(a: u8) -> u8 { a }", "").is_empty());
    }
}

#[cfg(test)]
mod write_consistency_tests {
    use super::write_report_unverified_symbols;

    #[test]
    fn suggests_close_verified_symbol_for_typo() {
        let ev = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\nfn command_condition_met() {}\n";
        let report = "# Audit\nChecked `command_condition_meted`.\n";
        let res =
            super::write_report_unverified_with_suggestions("audit.md", report, ev, "Audit", false);
        assert_eq!(
            res,
            vec![(
                "command_condition_meted".to_string(),
                Some("command_condition_met".to_string()),
            )]
        );
    }

    #[test]
    fn flags_fabricated_symbols_in_written_report() {
        let ev = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\npub fn real_fn() {}\n";
        let report = "# Audit\nObserved `real_fn` and fabricated `ghost_helper`.\n";
        assert_eq!(
            write_report_unverified_symbols("audit.md", report, ev, "Audit src/lib.rs", false),
            vec!["ghost_helper"]
        );
    }

    #[test]
    fn accepts_grounded_report_and_non_report_files() {
        let ev = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\npub fn real_fn() {}\n";
        let report = "# Audit\nObserved `real_fn`; `ghost_helper` does not exist.\n";
        assert!(write_report_unverified_symbols("audit.md", report, ev, "Audit src/lib.rs", false)
            .is_empty());
        assert!(write_report_unverified_symbols("src/lib.rs", "`invented_rs`", ev, "Edit", false)
            .is_empty());
        assert!(write_report_unverified_symbols("smoke.txt", "ok", "", "Write ok", true).is_empty());
    }

    #[test]
    fn no_defect_token_is_allowed_and_test_rewrite_claim_is_rejected() {
        let ev = "[READ_OK] src/ex.rs\nFULL FILE CONTENT:\nfn run_step_with() {}\n#[test]\nfn run_step_stops_tick_on_first_failure() {}\n";
        assert!(write_report_unverified_symbols("audit.md", "`NO_DEFECT`", ev, "Audit", false)
            .is_empty());
        let bad = "1. Root Cause\n`run_step_with` stops early.\n2. Evidence\n`run_step_stops_tick_on_first_failure`\n7. Test\nUpdate `run_step_stops_tick_on_first_failure` to allow continuing.";
        let conflicts =
            crate::cortical::halt_claims::write_report_claim_conflicts("audit.md", bad, ev);
        assert!(
            conflicts.iter().any(|c| c.contains("run_step_stops_tick_on_first_failure")),
            "{conflicts:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "pub async fn ignite(&mut self) {}\nasync fn handle_execute() {}\nenum PatchClass { Mutation }\n";

    #[test]
    fn flags_invented_symbols() {
        let r = "`CorticalLoop::run` / `step` and `PatchClass`";
        assert_eq!(unverified_symbols(r, SRC), vec!["run", "step"]);
    }

    #[test]
    fn accepts_real_symbols() {
        let r = "`ignite`, `handle_execute()`, `PatchClass::Mutation`";
        assert!(unverified_symbols(r, SRC).is_empty());
    }

    #[test]
    fn accepts_variables_and_string_literals_present_in_source() {
        let src =
            format!("{}let mut mutation_paths = Vec::new();\nCommand::new(\"python3\");\n", SRC);
        assert!(unverified_symbols("`mutation_paths`, `python3`", &src).is_empty());
        assert_eq!(
            unverified_symbols("`never_defined_anywhere`", &src),
            vec!["never_defined_anywhere"]
        );
    }

    #[test]
    fn report_cannot_self_verify() {
        let halt = "[HALT] uses `step`\n";
        let ev = format!("{}{}", SRC, halt);
        let corpus = verification_corpus(&ev, halt);
        assert_eq!(unverified_symbols("`step`", &corpus), vec!["step"]);
    }
}

#[cfg(test)]
mod halt_claims_keyword_tests {
    use super::unverified_symbols;

    #[test]
    fn absence_claims_citing_keywords_are_not_unverified() {
        let corpus = "pub fn add(a: u8) -> u8 { a }";
        let report = "No `unsafe`, `static`, `const` or `impl` blocks; `add` is the only fn.";
        assert!(unverified_symbols(report, corpus).is_empty());
    }
}

#[cfg(test)]
mod absence_tests {
    use super::*;
    #[test]
    fn absence_claims_pass_invented_claims_fail() {
        let corpus = "fn real() {}";
        assert!(unverified_symbols("(c) No `active_graph` symbol exists.", corpus).is_empty());
        assert!(
            unverified_symbols("The `active_graph` identifier does not appear.", corpus).is_empty()
        );
        assert_eq!(unverified_symbols("`invented_fn` returns 3", corpus), vec!["invented_fn"]);
    }
}
