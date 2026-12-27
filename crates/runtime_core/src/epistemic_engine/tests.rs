use super::EpistemicEngine;
use reqwest::Client;

#[tokio::test]
async fn compound_patch_mission_prefers_patch_function_over_verification_command() {
    let directive = r#"Patch `apps/math_utils/src/lib.rs` function `add` so that it returns exactly `a + b`.

You MUST verify the mutation by running `cargo check -p math_utils`."#;

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("compound patch mission should produce a deterministic strategy");

    assert_eq!(
        strategies,
        vec![
            "patch_function:apps/math_utils/src/lib.rs:add".to_string(),
            "read_file:apps/math_utils/src/lib.rs".to_string(),
            "replace_lines:apps/math_utils/src/lib.rs".to_string()
        ]
    );
}

#[tokio::test]
async fn command_only_mission_still_prefers_execute_command() {
    let directive = "Execute cargo check -p math_utils to verify the package.";

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("command-only mission should produce a deterministic strategy");

    assert_eq!(strategies, vec!["execute_command:cargo check -p math_utils".to_string()]);
}

#[tokio::test]
async fn explicit_read_ok_criterion_binds_to_named_file() {
    let directive = r#"OBJECTIVE: Inspect crates/runtime_core/src/cortical_loop.rs
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/cortical_loop.rs

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced before this node can be considered complete."#;

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("READ_OK directive should produce a deterministic strategy");

    assert_eq!(strategies, vec!["read_file:crates/runtime_core/src/cortical_loop.rs".to_string()]);
}

#[tokio::test]
async fn read_function_ok_still_wins_over_read_ok() {
    let directive = r#"OBJECTIVE: Inspect the route function
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/router.rs
READ_FUNCTION_OK:crates/runtime_core/src/router.rs:route"#;

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("compound read directive should produce a deterministic strategy");

    assert_eq!(
        strategies,
        vec!["read_function:crates/runtime_core/src/router.rs:route".to_string()]
    );
}

#[tokio::test]
async fn explicit_search_memory_directive_is_authoritative() {
    let directive = "Use the SearchMemory tool to recall prior memory specifically about host observations involving uptime, filesystem or disk capacity, available memory/RAM, and load average.";

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("explicit SearchMemory directive should produce a deterministic strategy");

    assert_eq!(strategies.len(), 1);
    assert_eq!(strategies[0], format!("search_memory:{}", directive));
}

#[tokio::test]
async fn compound_read_plus_memory_pushes_search_memory_first() {
    let directive = r#"OBJECTIVE: Inspect the compiler-critic failure branch.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/cortical_loop.rs
SEARCH_MEMORY_OK:compiler_critic_prior_lessons

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced."#;

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("compound READ + MEMORY mission should produce strategies");

    assert_eq!(
        strategies[0], "search_memory:compiler_critic_prior_lessons",
        "search_memory must be selected before read_file; got {:?}",
        strategies
    );
    assert!(
        strategies.iter().any(|s| s == "read_file:crates/runtime_core/src/cortical_loop.rs"),
        "read_file must still be present as a fallback"
    );
}

// Source-inspection guard
// The verifier's claim-check depends on BOTH the untruncated halt text
// and the grounding instruction; losing either silently reverts the
// verifier to rubber-stamping.
#[test]
fn verifier_claim_check_needs_full_claims_and_grounded_quotes() {
    let source = include_str!("judge.rs");

    // Both patterns are constructed at runtime from fragments so that
    // `include_str!("epistemic_engine.rs")` does NOT capture them as
    // contiguous strings. If the full pattern appeared in this test
    // body, `source.contains(pattern)` would self-match and both the
    // positive and negative assertions would pass or fail for the
    // wrong reason. Fragmenting the literal prevents that.
    let good_truncation = ["action.chars().take(4", "0_000)"].concat();
    let bad_truncation = ["take(6", "000", ").collect"].concat();
    assert!(
            source.contains(&good_truncation),
            "halt claims must be truncated at 40,000 chars (raised from 6000); a comprehensive audit report exceeds 6000 chars before its findings section even begins"
        );
    assert!(
        !source.contains(&bad_truncation),
        "6000-char halt truncation is the bug this test guards against; it must not reappear"
    );
    assert!(
        source.contains("quote the exact source lines from EVIDENCE"),
        "claim-check must require grounded quotes before the verdict"
    );
    assert!(
        source.contains("eprintln!(\"[VERIFIER] model cascade"),
        "verify model cascade must be logged"
    );
}

