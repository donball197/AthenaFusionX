use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VerificationResult {
    Success,
    Retry(String),
    Failure(String),
    Escalate(String),
}

pub struct Verifier;

impl Verifier {
    /// LocalDiagnosis Layer: Cheap, deterministic heuristic matching.
    pub fn diagnose_output(stderr: &str, stdout: &str) -> VerificationResult {
        let combined = format!("{} {}", stderr, stdout).to_lowercase();

        // 1. Transient Faults -> Yields a localized Retry
        if combined.contains("timeout")
            || combined.contains("connection reset")
            || combined.contains("rate limit")
            || combined.contains("503 service unavailable")
            || combined.contains("429 too many requests")
        {
            return VerificationResult::Retry("Transient network/API fault detected.".into());
        }

        // 2. Deterministic Faults -> Immediate Escalation
        if combined.contains("error:")
            || combined.contains("cannot find crate")
            || combined.contains("borrowed value")
            || combined.contains("syntax error")
            || combined.contains("test failed")
            || combined.contains("panicked at")
        {
            return VerificationResult::Escalate(
                "Deterministic compilation/logic fault detected.".into(),
            );
        }

        // 3. Ambiguous Anomaly -> Escalate
        if !stderr.trim().is_empty() {
            return VerificationResult::Escalate("Unknown stderr anomaly detected.".into());
        }

        VerificationResult::Success
    }

    pub async fn evaluate(stdout: &str, stderr: &str, criteria: &[String]) -> VerificationResult {
        let diagnosis = Self::diagnose_output(stderr, stdout);
        if diagnosis != VerificationResult::Success {
            return diagnosis;
        }
        if criteria.is_empty() {
            return VerificationResult::Escalate("Node has no explicit success criteria.".into());
        }

        Self::evaluate_contract_criteria(stdout, criteria)
    }

    /// True only when the current node has a successful command record
    /// matching the required command. Ancestor lineage is never command proof
    /// for the current node.
    pub fn command_ok_for(evidence: &str, command: &str) -> bool {
        if command.trim().is_empty() {
            return false;
        }

        let own = Self::current_node_evidence(evidence);
        crate::cmd_match::command_condition_met(command, &own)
    }

    /// Remove inherited DAG evidence before checking node-local requirements.
    ///
    /// An unterminated lineage envelope intentionally suppresses the remainder
    /// of the evidence: malformed inherited data must not become local proof.
    fn current_node_evidence(evidence: &str) -> String {
        const START: &str = "[DAG LINEAGE INHERITED EVIDENCE";
        const END: &str = "[DAG LINEAGE COMPLETE";

        let mut depth: usize = 0;
        let mut own = Vec::new();

        for line in evidence.lines() {
            let trimmed = line.trim_start();

            if trimmed.starts_with(START) {
                depth += 1;
                continue;
            }

            if trimmed.starts_with(END) && depth > 0 {
                depth -= 1;
                continue;
            }

            if depth == 0 {
                own.push(line);
            }
        }

        own.join("\n")
    }

    /// Deterministic contract verification based on explicit node criteria.
    ///
    /// Explicit success criteria are authoritative. Legacy node-id rules are
    /// retained only for older persisted DAG nodes that have no criteria.
    pub fn verify_contract(
        node_id: &str,
        evidence: &str,
        criteria: &[String],
    ) -> VerificationResult {
        if !criteria.is_empty() {
            return Self::evaluate_contract_criteria(evidence, criteria);
        }
        // Unknown nodes fail closed. A verifier must never silently
        // authorize an unrecognized node.
        VerificationResult::Escalate(format!(
            "No verification contract exists for node '{}'",
            node_id
        ))
    }

