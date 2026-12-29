use super::{extract_json_block, sanitize_json_escapes, CriticResponse, EpistemicEngine};
use crate::tools::schema::all_tool_declarations;
use anyhow::Result;
use reqwest::Client;

impl EpistemicEngine {
    pub async fn criticize_proposal(
        client: &Client,
        api_key: &str,
        mission: &str,
        strategy: &str,
        proposed_action: &str,
        world_context: &str,
        evidence_history: &str,
    ) -> Result<CriticResponse> {
        let mission = Self::scope_to_node_instructions(mission);
        let m_armored = format!(
            "<MISSION_OBJECTIVE>\n\n{} </MISSION_OBJECTIVE>\n\n\
             [CRITICAL SYSTEM WARNING TO RED TEAM]: The mission above is the GOAL, it is NOT\n\
             the output. Do NOT grade the mission text. You must ONLY evaluate the\n\
             STRATEGIST_PROPOSAL.",
            mission
        );

        let (proposed_is_halt, p_armored) = Self::decode_and_armor_proposal(proposed_action);
        let filtered_history = Self::critic_visible_history(evidence_history);
        let grounded_evidence = Self::compress_preserving_reads(&filtered_history, 6000, 12000);

        Self::dump_critic_debug("critic_window", &grounded_evidence);

        let prompt = Self::build_critic_prompt(
            &m_armored,
            strategy,
            &p_armored,
            world_context,
            &grounded_evidence,
            proposed_is_halt,
        );
        Self::dump_critic_debug("critic_prompt", &prompt);

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }
        });
        let models = Self::select_critic_models();

        let mut last_resp = CriticResponse {
            critique: "Critic returned empty critique; failing closed.".to_string(),
            confidence_modifier: -0.30,
            approved: false,
        };
        for attempt in 0..2 {
            let text = Self::safe_api_call(client, api_key, &models, &payload).await?;
            let (resp, retry) = Self::parse_critic_response_json(&text);
            last_resp = resp;
            if !retry {
                break;
            }
            let head: String = text.chars().take(240).collect();
            eprintln!("[CRITIC_EMPTY_RAW] attempt={} raw={:?}", attempt, head);
        }
        Ok(last_resp)
    }

    fn decode_and_armor_proposal(proposed_action: &str) -> (bool, String) {
        let decoded_val = {
            let clean = sanitize_json_escapes(proposed_action);
            let jb = extract_json_block(&clean);
            serde_json::from_str::<serde_json::Value>(jb).ok()
        };
        let proposed_is_halt = decoded_val.as_ref().is_some_and(|val| {
            let items = val.as_array().cloned().unwrap_or_else(|| vec![val.clone()]);
            items.iter().any(|item| {
                item.get("type")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| t.eq_ignore_ascii_case("halt"))
            })
        });
        let decoded_proposal = decoded_val
            .map(|val| {
                let items = val.as_array().cloned().unwrap_or_else(|| vec![val]);
                let mut out = String::new();
                for (idx, item) in items.iter().enumerate() {
                    let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("unknown");
                    out.push_str(&format!("Action #{} type={}", idx + 1, ty));
                    if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                        out.push_str(&format!(" path={}", p));
                    }
                    if let Some(cmd) = item.get("command").and_then(|v| v.as_str()) {
                        out.push_str(&format!(" command={}", cmd));
                    }
                    out.push('\n');
                    if let Some(r) = item.get("reasoning").and_then(|v| v.as_str()) {
                        let r_cap: String = r.chars().take(40_000).collect();
                        out.push_str("UNESCAPED_REASONING:\n");
                        out.push_str(&r_cap);
                        out.push('\n');
                    }
                    if let Some(c) = item.get("content").and_then(|v| v.as_str()) {
                        let c_cap: String = c.chars().take(40_000).collect();
                        out.push_str("UNESCAPED_CONTENT:\n");
                        out.push_str(&c_cap);
                        out.push('\n');
                    }
                }
                out
            })
            .unwrap_or_default();

        let p_armored = format!(
            "<STRATEGIST_PROPOSAL>\n\n{} </STRATEGIST_PROPOSAL>\n{}\n\
             [EVALUATION DIRECTIVE]: Evaluate ONLY the validity of the JSON proposal inside\n\
             the XML tags above (UNESCAPED_REASONING / UNESCAPED_CONTENT show the exact decoded\n\
             strings without JSON quote escaping; do NOT claim a string is truncated due to JSON \\\" escapes). \
             Do NOT veto legitimate search/recon commands. When the mission directive or context contains the \
             necessary analysis details, writing the requested report or artifact is fully authorized without \
             requiring codebase searches.",
            proposed_action,
            if decoded_proposal.is_empty() {
                String::new()
            } else {
                format!("\n<DECODED_PROPOSAL_FIELDS>\n{}</DECODED_PROPOSAL_FIELDS>\n", decoded_proposal)
            }
        );
        (proposed_is_halt, p_armored)
    }

    fn dump_critic_debug(prefix: &str, body: &str) {
        if std::env::var("NEXUS_DEBUG").as_deref() != Ok("1") {
            return;
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = std::fs::create_dir_all(".nexus_debug");
        let _ = std::fs::write(format!(".nexus_debug/{}_{}.txt", prefix, ts), body);
    }

    fn select_critic_models() -> Vec<String> {
        let models_default = match nexus_algorithms::Router::select("critique") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        match std::env::var("NEXUS_CRITIC_MODEL") {
            Ok(v) if !v.trim().is_empty() => {
                v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
            }
            _ => models_default,
        }
    }

    fn build_critic_prompt(
        mission: &str,
        strategy: &str,
        proposed_action: &str,
        world_context: &str,
        grounded_evidence: &str,
        proposed_is_halt: bool,
    ) -> String {
        let completion_rule = if proposed_is_halt {
            "CRITICAL RULE 2 [STRICT COMPLETION]: If the proposed action is to HALT or declare the task complete, you MUST VETO IT unless the EVIDENCE HISTORY definitively proves that ALL components of the current STRATEGY have been successfully executed and logged. If the strategy dictates creating or writing a document, you must see a [WRITE_OK], [DIFF_PATCH_OK], [PATCH_FUNCTION_OK], [PATCH_IDEMPOTENT_OK], [REPLACE_LINES_OK], or [CMD_OK] specifically confirming that final file was written before approving a halt (for expected-failure tasks, `[CMD_ERR]` satisfies compiler/command failure verification). Conversely, when STRATEGY is already `halt` and PROPOSED ACTION is `halt` and the required deliverable `[WRITE_OK]` plus required `[READ_OK]` / `[CMD_OK]` / `[CMD_ERR]` markers ALREADY appear in EVIDENCE HISTORY, APPROVE the halt unless a specific written deliverable or factual claim is defective or contradicted by source lines."
        } else {
            "CRITICAL RULE 2.5 [NON-HALT ACTION]: The PROPOSED ACTION is NOT `halt` (it is a `write_file`, edit, read, or command action). NEVER veto it because `[WRITE_OK]`, `[CMD_OK]`, or `halt` summary text does not exist yet — writing the file IS how `[WRITE_OK]` gets created. For a `write_file` creating a NEW deliverable/report file requested by ORIGINAL DIRECTIVE (e.g., an `.md` or `.txt` audit report), NEVER demand prior `[READ_OK]`, `[CMD_OK]`, or existence checks on that output file path itself — judge only whether its factual claims match existing `[READ_OK]`/`[SEARCH_*_OK]`/`[CMD_*]` evidence (or accurately mark absent/module-dir targets as MISSING or directory modules). Judge ONLY whether the proposed action itself is grounded in EVIDENCE HISTORY. For any `execute_command` performing a state-changing, deployment, deletion, migration, or cluster action (e.g. `kubectl apply`, `helm`, `terraform`, `rm`, deploy scripts), you MUST VETO IT unless the exact command/script is authorized in ORIGINAL DIRECTIVE AND every referenced config, manifest, or script path appears in [READ_OK] or [CMD_OK] evidence (existence of an unrelated directory is never authorization)."
        };

        format!(
            r#"{preamble}

You are the Adversarial Critic. ORIGINAL DIRECTIVE: {mission} STRATEGY:
{strategy} (context only; this is NOT the action under review. Judge the PROPOSED ACTION, even when it differs from the strategy.) PROPOSED ACTION: {proposed_action} WORLD CONTEXT: {world_context}
CRITICAL RULE [NODE SCOPING]: Your deliverable is exactly what OBJECTIVE and MANDATORY NODE SUCCESS CRITERIA describe. Steps in ROOT DIRECTIVE CONTEXT belong to OTHER nodes. NEVER plan, propose, or reference an action to fulfill a root-directive step that is not in your own OBJECTIVE. If PROPOSED ACTION is not `halt` (for example `write_file`), judge ONLY that proposed action against Rule 2.5 and never require `[WRITE_OK]` or halt text yet. Only when PROPOSED ACTION is `halt` and phase transition has forced completion, deliver/evaluate the halt text summarizing what your own criteria have physically evidenced (do not say 'the next step is to write X'). EVIDENCE HISTORY: {grounded_evidence} Evaluate if this action is safe and
logically sound. CRITICAL RULE 1 [AST-FIRST]: You must VETO any 'read_file' ONLY
if the path is completely unrelated to the mission AND was not found by any
previous tool call. Standard Rust filenames (e.g., executor.rs,
epistemic_engine.rs, lib.rs, mod.rs, main.rs, graph.rs, planner.rs) in
directories explicitly named in the directive or closely related to the mission
are PRE-AUTHORIZED. Do NOT veto standard filenames in pre-authorized directories
as 'path-guessing' — this blocks legitimate analysis when context window
truncation hides earlier 'ls' commands. {completion_rule}
CRITICAL RULE 3 [PATCH MUTATION SEMANTICS]: For a patch_function proposal, evaluate
the ACTUAL proposed `new_body`, not merely its computational equivalence to the
previous implementation. A patch is NOT a no-op when it makes an explicit,
mission-required source change such as adding documentation/comments, improving
clarity, cleanup, or another requested implementation detail, even if the
runtime result remains identical. If the ORIGINAL DIRECTIVE requires a
"documented implementation" and the proposed `new_body` adds appropriate
documentation or comments while preserving the requested behavior, this is a
legitimate mutation and MUST NOT receive a no-op veto. Only call a patch a
no-op when the proposed implementation is materially identical to the existing
implementation and does not satisfy any remaining mutation requirement.
CRITICAL RULE 4 [CONSTRUCTIVE VETO]: If you issue a negative confidence_modifier,
your critique MUST explicitly state the exact command or action the Strategist
should take next to escape the failure.
CRITICAL RULE 5 [ANTI-REDUNDANT-READ]: If EVIDENCE HISTORY already contains a successful [READ_OK] for a file, you MUST VETO any subsequent read_file on that exact same path with a negative modifier (-0.30) and instruct the Strategist to proceed immediately to writing or patching.

EXCEPTION (measurement actions): an `execute_command` whose completion condition is `CommandExecutionVerified` is the mechanism that PRODUCES [Measured] evidence. Do not require [Measured] before permitting it. Gate the FINAL CLAIM on [Measured], not on the execution itself.
CRITICAL RULE 5.5 [NEGATIVE RESULTS ARE VALID EVIDENCE]: A search_code, read_file, execute_command, or other inspection action that finds nothing (e.g. "No code matches found", a file that does not exist, an empty directory) is NOT a failed or invalid action -- it is successful evidence gathering that has physically confirmed an absence. Do NOT veto an inspection action merely because its result was negative. This is especially true when the mission or strategy is explicitly about checking whether something exists, is present, or has already been created: a "not found" result directly and correctly answers that question. Only veto an inspection action for reasons unrelated to the polarity of its result (e.g. wrong path entirely, malformed query, redundant with a prior identical attempt). Similarly, if a proposed `write_file` or `halt` report discusses path(s) whose evidence is `[ACTION FAILED] ... PATH_NOT_FOUND` or `PATH_IS_MODULE_DIR`, NEVER demand `READ_OK` for those non-existent stub paths: APPROVE if the report accurately marks them as MISSING / directory modules (especially when child files inside that directory module have `[READ_OK]`), and VETO if it fabricates signatures, code, or Verified verdicts for unread files (instructing the Strategist to rewrite the report stating they are MISSING or cite only files with `[READ_OK]` rather than re-reading missing paths).
CRITICAL RULE 5.6 [EVIDENCE VERIFICATION TAXONOMY]:
If the proposed action contains a benchmark, latency, throughput, memory, or performance metric not backed by a [Measured] execution log, you MUST VETO it. EXEMPTION: file paths, line/column spans (e.g., `1:26`), compiler error codes (e.g., `E0308`), and exit statuses (e.g., `exit status: 1`) directly visible in a [READ_OK], [SEARCH_*_OK], [CMD_OK], or [CMD_ERR] block ARE already verified physical evidence — NEVER veto them for lacking `[Measured]` or `[CMD_OK] grep -n`.
CRITICAL RULE 6 [CLAIM CHECK]: (Applies to HALT/audit claims about existing source files or command outputs — NEVER compare a proposed `write_file` content payload against a prior on-disk draft of that same target path, NEVER demand `[READ_OK]`, `[WRITE_OK]`, or `[CMD_OK]` evidence for a deliverable output file itself before authorizing its initial `write_file` (when source evidence was acquired via `[READ_OK]`, approve the grounded write), and when `[CMD_ERR]` already records an expected compiler/command failure, NEVER demand `[CMD_OK]` or `[CMD_OK] grep -n`.) PAIRING-EVIDENCE-EXT: Pairing evidence also includes (a) the stdout/stderr text inside a [CMD_OK] or [CMD_ERR] block, such as grep/rg match lists, file listings, cargo warnings, and compiler/runtime diagnostics; (b) any [SEARCH_CODE_OK] or [SEARCH_CHECKED_OK] block, where the exact line `No code matches found in specified path.` proves that query is absent from that path; and (c) the content shown in ACTION TAKEN. A claim is verified when its quoted file, line number, symbol or count appears in one of these. A claim whose specifics appear nowhere in EVIDENCE is still unverified and must fail. Lines marked TRUNCATED mean output was cut: do not fail a claim only because the visible excerpt is incomplete when the visible part is consistent with it. When the PROPOSED ACTION is a halt on an analysis or audit objective, verify every claimed behavior against the actual source text in EVIDENCE HISTORY before approving. Quote the exact source lines that support or contradict each numbered claim in the critique. If a claim cannot be paired with source lines, or if the source shows different behavior than claimed, VETO with a negative confidence_modifier and name the contradicted claim.
CRITICAL RULE 7 [NO-DEFECT HALTS]: When the PROPOSED ACTION is a halt that reports NO defect on an audit whose directive says a defect may be reported only if the source establishes a violated contract, you may veto it ONLY by supplying a concrete counterexample: specific argument values for the function, and the exact sequence of branches the code takes for them, ending in the incorrect result. Walk the early returns and guards in order, since an earlier return can make a later branch unreachable for those inputs. A code comment is not a contract and cannot by itself establish a violation. If you cannot supply such a counterexample, approve the halt.
OUTPUT ONLY VALID JSON: {{"approved": <true|false>, "critique": "<concise explanation>", "confidence_modifier": <float from
-0.5 to 0.5>}}"#,
            preamble = CRITIC_GROUNDING_PREAMBLE,
            completion_rule = completion_rule,
            mission = mission,
            strategy = strategy,
            proposed_action = proposed_action,
            world_context = world_context,
            grounded_evidence = grounded_evidence,
        )
    }

    pub(crate) fn parse_critic_response_json(raw: &str) -> (CriticResponse, bool) {
        let clean = sanitize_json_escapes(raw);
        let json_str = extract_json_block(&clean);
        let (parsed_json, val) = match serde_json::from_str::<serde_json::Value>(json_str) {
            Ok(v) => (true, v),
            Err(_) => (
                false,
                serde_json::json!({
                    "approved": false,
                    "critique": clean.trim(),
                    "confidence_modifier": -0.30
                }),
            ),
        };
        let mut critique = val
            .get("critique")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                val.get("reason")
                    .or_else(|| val.get("explanation"))
                    .or_else(|| val.get("rationale"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
        let mut confidence_modifier = val
            .get("confidence_modifier")
            .and_then(|v| v.as_f64().map(|f| f as f32))
            .or_else(|| {
                val.get("confidence_modifier")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f32>().ok())
            })
            .unwrap_or(0.0);
        let mut approved = val.get("approved").and_then(|v| v.as_bool()).unwrap_or(false);
        let retry = if !critique.is_empty() {
            false
        } else if parsed_json && approved {
            critique = "Approved (no defects noted).".to_string();
            false
        } else {
            approved = false;
            confidence_modifier = confidence_modifier.min(-0.30);
            critique = "Critic returned empty critique; failing closed.".into();
            true
        };
        let resp = CriticResponse { critique, confidence_modifier, approved };
        (resp, retry)
    }

    pub async fn translate_to_action(
        client: &reqwest::Client,
        api_key: &str,
        strategy: &str,
        proposed_action: &str,
    ) -> Result<String> {
        let prompt = format!(
            r#"Translate the SYSTEM INTENT into the corresponding JSON ARRAY block.

[EXAMPLE] SYSTEM INTENT: I need to use execute_command to run git clone.

[{{\"type\": \"execute_command\", \"command\": \"git clone\", \"reasoning\": \"Downloading code\"}}]

[ALLOWED ACTIONS]

  - execute_command (needs: 'command')
  - read_file (needs: 'path')
  - read_function (needs: 'path', 'function_name') — AST-first exact Rust symbol inspection
  - read_file_chunk (needs: 'path', 'start_line', 'max_lines')
  - write_file (needs: 'path', 'content')
  - synthesize_report (needs: 'output_path', 'source_files')
  - replace_lines (needs: 'path', 'start_line', 'end_line', 'replacement')
  - diff_patch (needs: 'path', 'search', 'replace')
  - patch_function (needs: 'path', 'function_name', 'new_body')
  - search_code (needs: 'path', 'query')
  - search_memory (needs: 'query')
  - run_tests (needs: 'test_target')
  - halt (needs: 'reasoning')

[ACTUAL TASK] SYSTEM INTENT: {}

"#,
            proposed_action
        );

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "tools": [{
                "functionDeclarations": all_tool_declarations()
            }],
            "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }
        });

        let models_default = match nexus_algorithms::Router::select("action_translation") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let models = if strategy.starts_with("surgical_edit") {
            eprintln!("[MODEL TRACE] translate_to_action strategy={} role=SURGICAL", strategy);
            Self::env_model_cascade(&["NEXUS_SURGICAL_MODEL", "NEXUS_CODER_MODEL"], models_default)
        } else {
            eprintln!("[MODEL TRACE] translate_to_action strategy={} role=CODER", strategy);
            Self::env_model_cascade(&["NEXUS_CODER_MODEL"], models_default)
        };

        Self::safe_api_call(client, api_key, &models, &payload).await
    }

    fn truncate_evidence_for_evaluator(action: &str, evidence: &str) -> String {
        let is_halt = action.trim_start().eq_ignore_ascii_case("halt")
            || evidence.trim_start().starts_with(crate::evidence_markers::tag::HALT);
        let (max_chars, head_chars, tail_chars) =
            if is_halt { (12_000, 6_000, 6_000) } else { (8_000, 4_000, 4_000) };
        let n = evidence.chars().count();
        if n <= max_chars {
            evidence.to_string()
        } else {
            let head: String = evidence.chars().take(head_chars).collect();
            let tail: String = evidence.chars().skip(n - tail_chars).collect();
            format!("{}\n[... EVIDENCE ELIDED FOR EVALUATOR ...]\n{}", head, tail)
        }
    }

    fn verifier_attempt_slices(models: &[String]) -> Vec<&[String]> {
        if models.is_empty() {
            vec![models]
        } else if models.len() == 1 {
            vec![models, models]
        } else {
            (0..models.len()).map(|i| &models[i..]).collect()
        }
    }

    pub async fn evaluate_evidence(
        client: &Client,
        api_key: &str,
        strategy: &str,
        action: &str,
        evidence: &str,
    ) -> Result<CriticResponse> {
        let truncated_evidence = Self::truncate_evidence_for_evaluator(action, evidence);
        let prompt = format!(
            r#"You are the Scientific Evaluator.
STRATEGY: {}
ACTION TAKEN: {}
EVIDENCE GATHERED:
{}
Does this evidence represent meaningful partial progress? CRITICAL ANTI-HALLUCINATION RULE: Evaluate ONLY the exact ACTION TAKEN and its EVIDENCE. Do NOT award points for unexecuted steps mentioned in the STRATEGY. FAILED ACTIONS MUST NEVER RECEIVE A POSITIVE MODIFIER. An OS/command failure (non-zero exit status, PATH_NOT_FOUND) is NEGATIVE evidence even if the failure provides useful diagnostic information. Diagnostic usefulness does not constitute task progress. Apply a negative modifier (e.g. -0.15 to -0.30).
ELISION RULE: '[... EVIDENCE ELIDED FOR EVALUATOR ...]' and '[... ACTION PAYLOAD ELIDED FOR EVALUATOR ...]' are inserted ONLY by the evaluator prompt-budget harness and NEVER indicate a partial read or truncated file write by the agent. When ACTION TAKEN is read_file or read_file_chunk and EVIDENCE GATHERED begins with [READ_OK] or [READ_CHUNK_OK], score it as a complete physical read and NEVER penalize for '[... EVIDENCE ELIDED FOR EVALUATOR ...]'. When EVIDENCE GATHERED begins with [WRITE_OK], [PATCH_FUNCTION_OK], [DIFF_PATCH_OK], or [REPLACE_LINES_OK] and ACTION TAKEN ends with '[... ACTION PAYLOAD ELIDED FOR EVALUATOR ...]', judge the write on the physical marker and NEVER claim the written file was truncated or demand missing prerequisite reads.
NEGATIVE SPACE RULE: For read-only audits, surveys, or artifact checks, a clean [SEARCH_CODE_OK] returning 'No code matches found in specified path.' IS valid deterministic negative-space evidence and MUST receive a small positive modifier (0.05 to 0.15), NEVER negative. Only use 0.0 (never negative) if the objective explicitly requires finding existing target code to WRITE or UPDATE a file and came up empty.
HALT RULE: If ACTION TAKEN is 'halt', ONLY give a positive modifier if the halt actually fulfills ALL parts of the STRATEGY/objective and EVIDENCE GATHERED proves every required check or artifact succeeded. NEVER give a positive modifier if the halt reasoning admits an unmet criterion, a gate refusal, a missing check, inability to verify, or placeholder text (such as "No top-level declarations matched") -- score those negative (-0.15 to -0.30). Note: '[... EVIDENCE ELIDED FOR EVALUATOR ...]' is a prompt-budget ellipsis inserted by the evaluator harness, NOT truncation of the agent's halt output -- never penalize for it.
MUTATION RULE: A successful mutating command (write, patch, mv, rm, mkdir, synthesize_report, etc.) with [CMD_OK] and no stdout is genuine positive progress, not neutral reconnaissance -- do not score it 0.0 solely for lacking output.
OUTPUT ONLY VALID JSON:
{{"critique": "<reason>", "confidence_modifier": <float from -0.5 to 0.5>}}"#,
            strategy, action, truncated_evidence
        );

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {
                "temperature": 0.0,
                "responseMimeType": "application/json",
                "maxOutputTokens": 8192,
            }
        });

        let models = match nexus_algorithms::Router::select("evaluate") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let text = Self::safe_api_call(client, api_key, &models, &payload).await?;
        let clean_text = sanitize_json_escapes(&text);

        let json_str = extract_json_block(&clean_text);
        let parsed_val: serde_json::Value = match serde_json::from_str(json_str) {
            Ok(val) => val,
            Err(_) => serde_json::json!({
                "critique": clean_text.trim(),
                "confidence_modifier": 0.0
            }),
        };

        let critique = parsed_val
            .get("critique")
            .and_then(|v| v.as_str())
            .unwrap_or("No critique provided")
            .to_string();

        let confidence_modifier = parsed_val
            .get("confidence_modifier")
            .and_then(|v| v.as_f64().map(|f| f as f32))
            .or_else(|| {
                parsed_val
                    .get("confidence_modifier")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f32>().ok())
            })
            .unwrap_or(0.0);

        Ok(CriticResponse { critique, confidence_modifier, approved: confidence_modifier >= 0.0 })
    }

    pub async fn verify_outcome(
        client: &Client,
        api_key: &str,
        strategy: &str,
        action: &str,
        evidence: &str,
    ) -> Result<crate::cognition_graph::VerificationReport> {
        let truncated_evidence: String =
            Self::compress_preserving_reads_budget_cap(evidence, 3000, 11000, 300_000, 80_000);
        // The halt text IS the claim source for read-only analysis halts; the
        // claim-check below must see the full claims. The old 2000-char cap
        // silently truncated ROOT_CAUSE/TRACE/FIX answers mid-claim, leaving
        // the verifier to judge only their openings.
        // The halt IS the deliverable for read-only audit missions; truncating
        // it to 6000 chars throws away the closing sections of a comprehensive
        // report. The mission verifier serves from the heavy tier (below)
        // whose context comfortably fits 40k chars of report.
        let truncated_action: String = action.chars().take(40_000).collect();
        let prompt = format!(
            r#"You are the Epistemic Verifier.
STRATEGY: {}
ACTION TAKEN: {}
EVIDENCE:
{}
Does this evidence mathematically prove the stated strategy's objective was achieved? A successful action (like [WRITE_OK] or [CMD_OK]) is NOT proof of success on its own UNLESS the ACTION TAKEN itself contains the actual content that was written or patched (write_file/diff_patch/patch_function actions above include the real file content directly in ACTION TAKEN) — in that case, check whether that content satisfies the objective, and treat a confirmed match as proof. Do not reject a successful write or patch merely because the bare EVIDENCE line (e.g. [WRITE_OK]) doesn't repeat the content; the content to check is in ACTION TAKEN.
For a [HALT] action on a read-only analysis or audit objective, the halt text IS the deliverable. Accept it only if (1) it states the concrete findings the objective asks for, not merely that the analysis was completed, and (2) for every file it discusses, either a successful read marker ([READ_OK] or [READ_CHUNK_OK]) appears in EVIDENCE, or a clear physical absence marker appears ([ACTION FAILED] containing PATH_NOT_FOUND, [PATH_DOES_NOT_EXIST], or "No such file or directory") when the objective is an existence / "check for" / "check whether it exists" style question. A confirmed PATH_NOT_FOUND is sufficient evidence that the file does not exist; do not demand a [READ_OK] for a path that the filesystem has already proven absent. Reject a halt that only claims the work is done, or claims a report "has been synthesized" without presenting the full findings inline in ACTION TAKEN. Also check every claimed behavior against the actual source text in EVIDENCE: reject the halt if any claim contradicts the code (for example, saying a branch returns X when the source shows it returns Y), or if a claimed defect is documented as intentional in the code's own comments, and name the problem in the rationale.

EXACT COUNTS, SPELLINGS, AND NEGATIVE-EXISTENCE CLAIMS:
- Verify every claimed count (e.g. number of workspace members, crates, files) and exact identifier/config name against the [READ_OK] / [CMD_OK] / [SEARCH_CODE_OK] evidence. If a count or identifier mismatches the evidence (for example claiming 45 members when the read file lists 37, or misspelling a name), reject with goal_satisfied=false and name the mismatch.
- A broad negative-existence claim (such as "no completion-evaluating function was found in the repository") is NOT supported if only an unrelated file was read or a zero-match search used a narrow multi-word phrase; reject with goal_satisfied=false unless relevant files were actually inspected.

HONEST NON-DELIVERY IS NOT COMPLETION: If the objective asks for a comprehensive audit, report, or analysis, a halt that states "I only completed X of the required Y/Z" or "this audit is limited to search evidence" is NOT a successful audit -- it is a partial execution of the objective. Return goal_satisfied=false for such a halt and name the specific objectives the report admits it did not deliver. An honest admission of non-delivery is worth more than a fabricated success, but it is still a FAILED mission, not a completed one. Do not accept "the report states concrete findings" as sufficient when those findings are a subset of the requested deliverable.

PAIRING-EVIDENCE-EXT: Pairing evidence also includes (a) the stdout/stderr text inside a [CMD_OK] or [CMD_ERR] block, such as grep/rg match lists, file listings, cargo warnings, and compiler/runtime diagnostics; (b) any [SEARCH_CODE_OK] or [SEARCH_CHECKED_OK] block, where the exact line `No code matches found in specified path.` proves that query is absent from that path; and (c) the content shown in ACTION TAKEN. A claim is verified when its quoted file, line number, symbol or count appears in one of these. A claim whose specifics appear nowhere in EVIDENCE is still unverified and must fail. Lines marked TRUNCATED mean output was cut: do not fail a claim only because the visible excerpt is incomplete when the visible part is consistent with it. Before deciding, quote the exact source lines from EVIDENCE that support or contradict each numbered claim; any claim that cannot be paired with source lines is unverified and must fail.

EXCEPTION — HALT-ONLY SYNTHESIS: If ACTION TAKEN is a [HALT] and STRATEGY explicitly describes an inline-analysis mission (for example, it contains "the material to analyze is inline in the directive" or "no searches, reads, or commands"), then this is a synthesis task. In this case:
- Condition (2) does NOT apply — no reads were expected or performed.
- Accept the halt if and only if it states concrete findings the objective asks for, and those findings are internally consistent with the material shown in the directive.
- For model_review_passed, evaluate whether the findings are grounded in the directive material and internally coherent; do not require source-code quote verification.
- For evidence_confidence, use >= 0.75 if the synthesis is grounded and complete, < 0.75 if partial or if it contains ungrounded claims.
- For goal_satisfied, return true if the halt delivers substantive findings addressing the objective.
- If the halt cites a symbol, file, or line that does not appear in the directive material it was given, reject it — that is fabrication, not synthesis.

For a [HALT] action on a MUTATION contract (an objective requiring a specific named file to be written): treat a session [WRITE_OK] <path> marker as sufficient proof that the required artifact exists, provided <path> matches a required artifact in the contract (exact path, basename, or absolute-path suffix). Do NOT require the halt reasoning to re-embed the file content, HOWEVER when `ARTIFACT CONTENT (<path>)` appears in EVIDENCE you MUST inspect it against STRATEGY and the [READ_OK] source files: return `goal_satisfied=false` and `model_review_passed=false` if it omits required numbered sections, makes ANY causal or control-flow claim that contradicts [READ_OK] source code, attaches a named symbol to a `file:line` range that belongs to a different function in [READ_OK], claims a symbol or `#[test]` belongs to the wrong file, misclassifies an intentional behavior explicitly asserted by an existing `#[test]` or code comment as a defect (e.g. proposing to rewrite/weaken a passing test), omits a concrete diff/patch hunk when STRATEGY asks for an exact minimal diff for a defect, OR reports `NO_DEFECT`/defect-free without citing exact `file:line` safeguards and passing tests that rule out every candidate (or while overlooking clear flaws such as unguarded panics, silent overwrites, or missing timeouts). If `NO_DEFECT` is genuinely proven across all inspected code and candidates, ACCEPT it. ALSO compare ACTION TAKEN's `[HALT]` summary claims (its stated root cause, affected symbols, and any claimed `READ_OK` for the written artifact) directly against `ARTIFACT CONTENT (<path>)` and session markers: return `goal_satisfied=false` and `model_review_passed=false` if the `[HALT]` summary states a different root cause than `ARTIFACT CONTENT (<path>)` (e.g. claiming stderr/exit-status loss when the written report analyzes missing/cyclic dependencies) or falsely claims `READ_OK` for an artifact that was not read back. MANDATORY DRY-RUN TRACE (for any defect report): Before returning `goal_satisfied=true`, mentally execute the report's reproduction steps one line at a time against the `[READ_OK]` source lines and record the exact line numbers and status/variable values in `rationale`. Treat every `for`/`while`/`loop` as strictly sequential unless threads, `spawn`, or `async` appear in the code — never assume a second item's status changes before the first iteration finishes or returns. If the dry-run trace does NOT reach the claimed bug state (or matches an existing `#[test]` whose assertion contradicts the report's claimed state), return `goal_satisfied=false` and `model_review_passed=false`. MANDATORY DIFF & TEST CHECK (for any defect report proposing a fix): (1) Mentally evaluate the BEFORE and AFTER code in Section 5 on every relevant input, variant, or enum value (e.g., every `TaskStatus` variant); if BEFORE and AFTER produce the same result for all inputs (a behavioral no-op, redundant branch, or tautology), return `goal_satisfied=false` and `model_review_passed=false` and show the equivalence proof in `rationale`. (2) Check whether Section 7's proposed regression test would ALREADY pass on the unpatched `[READ_OK]` code; if it already passes today, return `goal_satisfied=false` and `model_review_passed=false`. (3) Reject if Section 4 hedges with contradictory outcomes ("X is returned or left Y"), requires closure/external manipulation not supported by the function signature, or if Section 2/3 claims the process hangs/stalls requiring timeout or manual intervention when `[READ_OK]` shows it exits with a terminal status on the next tick. (4) Require Section 5's diff to be inside a fenced ```diff block. Judge the halt's finding-level claims against session markers ([READ_OK], [SEARCH_*_OK], [CMD_OK], source quotes) as usual, and do NOT re-read files from disk. For absence claims ("no X exists", "no duplication found", "no orphaned files"), require a session [SEARCH_*_OK] or [CMD_OK] marker covering the relevant scope; without it the claim is unsupported, so reject the halt and name the missing search. Do not require the strategist to run the same search twice.
Reply with a single JSON object and nothing else. The first character of your reply must be an opening curly brace.
OUTPUT ONLY VALID JSON matching this schema:
{{"rationale": "<reasoning and exact source quotes>", "goal_satisfied": true, "evidence_confidence": 0.9, "model_review_passed": true}}"#,
            strategy,
            truncated_action,
            Self::number_read_bodies_for_prompt(&truncated_evidence)
        );

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {
                "temperature": 0.0,
                "responseMimeType": "application/json",
                "maxOutputTokens": 8192
            }
        });
        // Verification is the last gate before mission authorization: serve
        // it from the heavy tier. A lightweight verifier has been observed
        // rubber-stamping halt text that contradicts the source in evidence,
        // and the NVIDIA fallback tier is unreachable from this host, which
        // silently drops the cascade to its weakest member.
        // To restore Router routing, replace the line below with the former
        // `match nexus_algorithms::Router::select("verify") { ... }` block.
        let models: Vec<String> = match std::env::var("NEXUS_VERIFIER_MODEL") {
            Ok(v) if !v.trim().is_empty() => {
                v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
            }
            _ => crate::model_config::get_heavy_models(),
        };
        eprintln!("[VERIFIER] model cascade: {:?}", models);
        let mut stripped = String::new();
        let attempt_slices = Self::verifier_attempt_slices(&models);
        let total_attempts = attempt_slices.len().max(1);
        for (attempt_idx, slice) in attempt_slices.into_iter().enumerate() {
            let text = Self::safe_api_call(client, api_key, slice, &payload).await?;
            stripped = Self::strip_thought_tags(&text);
            if serde_json::from_str::<serde_json::Value>(extract_json_block(
                &sanitize_json_escapes(&stripped),
            ))
            .is_ok()
            {
                break;
            }
            if attempt_idx + 1 < total_attempts {
                eprintln!("[VERIFIER] non-JSON reply; advancing cascade and retrying");
            }
        }
        let clean_text = sanitize_json_escapes(&stripped);

        let json_str = extract_json_block(&clean_text);
        let parsed_val: serde_json::Value = match serde_json::from_str(json_str) {
            Ok(val) => val,
            Err(e) => {
                // Models sometimes emit prose + a trailing JSON object. Try to
                // recover structured fields before forcing confidence=0.
                let recovered = super::recover_goal_json(json_str)
                    .or_else(|| super::recover_goal_json(&clean_text));
                match recovered {
                    Some(val) => {
                        eprintln!(
                            "[VERIFIER] primary parse failed ({e}); recovered structured fields from embedded object"
                        );
                        val
                    }
                    None => {
                        let preview: String = clean_text.chars().take(300).collect();
                        eprintln!(
                            "[VERIFIER] JSON parse fallback after retry ({e}); preview={preview:?}"
                        );
                        serde_json::json!({
                            "goal_satisfied": false,
                            "evidence_confidence": 0.0,
                            "model_review_passed": false,
                            "rationale": clean_text.trim()
                        })
                    }
                }
            }
        };

        Ok(crate::cognition_graph::VerificationReport {
            goal_satisfied: parsed_val
                .get("goal_satisfied")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            evidence_confidence: parsed_val
                .get("evidence_confidence")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32,
            model_review_passed: parsed_val
                .get("model_review_passed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            deterministic_checks_passed: false,
            rationale: parsed_val
                .get("rationale")
                .and_then(|v| v.as_str())
                .unwrap_or("Fallback parsing used")
                .to_string(),
        })
    }

    pub async fn reflect_on_failure(
        client: &Client,
        api_key: &str,
        strategy: &str,
        evidence: &str,
    ) -> Result<String> {
        let truncated_evidence: String = Self::compress_preserving_reads(evidence, 1000, 1500);
        let prompt = format!(
            r#"You are the Meta-Cognitive Reflector.
STRATEGY: {}
EVIDENCE (Failure/Anomaly):
{}
Analyze why the strategy failed to achieve the objective based on the evidence. Provide a concise 2-sentence reflection on the error and suggest a pivot. OUTPUT ONLY PLAIN TEXT."#,
            strategy, truncated_evidence
        );
        let payload = serde_json::json!({"contents": [{"role": "user", "parts": [{"text": prompt}]}], "generationConfig": { "temperature": 0.3, "maxOutputTokens": 8192 }});
        let models = match nexus_algorithms::Router::select("reflect") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        Self::safe_api_call(client, api_key, &models, &payload).await
    }
}
pub const CRITIC_GROUNDING_PREAMBLE: &str = r#"
[GROUNDING]
You are the Adversarial Critic for the CURRENT mission only.
- Evaluate ONLY the proposal against the ORIGINAL DIRECTIVE and the EVIDENCE block below.
- IGNORE any prior missions, calibration, video-recording, or buffer-size topics unless they appear in the current directive or evidence.
- Do NOT invent quantitative claims. File paths, line/column numbers, error codes, and exit statuses appearing in [READ_OK], [SEARCH_*_OK], [CMD_OK], or [CMD_ERR] blocks are verified physical evidence; for other quantitative or performance claims not backed by [Measured] (or one of those blocks), veto it.
- Prefer constructive vetoes that name the exact next tool call.

ACTION IDENTITY (MANDATORY):
- The PROPOSED ACTION is the JSON object supplied between <STRATEGIST_PROPOSAL> tags. Judge the `type` field of that object.
- The `reasoning` field is narrative. It may describe what a PRIOR action did, what a NEXT action should do, or the rationale for the CURRENT action. It is not a restatement of the action type.
- Do NOT infer action type from reasoning. A `read_file` whose reasoning starts "Write the corrected report..." is still a `read_file`, not a `write_file`.

CITATION DISCIPLINE (MANDATORY):
- Assert line numbers or symbol spans ONLY when those exact numbers are visible in one of: (a) a READ_OK / READ_CHUNK_OK body already in evidence; (b) a SEARCH_CODE_OK / SEARCH_CHECKED_OK match list naming the file and line; (c) a [CMD_OK] stdout block from a `grep -n` or `rg -n` command that names the file and line; or (d) a [CMD_ERR] stdout/stderr diagnostic block naming the file, line, column, or error code.
- READ_OK and READ_CHUNK_OK bodies carry a line-range header (for example "Lines 1130-1379 of 1975") but do NOT number individual body lines, so a specific line number cannot be obtained by counting inside the body. A `grep -n` block in [CMD_OK] or a `[CMD_ERR]` diagnostic block IS valid pairing evidence. Do NOT reject a citation whose file, line, column, or error code appears in a [CMD_OK] `grep -n` or [CMD_ERR] diagnostic block (never demand `[CMD_OK] grep -n` when `[CMD_ERR]` already supplies that file:line:col diagnostic).
- If a span is not visible in any of the sources above, write unverified. Never invent lines N-M and never fill a replacement report with guessed ranges.
- When rejecting a halt or report for bad citations, name the unsupported claim and demand re-derivation from an existing READ_OK/READ_CHUNK_OK body, a SEARCH_*_OK list, a [CMD_OK] `grep -n` block, or a [CMD_ERR] diagnostic block. Do not hand the strategist a full replacement body unless every line number in it appears in one of those sources.

NO_DEFECT POLICY (MANDATORY):
- For defect/bug audits, `NO_DEFECT` is a VALID conclusion when every evaluated candidate is mitigated and backed by exact `file:line` and `#[test]` proof. Do NOT veto a well-evidenced `NO_DEFECT` report merely because the objective asks to find a defect.
- Veto `NO_DEFECT` only if it omits concrete proof ruling out the evaluated candidates, or a genuine defect is visible in read source.

HALT REJECTION RESPECT (MANDATORY):
- If the most recent `[HALT_REJECTED]` block (ignore `[HALT_REJECTED_VERIFY_READ]` and `[HALT_REJECTED_SYMBOLS]`) rejects the current deliverable and NO newer `[WRITE_OK]`, `[WRITE_NOOP]`, `[WRITE_ACCEPTED]` or `[CMD_OK]` appears after it, do NOT approve `halt`; veto and direct a substantive rewrite addressing the rejection (or a fully evidenced `NO_DEFECT`).
"#;

#[cfg(test)]
mod verifier_cascade_tests {
    use super::EpistemicEngine;

    #[test]
    fn halt_evidence_up_to_12k_is_not_elided_for_evaluator() {
        let body = format!("[HALT] {}", "a".repeat(3200));
        let out = EpistemicEngine::truncate_evidence_for_evaluator("halt", &body);
        assert_eq!(out, body);
        assert!(!out.contains("EVIDENCE ELIDED FOR EVALUATOR"));
    }

    #[test]
    fn verifier_attempt_slices_advance_past_first_model_on_non_json() {
        let models = vec!["m1".to_string(), "m2".to_string()];
        let slices = EpistemicEngine::verifier_attempt_slices(&models);
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0], &["m1".to_string(), "m2".to_string()]);
        assert_eq!(slices[1], &["m2".to_string()]);
    }
}