#[test]
fn critic_prompt_carries_grounded_claim_check() {
    let source = include_str!("judge.rs");
    assert!(
        source.contains("CRITICAL RULE 6 [CLAIM CHECK]"),
        "critic must verify halt claims against source before approving"
    );
}

#[test]
fn safe_api_call_logs_every_attempt() {
    let source = include_str!("api_client.rs");
    assert!(
        source.contains("[MODEL TRACE] -> attempt model="),
        "each cascade attempt must be logged for serving-model attribution"
    );
}

#[test]
fn number_read_bodies_for_prompt_prefixes_reads_and_chunks() {
    let raw = concat!(
        "[READ_OK] a.rs\nFULL FILE CONTENT:\nuse std;\n\nfn f() {}\n",
        "[PROPOSITION] a.rs\n",
        "[READ_CHUNK_OK] File: b.rs | Lines 10-11 of 20\n",
        "CONTENT:\nlet x = 1;\nlet y = 2;\n"
    );
    let numbered = EpistemicEngine::number_read_bodies_for_prompt(raw);
    assert!(numbered.contains("L1: use std;\nL2: \nL3: fn f() {}"));
    assert!(numbered.contains("L10: let x = 1;\nL11: let y = 2;"));
    assert!(numbered.contains("[PROPOSITION] a.rs"));
    assert_eq!(EpistemicEngine::number_read_bodies_for_prompt(&numbered), numbered);
}

#[test]
fn compress_preserving_reads_keeps_whole_file_content() {
    let body: String =
        (0..200).map(|i| format!("fn line_{}() {{}}", i)).collect::<Vec<_>>().join("\n");
    let read = format!("[READ_OK] x.rs\nFULL FILE CONTENT:\n{}\n", body);
    let noise: String = (0..120).map(|i| format!("noise {}", i)).collect::<Vec<_>>().join("\n");
    let evidence =
        format!("line_a\nline_b\n{}\n[PROPOSITION] end-of-read\n{}\ntail_marker", read, noise);

    let out = EpistemicEngine::compress_preserving_reads(&evidence, 64, 64);
    assert!(out.contains("FULL FILE CONTENT:"), "read record must survive");
    assert!(out.contains("fn line_199() {}"), "end of the file body must survive");
    assert!(out.contains("line_a"), "head must survive");
    assert!(out.contains("tail_marker"), "tail must survive");
    assert!(out.contains("[... MIDDLE EVIDENCE COMPRESSED ...]"), "elision must be marked");
    assert!(!out.contains("noise 100"), "middle non-read noise must be elided");
}

#[test]
fn compress_preserving_reads_keeps_short_evidence_verbatim() {
    let evidence = "[READ_OK] x.rs\nFULL FILE CONTENT:\nfn main() {}";
    let out = EpistemicEngine::compress_preserving_reads(evidence, 64, 64);
    assert_eq!(out, evidence);
}

#[test]
fn compress_preserving_reads_caps_oversized_reads_visibly() {
    let body: String =
        (0..2000).map(|i| format!("fn line_{}() {{}}", i)).collect::<Vec<_>>().join("\n");
    let read = format!("[READ_OK] big.rs\nFULL FILE CONTENT:\n{}\n", body);
    let out = EpistemicEngine::compress_preserving_reads(&read, 64, 64);
    assert!(
        out.contains("[... READ BODY CAPPED AT 30000 CHARS IN JUDGE WINDOW ...]"),
        "oversized reads must be capped with a visible marker"
    );
    assert!(out.contains("fn line_0() {}"), "the head of the read must survive");
}

#[test]
fn bracketed_source_lines_do_not_end_a_pinned_read() {
    let read =
        "[READ_OK] s.rs\nFULL FILE CONTENT:\n[ERROR] marker-shaped source line\nfn after() {}\n";
    let out = EpistemicEngine::compress_preserving_reads(read, 8, 8);
    assert!(
        out.contains("fn after() {}"),
        "unknown bracketed lines must not terminate the pinned read"
    );
}