    fn evaluate_contract_criteria(evidence: &str, criteria: &[String]) -> VerificationResult {
        if criteria.is_empty() {
            return VerificationResult::Escalate(
                "Cannot verify node: success criteria are empty.".into(),
            );
        }

        let own_evidence = Self::current_node_evidence(evidence);

        for criterion in criteria {
            let criterion = criterion.trim();

            // This legacy criterion is circular: task_manager emits
            // [DAG NODE COMPLETE] after Cortex proposes completion. That
            // wrapper cannot independently verify the node objective.
            let satisfied = if criterion == "NODE_OBJECTIVE_EXECUTED_AND_VERIFIED" {
                false
            } else if let Some(path) = criterion.strip_prefix("READ_OK:") {
                crate::evidence_paths::read_path_satisfied(evidence, path.trim())
            } else if let Some(target) = criterion.strip_prefix("READ_FUNCTION_OK:") {
                let mut parts = target.splitn(2, ':');
                let path = parts.next().unwrap_or("").trim();
                let func = parts.next().unwrap_or("").trim();
                crate::evidence_markers::read_function_marker_satisfies(evidence, path, func)
            } else if let Some(target) = criterion.strip_prefix("SEARCH_CODE_OK:") {
                crate::evidence_markers::search_term_satisfied(evidence, target)
            } else if let Some(target) = criterion.strip_prefix("SEARCH_CHECKED_OK:") {
                crate::evidence_markers::search_checked_satisfied(evidence, target)
            } else if criterion == "ANALYSIS_OK" {
                own_evidence
                    .lines()
                    .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::HALT))
                    && crate::halt_gate::halt_range_gate(&own_evidence).is_none()
            } else if criterion == "CMD_FAIL_OK" {
                expected_failure_evidenced(&own_evidence)
            } else if criterion == "SEARCH_MEMORY_OK" {
                own_evidence.lines().any(|l| {
                    l.trim_start().starts_with(crate::evidence_markers::tag::SEARCH_MEMORY_OK)
                })
            } else if let Some(path) = criterion.strip_prefix("WRITE_OK:") {
                let target = path.trim();
                crate::evidence_markers::write_path_satisfied(&own_evidence, target)
            } else if let Some(cmd) =
                criterion.strip_prefix("CMD_OK:").or_else(|| criterion.strip_prefix("COMMAND_OK:"))
            {
                Self::command_ok_for(evidence, cmd.trim())
            } else if criterion == "CMD_OK" {
                // A bare [CMD_OK] substring is not proof of success. The
                // verifier must require the marker on its own line followed
                // by a zero exit status, matching the emission shape of both
                // the executor's ExecuteCommand branch:
                //     [CMD_OK] Command: <cmd>
                //     Status: exit status: 0
                //
                // Without this binding, literal text "[CMD_OK]" appearing in
                // a file that was read into evidence (via [READ_OK]) would
                // satisfy the criterion without any command having run.
                //
                // The original check required the Status line to be the
                // LITERAL NEXT line after [CMD_OK], which assumes a
                // single-line command. The executor's format string embeds
                // command.trim() verbatim before the Status line, so a
                // multi-line command (e.g. python3 -c with a multi-line
                // script) pushes Status several lines further down.
                // Confirmed root cause (2026-09-26): the ALL/ANY duality
                // mission's verification Python script executed successfully
                // (STDOUT confirmed all checks passed) but was rejected with
                // "Mandatory success criterion not satisfied: CMD_OK" because
                // the line immediately after [CMD_OK] was the script's own
                // first line of source, not "Status: exit status: 0".
                //
                // Fix: scan forward from [CMD_OK] for the Status line,
                // bounded by the next bracketed marker so a Status line
                // belonging to a later, unrelated command block can't be
                // matched instead.
                let own = evidence
                    .rfind("[DAG LINEAGE COMPLETE sha256:")
                    .and_then(|i| evidence[i..].find('\n').map(|j| &evidence[i + j + 1..]))
                    .unwrap_or(evidence);
                let reject_after_ok = match (
                    own.rfind("[HALT_REJECTED"),
                    own.rfind(crate::evidence_markers::tag::CMD_OK),
                ) {
                    (Some(r), Some(o)) if r > o => true,
                    (Some(_), None) => true,
                    _ => false,
                };
                !reject_after_ok && crate::evidence_paths::cmd_ok_binds_command(own)
            } else if criterion == "PATCH_FUNCTION_OK" {
                own_evidence.lines().any(|l| {
                    let t = l.trim_start();
                    t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                        || t.starts_with(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                })
            } else if let Some(func) = criterion.strip_prefix("PATCH_FUNCTION_OK:") {
                let mut parts = func.splitn(2, ':');
                let path_or_name = parts.next().unwrap_or("").trim();
                let maybe_name = parts.next().unwrap_or("").trim();
                if path_or_name.is_empty() {
                    false
                } else if maybe_name.is_empty() {
                    // Single-field form. Bind the function name to a real
                    // [PATCH_FUNCTION_OK] or [PATCH_IDEMPOTENT_OK] record,
                    // so the name appearing in unrelated read text does
                    // not satisfy this criterion.
                    evidence.lines().any(|l| {
                        let t = l.trim_start();
                        let rest =
                            match t.strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
                                Some(r) => r,
                                None => match t
                                    .strip_prefix(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                                {
                                    Some(r) => r,
                                    None => return false,
                                },
                            };
                        rest.contains(path_or_name)
                    })
                } else {
                    // Two-field form (<path>:<fn>). Delegate to the shared
                    // record-scoped matcher, which binds kind + path + fn.
                    crate::evidence_markers::patch_path_satisfied(
                        evidence,
                        "PATCH_FUNCTION_OK",
                        path_or_name,
                        Some(maybe_name),
                    )
                }
            } else if criterion == "DIFF_PATCH_OK" {
                own_evidence.lines().any(|l| {
                    l.trim_start().starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                })
            } else if let Some(path) = criterion.strip_prefix("DIFF_PATCH_OK:") {
                crate::evidence_markers::patch_path_satisfied(evidence, "DIFF_PATCH_OK", path, None)
            } else if criterion == "REPLACE_LINES_OK" {
                own_evidence.lines().any(|l| {
                    l.trim_start().starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                })
            } else if let Some(path) = criterion.strip_prefix("REPLACE_LINES_OK:") {
                crate::evidence_markers::patch_path_satisfied(
                    evidence,
                    "REPLACE_LINES_OK",
                    path,
                    None,
                )
            } else if criterion == "DAG_LINEAGE_OK" {
                crate::outcome_verifier::verify_lineage_provenance(evidence)
            } else {
                return VerificationResult::Escalate(format!(
                    "Unknown success criterion: {}",
                    criterion
                ));
            };

            if !satisfied {
                return VerificationResult::Retry(format!(
                    "Mandatory success criterion not satisfied: {}",
                    criterion
                ));
            }
        }

        VerificationResult::Success
    }
}

#[cfg(test)]
mod tests {
    use super::{VerificationResult, Verifier};

    #[test]
    fn search_memory_ok_requires_physical_evidence() {
        let criteria = vec!["SEARCH_MEMORY_OK".to_string()];

        let success = Verifier::verify_contract(
            "task_1",
            "[SEARCH_MEMORY_OK] Found semantic context: host observations involving uptime, filesystem, available memory, and load average",
            &criteria,
        );
        assert_eq!(success, VerificationResult::Success);

        let empty = Verifier::verify_contract(
            "task_1",
            "[SEARCH_MEMORY_EMPTY] Semantic search completed successfully but returned zero matches",
            &criteria,
        );
        assert!(matches!(empty, VerificationResult::Retry(_)));

        let unrelated =
            Verifier::verify_contract("task_1", "[SEARCH_CODE_OK] host observations", &criteria);
        assert!(matches!(unrelated, VerificationResult::Retry(_)));
    }

    #[test]
    fn checked_criterion_accepts_no_match_but_strict_does_not() {
        let no_match = concat!(
            "[SEARCH_CODE_OK] Path: bins | Query: 'todo!'\n",
            "No code matches found in specified path.\n"
        );

        let checked = vec!["SEARCH_CHECKED_OK:bins:todo!".to_string()];
        assert_eq!(
            Verifier::verify_contract("t", no_match, &checked),
            VerificationResult::Success,
            "checked-search must accept a documented no-match"
        );

        let strict = vec!["SEARCH_CODE_OK:bins:todo!".to_string()];
        assert!(
            matches!(
                Verifier::verify_contract("t", no_match, &strict),
                VerificationResult::Retry(_)
            ),
            "strict search must reject a documented no-match"
        );
    }