#[test]
fn critic_visible_history_preserves_glued_read_blank_lines_and_marker_text() {
    let ev = concat!(
        "[CRITIC_VETO] Missing reads.\n",
        "[MIRROR_DELEGATION_CONSUMED] audit.md\n",
        "[READ_OK] anti_loop.rs\n",
        "FULL FILE CONTENT:\n",
        "\n",
        "pub fn keep_me() {}\n",
        "[CMD_OK] this_is_source_text_not_a_command_marker\n",
        "\n",
        "[PROPOSITION] anti_loop.rs -> inspected\n",
        "[CMD_OK] Command: grep -n foo bar.rs\n",
        "Status: exit status: 0\n",
        "STDOUT:\n",
        "42: pub fn foo() {}\n",
    );

    let visible = EpistemicEngine::critic_visible_history(ev);

    assert!(!visible.contains("Missing reads."));
    assert!(visible.contains("[READ_OK] anti_loop.rs"));
    assert!(visible.contains("pub fn keep_me() {}"));
    assert!(visible.contains("[CMD_OK] this_is_source_text_not_a_command_marker"));
    assert!(visible.contains("42: pub fn foo() {}"));

    let veto_gap = concat!(
        "[CRITIC_VETO] Missing reads.\n",
        "This is explanatory critic feedback.\n",
        "More feedback that must not reach the critic.\n",
        "[READ_OK] required.rs\n",
        "FULL FILE CONTENT:\n",
        "pub fn required() {}\n",
    );

    let filtered = EpistemicEngine::critic_visible_history(veto_gap);

    assert!(!filtered.contains("This is explanatory critic feedback."));
    assert!(!filtered.contains("More feedback that must not reach the critic."));
    assert!(filtered.contains("[READ_OK] required.rs"));
    assert!(filtered.contains("pub fn required() {}"));
}

#[test]
fn compress_preserving_reads_pins_compound_grep_cmd_ok() {
    let cmd = concat!(
        "[CMD_OK] Command: cd /root/AthenaFusionX && grep -rn foo crates | head -n 5\n",
        "Status: exit status: 0\n",
        "STDOUT:\n",
        "crates/a.rs:17: pub fn foo() {}\n",
        "[READ_OK] other.rs\n",
        "FULL FILE CONTENT:\n",
        "fn other() {}\n",
    );

    let noise = (0..120).map(|i| format!("noise {}", i)).collect::<Vec<_>>().join("\n");

    let big = format!("head\n{cmd}{noise}\ntail");
    let windowed = EpistemicEngine::compress_preserving_reads(&big, 32, 32);

    assert!(
        windowed.contains("crates/a.rs:17: pub fn foo() {}"),
        "compound grep -rn stdout must stay pinned"
    );
}

#[test]
fn critic_visible_history_drops_echo_chunks_and_keeps_reads() {
    let read = "[READ_OK] x.rs\nFULL FILE CONTENT:\nfn target() {}\n";
    let history = format!(
        "{}\n\n[CRITIC_VETO]\nold verdict text\n\n[HALT_REJECTED]\nold rejection text\n\ntail_line",
        read
    );
    let visible = EpistemicEngine::critic_visible_history(&history);
    assert!(!visible.contains("old verdict text"), "echo veto must be filtered");
    assert!(!visible.contains("old rejection text"), "old halt rejections must be filtered");
    assert!(visible.contains("fn target() {}"), "physically read source must remain visible");
    let windowed = EpistemicEngine::compress_preserving_reads(&visible, 64, 64);
    assert!(windowed.contains("fn target() {}"), "judge window must keep the read whole");
}

#[tokio::test]
async fn compound_read_plus_search_code_pushes_search_first() {
    let directive = r#"OBJECTIVE: Inspect the compiler-critic failure branch.
ASSIGNED ROLE: CodeAnalyzer

MANDATORY NODE SUCCESS CRITERIA:
READ_OK:crates/runtime_core/src/cortical_loop.rs
SEARCH_CODE_OK:compiler_critic

NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced."#;

    let strategies = EpistemicEngine::generate_hypotheses(&Client::new(), "", directive, "", "")
        .await
        .expect("compound READ + SEARCH_CODE mission should produce strategies");

    assert!(
        strategies[0].starts_with("search_code:"),
        "search_code must be selected before read_file; got {:?}",
        strategies
    );
    assert!(
        strategies.iter().any(|s| s == "read_file:crates/runtime_core/src/cortical_loop.rs"),
        "read_file must still be present as a fallback"
    );
}

#[test]
fn critic_json_approval_with_empty_critique_stays_approved() {
    let raw = r#"{"approved":true,"critique":"","confidence_modifier":0.15}"#;
    let (resp, retry) = EpistemicEngine::parse_critic_response_json(raw);
    assert!(!retry);
    assert!(resp.approved);
    assert!((resp.confidence_modifier - 0.15).abs() < 1e-6);
    assert!(!resp.critique.is_empty());
}