    #[test]
    fn checked_criterion_rejects_bare_marker() {
        let criteria = vec!["SEARCH_CHECKED_OK:bins:todo!".to_string()];
        let bare = "[SEARCH_CODE_OK] Path: bins | Query: 'todo!'\n";
        assert!(matches!(
            Verifier::verify_contract("t", bare, &criteria),
            VerificationResult::Retry(_)
        ));
    }

    #[test]
    fn bins_criterion_rejects_crates_only_search() {
        let criteria = vec!["SEARCH_CODE_OK:bins:unimplemented!".to_string()];
        let evidence = "[SEARCH_CODE_OK] Path: crates | Query: 'unimplemented!'\nMATCHES:\nfoo.rs:1: unimplemented!()\n";
        let result = Verifier::verify_contract("t", evidence, &criteria);
        assert!(
            matches!(result, VerificationResult::Retry(_)),
            "a crates-only search must not satisfy a bins-bound criterion; got {:?}",
            result
        );
    }

    #[test]
    fn bins_criterion_accepts_bins_search() {
        let criteria = vec!["SEARCH_CODE_OK:bins:unimplemented!".to_string()];
        let evidence = "[SEARCH_CODE_OK] Path: bins | Query: 'unimplemented!'\nMATCHES:\nmain.rs:1: unimplemented!()\n";
        assert_eq!(
            Verifier::verify_contract("t", evidence, &criteria),
            VerificationResult::Success
        );
    }

    #[test]
    fn crates_and_bins_criteria_require_both_searches() {
        let criteria = vec![
            "SEARCH_CODE_OK:crates:unimplemented!".to_string(),
            "SEARCH_CODE_OK:bins:unimplemented!".to_string(),
        ];
        let only_crates = "[SEARCH_CODE_OK] Path: crates | Query: 'unimplemented!'\nMATCHES:\nlib.rs:1: unimplemented!()\n";
        assert!(
            matches!(
                Verifier::verify_contract("t", only_crates, &criteria),
                VerificationResult::Retry(_)
            ),
            "one crates search must not satisfy both crates and bins criteria"
        );

        let both = concat!(
            "[SEARCH_CODE_OK] Path: crates | Query: 'unimplemented!'\nMATCHES:\nlib.rs:1: unimplemented!()\n",
            "[SEARCH_CODE_OK] Path: bins | Query: 'unimplemented!'\nMATCHES:\nmain.rs:1: unimplemented!()\n",
        );
        assert_eq!(Verifier::verify_contract("t", both, &criteria), VerificationResult::Success);
    }

    #[test]
    fn idempotent_patch_satisfies_node_verifier() {
        let criteria = vec!["PATCH_FUNCTION_OK:calculate_total".to_string()];
        let evidence = "[PATCH_IDEMPOTENT_OK] src/math.rs:calculate_total\nPatchFunction already satisfied; source unchanged.";

        let result = Verifier::verify_contract("task_mutate", evidence, &criteria);
        assert_eq!(result, VerificationResult::Success);
    }

    #[test]
    fn read_function_rejects_marker_and_target_from_different_records() {
        let criteria = vec!["READ_FUNCTION_OK:crates/runtime_core/src/bar.rs:target_b".to_string()];

        let evidence = concat!(
            "[READ_FUNCTION_OK] crates/runtime_core/src/foo.rs:actual_a\n",
            "File: crates/runtime_core/src/foo.rs | Function: actual_a\n",
            "EXACT AST SOURCE:\n",
            "fn actual_a() {}\n",
            "Observed reference to crates/runtime_core/src/bar.rs\n",
            "Discussion mentions target_b\n",
        );

        let result = Verifier::verify_contract("read_function_contract_test", evidence, &criteria);

        assert!(matches!(result, VerificationResult::Retry(_)));
    }

    #[test]
    fn read_function_accepts_exact_marker_record() {
        let criteria = vec!["READ_FUNCTION_OK:crates/runtime_core/src/bar.rs:target_b".to_string()];

        let evidence = concat!(
            "[READ_FUNCTION_OK] crates/runtime_core/src/bar.rs:target_b\n",
            "File: crates/runtime_core/src/bar.rs | Function: target_b\n",
            "EXACT AST SOURCE:\n",
            "fn target_b() {}\n",
        );

        let result = Verifier::verify_contract("read_function_contract_test", evidence, &criteria);

        assert_eq!(result, VerificationResult::Success);
    }

    #[test]
    fn patch_function_ok_verifies_successfully() {
        let criteria = vec!["PATCH_FUNCTION_OK:calculate_total".to_string()];
        let evidence = "[PATCH_FUNCTION_OK] Updated function 'calculate_total' in src/math.rs";

        let result = Verifier::verify_contract("task_mutate", evidence, &criteria);
        assert_eq!(result, VerificationResult::Success);

        let wrong_func_criteria = vec!["PATCH_FUNCTION_OK:calculate_discount".to_string()];
        let failed = Verifier::verify_contract("task_mutate", evidence, &wrong_func_criteria);
        assert!(matches!(failed, VerificationResult::Retry(_)));
    }

    #[test]
    fn diff_patch_ok_verifies_successfully() {
        let criteria = vec!["DIFF_PATCH_OK:src/lib.rs".to_string()];
        let evidence = "[DIFF_PATCH_OK] Applied changes to src/lib.rs";

        let result = Verifier::verify_contract("task_mutate", evidence, &criteria);
        assert_eq!(result, VerificationResult::Success);

        let wrong_path_criteria = vec!["DIFF_PATCH_OK:src/main.rs".to_string()];
        let failed = Verifier::verify_contract("task_mutate", evidence, &wrong_path_criteria);
        assert!(matches!(failed, VerificationResult::Retry(_)));
    }

    #[test]
    fn dag_lineage_ok_verifies_with_content_hash() {
        use sha2::{Digest, Sha256};

        let criteria = vec!["DAG_LINEAGE_OK".to_string()];
        let payload = "[PATCH_FUNCTION_OK] Updated function 'route' in router.rs";
        let digest = format!("{:x}", Sha256::digest(payload.as_bytes()));
        let evidence = format!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{}\n[DAG LINEAGE COMPLETE sha256:{}]",
            digest, payload, digest
        );

        let result = Verifier::verify_contract("task_verify", &evidence, &criteria);
        assert_eq!(result, VerificationResult::Success);