#[test]
fn critic_empty_rejection_and_blank_text_still_fail_closed() {
    let rej = r#"{"approved":false,"critique":"","confidence_modifier":-0.1}"#;
    for raw in [rej, "   "] {
        let (resp, retry) = EpistemicEngine::parse_critic_response_json(raw);
        assert!(retry);
        assert!(!resp.approved);
        assert!(resp.confidence_modifier <= -0.30);
        assert!(resp.critique.contains("failing closed"));
    }
}

#[cfg(test)]
mod batched_read_window_tests {
    use super::super::EpistemicEngine;

    #[test]
    fn back_to_back_read_chunks_are_windowed_separately() {
        let mut ev = String::new();
        for i in 0..9 {
            ev.push_str(&format!(
                "[READ_CHUNK_OK] File: x.rs | Lines {}-{} of 900\nCONTENT:\nmarker_{}\n",
                i * 100 + 1,
                (i + 1) * 100,
                i
            ));
            ev.push_str(&"line\n".repeat(8000));
        }
        let out = EpistemicEngine::compress_preserving_reads(&ev, 64, 64);
        for i in 0..9 {
            assert!(out.contains(&format!("marker_{}", i)), "chunk {} was dropped", i);
        }
    }
}

#[cfg(test)]
mod judge_budget_tests {
    use super::super::EpistemicEngine;

    #[test]
    fn larger_budget_keeps_chunk_tails() {
        let mut ev = String::new();
        for i in 0..10 {
            ev.push_str(&format!(
                "[READ_CHUNK_OK] File: x.rs | Lines {}-{} of 4000\nCONTENT:\n",
                i * 400 + 1,
                (i + 1) * 400
            ));
            ev.push_str(&"line\n".repeat(3000));
            ev.push_str(&format!("tail_marker_{}\n", i));
        }
        let small = EpistemicEngine::compress_preserving_reads(&ev, 64, 64);
        let big = EpistemicEngine::compress_preserving_reads_budget(&ev, 64, 64, 200_000);
        assert!(!small.contains("tail_marker_9"), "default budget should cap tails");
        for i in 0..10 {
            assert!(big.contains(&format!("tail_marker_{}", i)), "tail {} lost", i);
        }
    }
}

#[cfg(test)]
mod extract_json_block_tests {
    use super::super::*;

    #[test]
    fn recover_goal_json_from_prose_prefix() {
        let raw = r#"Here is my analysis of the evidence.

The write succeeded and tests passed.

{"goal_satisfied": true, "evidence_confidence": 0.95, "model_review_passed": true, "rationale": "ok"}
"#;
        let v = recover_goal_json(raw).expect("should recover JSON after prose prefix");
        assert_eq!(v["goal_satisfied"], true);
        assert!((v["evidence_confidence"].as_f64().unwrap_or(0.0) - 0.95).abs() < 1e-6);
        assert_eq!(v["model_review_passed"], true);
    }

    #[test]
    fn recover_goal_json_rejects_noise_without_goal_key() {
        let raw = r#"Some prose without structured fields. { "rationale": "only this" }"#;
        assert!(recover_goal_json(raw).is_none());
    }

    #[test]
    fn extract_json_block_handles_whitespace_and_braces_in_strings() {
        let raw = "```json\n{ \"rationale\": \"fn f() { let x = 1; // unmatched } }\", \"goal_satisfied\": true, \"evidence_confidence\": 0.9, \"model_review_passed\": true }\n```";
        let extracted = extract_json_block(raw);
        let v: serde_json::Value = serde_json::from_str(extracted).expect("valid json");
        assert_eq!(v["goal_satisfied"], true);
    }

    #[test]
    fn strip_thought_tags_handles_thought_and_think() {
        let raw = "<think>reasoning {\"bad\": 1}</think>\n{\"goal_satisfied\": true}";
        assert_eq!(EpistemicEngine::strip_thought_tags(raw), "{\"goal_satisfied\": true}");
    }

    #[test]
    fn inline_analysis_skips_write_ok_deliverable_nodes() {
        let write_node =
            concat!("ANALYSIS_OK\nWRITE_OK: audit_report.md\n", "Inspect fn evaluate_contract().");
        assert!(!super::super::is_inline_analysis_hypothesis(write_node));
        let inline_node =
            concat!("ANALYSIS_OK\nAnalyze this snippet:\n", "fn add(a: i32) -> i32 { a + 1 }");
        assert!(super::super::is_inline_analysis_hypothesis(inline_node));
    }
}