        let tampered = format!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{} modified\n[DAG LINEAGE COMPLETE sha256:{}]",
            digest, payload, digest
        );
        let failed = Verifier::verify_contract("task_verify", &tampered, &criteria);
        assert!(matches!(failed, VerificationResult::Retry(_)));
    }

    #[test]
    fn write_ok_rejects_inherited_ancestor_write() {
        let criteria = vec!["WRITE_OK:out.md".to_string()];
        let evidence = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:deadbeef]\n",
            "[WRITE_OK] out.md\n",
            "[DAG LINEAGE COMPLETE sha256:deadbeef]\n",
            "[READ_OK] src/input.rs\n",
        );

        assert!(matches!(
            Verifier::verify_contract("child", evidence, &criteria),
            VerificationResult::Retry(_)
        ));
    }

    #[test]
    fn write_ok_accepts_child_owned_write_after_inherited_lineage() {
        let criteria = vec!["WRITE_OK:out.md".to_string()];
        let evidence = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:deadbeef]\n",
            "[WRITE_OK] out.md\n",
            "[DAG LINEAGE COMPLETE sha256:deadbeef]\n",
            "[WRITE_OK] out.md\n",
        );

        assert_eq!(
            Verifier::verify_contract("child", evidence, &criteria),
            VerificationResult::Success
        );
    }

    #[test]
    fn write_ok_fails_closed_on_unterminated_inherited_lineage() {
        let criteria = vec!["WRITE_OK:out.md".to_string()];
        let evidence =
            concat!("[DAG LINEAGE INHERITED EVIDENCE sha256:deadbeef]\n", "[WRITE_OK] out.md\n",);

        assert!(matches!(
            Verifier::verify_contract("child", evidence, &criteria),
            VerificationResult::Retry(_)
        ));
    }

    #[test]
    fn command_ok_for_ignores_ancestor_lineage_and_requires_exact_command() {
        let inherited_only = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:deadbeef]\n",
            "[CMD_OK] Command: echo child\nStatus: exit status: 0\n",
            "[DAG LINEAGE COMPLETE sha256:deadbeef]\n",
            "[READ_OK] src/lib.rs\n",
        );

        assert!(!Verifier::command_ok_for(inherited_only, "echo child"));

        let exact = "[CMD_OK] Command: echo child\nStatus: exit status: 0\n";
        assert!(Verifier::command_ok_for(exact, "echo child"));

        let partial = "[CMD_OK] Command: echo child-extra\nStatus: exit status: 0\n";
        assert!(!Verifier::command_ok_for(partial, "echo child"));
    }

    #[test]
    fn command_ok_for_fails_closed_on_unterminated_lineage() {
        let evidence = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:deadbeef]\n",
            "[CMD_OK] Command: echo child\nStatus: exit status: 0\n",
        );

        assert!(!Verifier::command_ok_for(evidence, "echo child"));
    }

    #[test]
    fn legacy_node_completion_marker_cannot_verify_its_own_criterion() {
        let criteria = vec!["NODE_OBJECTIVE_EXECUTED_AND_VERIFIED".to_string()];
        let evidence = "[DAG NODE COMPLETE] Objective: test\nBelief: 1.00\n";

        assert!(matches!(
            Verifier::verify_contract("child", evidence, &criteria),
            VerificationResult::Retry(_)
        ));
    }

    #[test]
    fn cmd_ok_ignores_inherited_lineage_and_resets_on_halt_rejected() {
        let criteria = vec!["CMD_OK".to_string()];
        let inherited_only = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:deadbeef]\n",
            "[CMD_OK] Command: echo ancestor\nStatus: exit status: 0\n",
            "[DAG LINEAGE COMPLETE sha256:deadbeef]\n",
            "[READ_OK] src/lib.rs\n",
        );
        assert!(matches!(
            Verifier::verify_contract("child", inherited_only, &criteria),
            VerificationResult::Retry(_)
        ));

        let rejected_after = concat!(
            "[CMD_OK] Command: echo child\nStatus: exit status: 0\n",
            "[HALT_REJECTED] missing output\n",
        );
        assert!(matches!(
            Verifier::verify_contract("child", rejected_after, &criteria),
            VerificationResult::Retry(_)
        ));
    }

    #[test]
    fn analysis_ok_rejects_unread_line_ranges() {
        let criteria = vec!["ANALYSIS_OK".to_string()];
        let bad = "[READ_CHUNK_OK] File: x.rs | Lines 1-50 of 200\nCONTENT:\nfn a() {}\n[HALT] see lines 120-180.\n";
        assert!(matches!(
            Verifier::verify_contract("audit", bad, &criteria),
            VerificationResult::Retry(_)
        ));
    }

    #[test]
    fn named_cmd_ok_criterion_verifies_exact_command() {
        let criteria = vec!["CMD_OK: git --version".to_string()];
        let ok = "[CMD_OK] Command: git --version\nStatus: exit status: 0\nSTDOUT:\ngit version 2.47.3\n";
        assert_eq!(Verifier::verify_contract("task_1", ok, &criteria), VerificationResult::Success);

        let wrong = "[CMD_OK] Command: ls -la\nStatus: exit status: 0\n";
        assert!(matches!(
            Verifier::verify_contract("task_1", wrong, &criteria),
            VerificationResult::Retry(_)
        ));
    }
}

#[cfg(test)]
mod read_chunk_verifier_tests {
    use super::{VerificationResult, Verifier};

    fn criterion() -> Vec<String> {
        vec!["READ_OK:crates/runtime_core/src/cortical_loop.rs".to_string()]
    }

    #[test]
    fn read_ok_accepts_exact_whole_file_marker() {
        let evidence = "[READ_OK] crates/runtime_core/src/cortical_loop.rs\n";

        assert!(matches!(
            Verifier::verify_contract("read_chunk_contract_test", evidence, &criterion(),),
            VerificationResult::Success
        ));
    }

    #[test]
    fn read_ok_accepts_exact_chunk_marker() {
        let evidence =
            "[READ_CHUNK_OK] File: crates/runtime_core/src/cortical_loop.rs | Lines 1-100 of 500\n";

        assert!(matches!(
            Verifier::verify_contract("read_chunk_contract_test", evidence, &criterion(),),
            VerificationResult::Success
        ));
    }

    #[test]
    fn read_ok_rejects_chunk_for_different_file() {
        let evidence =
            "[READ_CHUNK_OK] File: crates/runtime_core/src/other.rs | Lines 1-100 of 500\n";

        assert!(!matches!(
            Verifier::verify_contract("read_chunk_contract_test", evidence, &criterion(),),
            VerificationResult::Success
        ));
    }

    #[test]
    fn read_ok_rejects_whole_file_marker_for_different_file() {
        let evidence = "[READ_OK] crates/runtime_core/src/other.rs\n";

        assert!(!matches!(
            Verifier::verify_contract("read_chunk_contract_test", evidence, &criterion(),),
            VerificationResult::Success
        ));
    }

    #[test]
    fn read_ok_rejects_marker_and_path_from_different_records() {
        let evidence = concat!(
            "[READ_CHUNK_OK] File: crates/runtime_core/src/other.rs | Lines 1-100 of 500\n",
            "Observed reference to crates/runtime_core/src/cortical_loop.rs\n",
        );

        assert!(!matches!(
            Verifier::verify_contract("read_chunk_contract_test", evidence, &criterion(),),
            VerificationResult::Success
        ));
    }
}

/// True if the node's own evidence holds a command that genuinely ran and
/// failed: nonzero exit other than 126/127 (not executable / not found) with
/// non-empty STDERR. Used for objectives that expect a command to fail.
pub(crate) fn expected_failure_evidenced(own: &str) -> bool {
    let lines: Vec<&str> = own.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        if !t.starts_with("[ACTION FAILED]") {
            continue;
        }
        let Some(pos) = t.find("exit status: ") else { continue };
        let code: String = t[pos + 13..].chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(code) = code.parse::<i32>() else { continue };
        if code == 0 || code == 126 || code == 127 {
            continue;
        }
        let mut seen_stderr = false;
        for nxt in lines.iter().skip(i + 1) {
            let n = nxt.trim();
            if n.starts_with("[ACTION FAILED]") || n.starts_with("[CMD_OK]") {
                break;
            }
            if seen_stderr && !n.is_empty() {
                return true;
            }
            if n == "STDERR:" {
                seen_stderr = true;
            }
        }
    }
    false
}

#[cfg(test)]
mod cmd_fail_tests {
    use super::expected_failure_evidenced as f;
    #[test]
    fn accepts_real_compile_failure() {
        assert!(f("[ACTION FAILED] OS rejected action: Command execution error: Command failed with status: exit status: 1\nSTDOUT:\n\nSTDERR:\nerror[E0308]: mismatched types\n"));
    }
    #[test]
    fn rejects_missing_tool_and_empty_stderr() {
        assert!(!f("[ACTION FAILED] OS rejected action: Command execution error: Command failed with status: exit status: 127\nSTDOUT:\n\nSTDERR:\nbash: kubectl: command not found\n"));
        assert!(!f("[ACTION FAILED] OS rejected action: Command execution error: Command failed with status: exit status: 1\nSTDOUT:\n\nSTDERR:\n\n"));
        assert!(!f("[CMD_OK] Command: rustc x.rs\nStatus: exit status: 0\n"));
    }
}
