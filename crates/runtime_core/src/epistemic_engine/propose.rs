use super::EpistemicEngine;
use crate::evidence_markers::tag;
use crate::tools::schema::CognitivePhase;
use anyhow::Result;
use reqwest::Client;

fn select_action_phase(strategy: &str, evidence_so_far: &str) -> CognitivePhase {
    let needs_pytest_inspection =
        crate::cortical_loop::strategize::unresolved_pytest_conformance_needs_inspection(
            evidence_so_far,
        ) || strategy.contains("read_file/search_code");
    if strategy.starts_with("patch_function:") || strategy.starts_with("surgical_edit:") {
        CognitivePhase::Execution
    } else if needs_pytest_inspection || strategy.starts_with("surgical_edit_or_inspect:") {
        CognitivePhase::All
    } else if strategy.starts_with("read_file:")
        || strategy.starts_with("read_file_chunk:")
        || strategy.starts_with("read_function:")
        || strategy.starts_with("search_code:")
        || strategy.starts_with("search_memory:")
        || strategy.starts_with("scrape_url:")
    {
        CognitivePhase::Reconnaissance
    } else if strategy.starts_with("run_tests:") {
        CognitivePhase::Verification
    } else if strategy.starts_with("write_file:")
        || strategy.starts_with("edit_or_write:")
        || strategy.starts_with("diff_patch:")
        || strategy.starts_with("replace_lines:")
        || strategy.starts_with("synthesize_report:")
    {
        CognitivePhase::Execution
    } else if evidence_so_far.contains(crate::evidence_markers::tag::WRITE_OK)
        || evidence_so_far.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
    {
        CognitivePhase::Verification
    } else if evidence_so_far.contains(crate::evidence_markers::tag::READ_OK)
        || evidence_so_far.contains(crate::evidence_markers::tag::SEARCH_CODE_OK)
    {
        CognitivePhase::Execution
    } else {
        CognitivePhase::Reconnaissance
    }
}

fn bound_strategist_evidence(evidence_so_far: &str) -> String {
    let evidence_limit: usize = std::env::var("NEXUS_STRATEGIST_EVIDENCE_CHARS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(256000);
    if evidence_so_far.chars().count() <= evidence_limit {
        return evidence_so_far.to_string();
    }
    let mut index_lines: Vec<String> = Vec::new();
    let mut in_read_body = false;
    for line in evidence_so_far.lines() {
        let t = line.trim_start();
        if in_read_body {
            if t.starts_with(tag::PROPOSITION)
                || t.starts_with(crate::evidence_markers::tag::READ_OK)
                || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
                || t.starts_with(tag::CONTENT_TRUNCATED_PREFIX)
            {
                in_read_body = false;
            } else {
                continue;
            }
        }
        if t.starts_with("FULL FILE CONTENT:") || t == "CONTENT:" {
            in_read_body = true;
            continue;
        }
        if t.starts_with(crate::evidence_markers::tag::READ_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || crate::evidence_markers::parse_cmd_ok_command(t).is_some()
            || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
        {
            let item = t.chars().take(160).collect::<String>();
            if !index_lines.contains(&item) {
                index_lines.push(item);
            }
        }
    }
    let index_block = if index_lines.is_empty() {
        String::new()
    } else {
        let start = index_lines.len().saturating_sub(60);
        format!(
            "[COMPLETED EVIDENCE INDEX - DO NOT RE-READ FULL FILES ALREADY LISTED]\n{}\n\n",
            index_lines[start..].join("\n")
        )
    };
    let tail: String = evidence_so_far
        .chars()
        .skip(evidence_so_far.chars().count().saturating_sub(evidence_limit))
        .collect();
    let mut pinned_failures = String::new();
    if !tail.contains(
        "=================================== FAILURES ===================================",
    ) {
        if let Some(pos) =
            evidence_so_far.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        {
            let snippet: String = evidence_so_far[pos..].chars().take(16_000).collect();
            pinned_failures.push_str("[PINNED LATEST CONFORMANCE / PYTEST FAILURE]\n");
            pinned_failures.push_str(&snippet);
            pinned_failures.push_str("\n[END PINNED FAILURE]\n\n");
        }
    }
    if !tail.contains(tag::CONFORMANCE_FILE_SLICE) {
        if let Some(s_pos) = evidence_so_far.rfind(tag::CONFORMANCE_FILE_SLICE) {
            let end_pos = evidence_so_far[s_pos..]
                .find(tag::END_CONFORMANCE_FILE_SLICE)
                .map(|rel| s_pos + rel + tag::END_CONFORMANCE_FILE_SLICE.len())
                .unwrap_or_else(|| evidence_so_far.len());
            let slice_snip: String = evidence_so_far[s_pos..end_pos].chars().take(24_000).collect();
            pinned_failures.push_str(&slice_snip);
            pinned_failures.push_str("\n\n");
        }
    }
    let recent_vetoes: Vec<&str> = evidence_so_far
        .lines()
        .filter(|l| {
            let lt = l.trim_start();
            lt.starts_with(tag::AST_TARGET_STALLED)
                || lt.starts_with(tag::LOOP_VETO)
                || lt.starts_with(tag::DIFF_PATCH_REJECTED)
                || lt.starts_with(tag::STRATEGY_VIOLATION)
        })
        .collect();
    let v_start = recent_vetoes.len().saturating_sub(10);
    if v_start < recent_vetoes.len() {
        pinned_failures.push_str("[PINNED VETOES / STALLED TARGETS - DO NOT REPEAT]\n");
        for v in &recent_vetoes[v_start..] {
            pinned_failures.push_str(v);
            pinned_failures.push('\n');
        }
        pinned_failures.push_str("[END PINNED VETOES]\n\n");
    }
    format!(
        "{}{}[... EARLIER HISTORY PRUNED FOR CONTEXT BUDGET ...]\n\n{}",
        index_block, pinned_failures, tail
    )
}

fn trailing_veto_count(evidence_so_far: &str) -> usize {
    let last_ok = [
        crate::evidence_markers::tag::WRITE_OK,
        crate::evidence_markers::tag::READ_OK,
        crate::evidence_markers::tag::CMD_OK,
        crate::evidence_markers::tag::READ_CHUNK_OK,
        crate::evidence_markers::tag::DIFF_PATCH_OK,
        crate::evidence_markers::tag::PATCH_FUNCTION_OK,
        crate::evidence_markers::tag::REPLACE_LINES_OK,
        crate::evidence_markers::tag::SEARCH_CODE_OK,
    ]
    .iter()
    .filter_map(|m| evidence_so_far.rfind(m))
    .max()
    .unwrap_or(0);
    evidence_so_far[last_ok..]
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with(tag::STRATEGY_VIOLATION)
                || t.starts_with(tag::LOOP_VETO)
                || t.starts_with(tag::HALT_REJECTED_PREFIX)
        })
        .count()
}

fn select_action_models(strategy: &str, trailing_v: usize) -> Vec<String> {
    let models_default = match nexus_algorithms::Router::select("action_planning") {
        Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
        Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
        Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
        None => crate::model_config::get_heavy_models(),
    };
    let is_mut = strategy.starts_with("write_file:")
        || strategy.starts_with("edit_or_write:")
        || strategy.starts_with("diff_patch:")
        || strategy.starts_with("patch_function:")
        || strategy.starts_with("replace_lines:");
    if trailing_v >= 3 && (is_mut || strategy.starts_with("surgical_edit")) {
        EpistemicEngine::env_model_cascade(
            &["NEXUS_PLANNER_MODEL", "NEXUS_HEAVY_MODEL"],
            models_default,
        )
    } else if strategy.starts_with("surgical_edit") || (trailing_v >= 1 && is_mut) {
        EpistemicEngine::env_model_cascade(
            &["NEXUS_SURGICAL_MODEL", "NEXUS_CODER_MODEL"],
            models_default,
        )
    } else if is_mut {
        EpistemicEngine::env_model_cascade(&["NEXUS_CODER_MODEL"], models_default)
    } else if trailing_v >= 3 {
        EpistemicEngine::env_model_cascade(&["NEXUS_HEAVY_MODEL"], models_default)
    } else if trailing_v >= 1 {
        EpistemicEngine::env_model_cascade(
            &["NEXUS_SURGICAL_MODEL", "NEXUS_PLANNER_MODEL"],
            models_default,
        )
    } else {
        EpistemicEngine::env_model_cascade(&["NEXUS_PLANNER_MODEL"], models_default)
    }
}

fn strategy_prompt_guidance(strategy: &str) -> (&'static str, &'static str) {
    if strategy.starts_with("patch_function:") {
        (
                "- TOOL ABILITY: AST function repair locked on the target in `STRATEGY`. Emit `patch_function` (AST-based; supply ONLY that single function starting with its `def`/`fn` signature) using `[CONFORMANCE_FILE_SLICE]` and pytest errors (`read_file`, `read_file_chunk`, and `search_code` are DISABLED).",
                "CRITICAL AST REPAIR RULES (MANDATORY):\n1. `read_file_chunk`, `read_file`, and `search_code` are NOT available in this strategy. Do NOT request them.\n2. Fix the function named in `STRATEGY` (or a same-file `_ref_*` helper it calls); when multiple independent failing tests are shown in `[CONFORMANCE_FILE_SLICE]`, you MAY batch 2-5 separate `patch_function` (or `diff_patch`) calls for distinct failing functions in ONE JSON array. Ignore any tests in `[AST_TARGET_STALLED]`.\n3. Each `patch_function` replaces ONLY ONE function: `new_body` MUST contain ONLY ONE top-level `def ...:` definition (never bundle extra helper `def`s inside `new_body`; inline local config/setup instead). Ensure code assertions/setup actually change (NEVER only comments) and never re-emit a target in `[AST_TARGET_STALLED]` or `[LOOP_VETO]`.\n4. You MUST emit a `patch_function` tool call / JSON array right now.",
            )
    } else if strategy.starts_with("surgical_edit:")
        || strategy.starts_with("diff_patch:")
        || strategy.starts_with("replace_lines:")
    {
        (
                "- TOOL ABILITY: Surgical repair mode active. Emit `patch_function` (AST-based; supply the COMPLETE function including its `def`/`fn` signature), `diff_patch`, or `replace_lines` directly using `[CONFORMANCE_FILE_SLICE]` and pytest errors (`read_file_chunk`/`read_file` are disabled; do NOT search files already in `[READ_OK]`).",
                "CRITICAL SURGICAL REPAIR RULES (MANDATORY):\n1. `read_file_chunk` and `read_file` are NOT available in this strategy (do NOT demand >= 90% coverage, and do NOT call `search_code` on a file already read in `[READ_OK]`).\n2. Fix failing tests by editing assertion AND setup lines in the enclosing function (`patch_function` replaces the entire function cleanly via AST if `new_body` starts with `def <name>(...):`, or batch multiple `diff_patch` actions). Before emitting `patch_function`, verify `new_body` differs from `[CONFORMANCE_FILE_SLICE]` and never re-emit a target listed in `[AST_TARGET_STALLED]` or `[LOOP_VETO]`. If a test fails inside a helper function (e.g. `_ref_*`) in the same file, patch that helper directly with `patch_function` (and check helper argument types such as weight tensors like `module.norm1.weight` vs integers). NEVER revert an earlier fix just because a later line fails.\n3. You MUST emit a tool call or valid JSON array containing `patch_function`, `diff_patch`, or `replace_lines` right now (never plain prose without JSON/tool call).",
            )
    } else if strategy.starts_with("surgical_edit_or_inspect:") {
        (
                "- TOOL ABILITY: Surgical repair or targeted inspect mode. Prefer `patch_function` (complete `def`/`fn` item), `diff_patch`, or `replace_lines`; only use `read_file_chunk` or `search_code` if a required line or unread module definition is missing from evidence.",
                "CRITICAL SURGICAL REPAIR RULES (MANDATORY):\n1. You do NOT need >= 90% coverage of a deliverable file before repairing failing tests. Prefer `patch_function` (complete function with signature) or `diff_patch` using `[CONFORMANCE_FILE_SLICE]` and pytest errors. If a prior edit was vetoed as duplicate, widen the target range or replace the full function via `patch_function`.\n2. Only call `read_file_chunk` on an unread line range if a failing test is missing from evidence, and NEVER re-read or search a file/range already in `[READ_OK]` / `[COMPLETED EVIDENCE INDEX]` or vetoed by `[LOOP_VETO]` -- UNLESS modified by a prior patch (`[DIFF_PATCH_OK]`, `[PATCH_FUNCTION_OK]`, `[REPLACE_LINES_OK]`).\n3. Always end your response with a valid JSON action array or tool call.",
            )
    } else if strategy == "halt"
        || strategy.starts_with("halt:")
        || strategy.starts_with("synthesize_report:")
    {
        (
                "- TOOL ABILITY: Synthesis & completion mode active. Emit `halt` now with an evidence-backed summary in `reasoning` (`read_file_chunk`, `read_file`, and `search_code` must NOT be called).",
                "CRITICAL COMPLETION RULES (MANDATORY):\n1. Your node's evidence and mutation criteria are already met. Do NOT call `read_file_chunk`, `read_file`, or `search_code`.\n2. Do NOT demand >= 90% line coverage of newly written artifacts.\n3. Emit a JSON array containing a single `halt` action right now (e.g. `[{\"type\":\"halt\",\"reasoning\":\"...\"}]`) summarizing only verified evidence and artifacts from THIS node.",
            )
    } else if strategy.starts_with("write_file:")
        || strategy == "execute_command"
        || strategy.starts_with("execute_command:")
        || strategy.starts_with("run_tests:")
    {
        (
                "- TOOL ABILITY: Execution/artifact mode active. Operationalize `STRATEGY` directly with `write_file`, `execute_command`, or `run_tests`.",
                "CRITICAL EXECUTION RULES (MANDATORY):\n1. Emit the exact native action required by `STRATEGY` right now (`write_file`, `execute_command`, or `run_tests`).\n2. Do NOT substitute `read_file_chunk` or wait for >= 90% coverage when `STRATEGY` already commands `write_file`, `execute_command`, or `run_tests`.",
            )
    } else if strategy.starts_with("read_file:") || strategy.starts_with("read_file_chunk:") {
        (
                "- TOOL ABILITY: File-read mode active. Emit native `read_file` or `read_file_chunk` matching `STRATEGY`.",
                "CRITICAL READ RULES (MANDATORY):\n1. Emit ONLY the native `read_file` or `read_file_chunk` action for the exact path in `STRATEGY` right now.\n2. Do NOT emit `execute_command`, `mkdir`, or `write_file`.",
            )
    } else {
        (
                "- TOOL ABILITY: For large files use `read_file_chunk` (up to 600 lines per call) or `search_code`.",
                "CRITICAL MULTI-PASS RULES FOR LARGE FILES (MANDATORY):\n1. Never declare the analysis complete after reading only one chunk.\n2. Always track progress explicitly in your reasoning:\n   \"Lines read so far: X–Y / Total Z. Coverage: XX%\"\n3. Continue requesting the next chunk until you have read ≥ 90% of the target file\n   OR you can clearly prove the remaining unread portion is irrelevant.\n4. Only after the above condition is met may you emit a halt / final_answer.\n5. Use chunks of up to 600 lines. Never re-read a file or range already present in the evidence or [COMPLETED EVIDENCE INDEX].",
            )
    }
}

fn action_lock_mandate(strategy: &str) -> String {
    if let Some(wp) = strategy.strip_prefix("write_file:") {
        format!(
            "\n\n[FINAL MANDATE] Emit write_file with \"path\": \"{}\". NEVER touch another file.",
            wp.trim()
        )
    } else if let Some(rp) = strategy.strip_prefix("read_file:") {
        format!(
            "\n\n[FINAL MANDATE] Emit read_file with \"path\": \"{}\". NEVER read another file.",
            rp.trim()
        )
    } else if let Some(cp) = strategy.strip_prefix("read_file_chunk:") {
        format!("\n\n[FINAL MANDATE] Emit read_file_chunk with \"path\": \"{}\".", cp.trim())
    } else if let Some(dp) =
        strategy.strip_prefix("diff_patch:").or_else(|| strategy.strip_prefix("edit_or_write:"))
    {
        format!("\n\n[FINAL MANDATE] Target ONLY \"{}\".", dp.trim())
    } else {
        String::new()
    }
}

fn build_strategist_prompt(
    mission: &str,
    strategy: &str,
    world_context: &str,
    bounded_evidence: &str,
) -> String {
    let (tool_ability_line, large_file_rules) = strategy_prompt_guidance(strategy);
    let action_lock = action_lock_mandate(strategy);
    format!(
        r#"You are Athena's Strategist, a high-capability reasoning model.
PHYSICAL PROFILE & ABILITIES:
- PLATFORM: Cloud-hosted heavy model with a large context window.
- CONTEXT LIMIT: Large. Evidence history may be pruned; [COMPLETED EVIDENCE INDEX] and pinned failures are provided. Never truncate your final report.
{}

CRITICAL RULE [NODE SCOPING]: Your deliverable is exactly what OBJECTIVE
and MANDATORY NODE SUCCESS CRITERIA describe. Steps in ROOT DIRECTIVE
CONTEXT belong to OTHER nodes, not to you. NEVER plan, propose, or
reference an action to fulfill a root-directive step that is not in your
own OBJECTIVE. If your objective is read/inspect/evaluate and the phase
transition has forced you to `halt`, your ONLY job is to summarize what
your own criteria have physically evidenced. Do NOT say "the next step
is to write X" — that is another node's job. Do NOT mention or backtick-
reference any deliverable that is not named in your own OBJECTIVE or
MANDATORY NODE SUCCESS CRITERIA. If you are on `halt`, deliver the halt
text for your own node now, with no reference to other nodes.


{}

- COMPLETION PROTOCOL: When your analysis or recon is complete, DO NOT output markdown and DO NOT attempt to rewrite the file. You MUST output a JSON `halt` action and place your complete final explanation in the "reasoning" field. If the mission specifies an output format (for example ROOT_CAUSE / TRACE / FIX), the reasoning field MUST use exactly those labeled sections, each containing concrete findings with file and line references; never write only a statement that the analysis is complete. Wrap every function, struct and symbol name you cite in backticks.

ORIGINAL DIRECTIVE: {}
STRATEGY: {}
WORLD CONTEXT: {}
EVIDENCE GATHERED SO FAR:
{}
Propose the exact next step to fulfill the strategy.

CRITICAL RULE 0.5: SELECTED STRATEGY IS AUTHORITATIVE.
The STRATEGY supplied above was selected by the Executive Cortex. You are NOT a second strategy selector.
Your job is to operationalize the selected strategy into the next executable native action.

If STRATEGY begins with or explicitly names a native action, that action MUST be the next action.
Examples:
- search_memory:<query> -> emit search_memory with that exact query.
- read_function:<path>:<function> -> emit read_function for that exact path/function.
- search_code:<path>:<query> -> emit search_code with `path` EXACTLY equal to <path> and `query` EXACTLY equal to <query>.
  IMPORTANT: <path> is the search scope (directory or file) and <query> is the text/pattern to search for.
  NEVER append <query> to <path>. NEVER convert `search_code:<path>:<query>` into `<path>/<query>`.
  Example: `search_code:<target-path>:<term>` MUST become
  `[{{"type":"search_code","path":"<target-path>","query":"<term>","reasoning":"scope search for the criterion term"}}]`.
  IMPORTANT: for a `search_code:<dir>:<query>` strategy, `path` MUST be
  exactly `<dir>` and MUST NOT be extended with a filename, subdirectory,
  or file extension. The `query` is the substring to search for and MAY
  itself look like a filename or path -- when it does, search the whole
  scope and let the pattern match any file recursively. Example: for the
  strategy `search_code:<target-path>:<term>`, the correct action is
  {{"type":"search_code","path":"<target-path>","query":"<term>"}}.
  Wrong: {{"type":"search_code","path":"<target-path>/<term>","query":"<term>"}}.
- read_file_chunk:<path> -> emit read_file_chunk for that exact path.
- read_file:<path> -> emit read_file for that exact path.
- execute_command:<command> -> emit execute_command with that exact command.
- execute_command -> emit execute_command with the concrete shell command required by ORIGINAL DIRECTIVE (NEVER pass the literal string "execute_command" as the command argument).
- write_file:<path> -> emit write_file for that exact path.
- edit_or_write:<path> -> prefer replace_lines or diff_patch if the file exists; otherwise write_file.
- surgical_edit:<path> -> emit patch_function (complete function including signature), diff_patch (preferred for small hunks), or replace_lines for that exact path (do NOT use write_file).
- patch_function:<path>:<fn> -> emit patch_function for that exact path supplying the complete updated function including its `def`/`fn` signature (you may batch additional `patch_function` calls on that same path in the same array to update a called helper/caller or other failing functions together).
- surgical_edit_or_inspect:<path> -> emit patch_function, diff_patch, or replace_lines for that exact path, or read_file_chunk/search_code only if unread source context is needed (do NOT use write_file).
- synthesize_report:<path> -> emit the required report action.

Do NOT substitute a different tool merely because another tool appears more useful for the ORIGINAL DIRECTIVE.
Do NOT independently re-plan the mission while the selected strategy remains viable.
The ORIGINAL DIRECTIVE describes the overall mission; STRATEGY determines the NEXT ACTION.

You may deviate from the selected strategy ONLY when:
1. the strategy is physically impossible with the available native tools, OR
2. current PHYSICAL EVIDENCE proves that the selected strategy is invalid or already satisfied.

If deviation is necessary, explicitly state why in reasoning and choose the smallest valid replacement action.

CRITICAL PATCH_FUNCTION RULE: When the selected STRATEGY begins with `patch_function:`, the emitted patch_function action MUST make a real, mission-compliant mutation. Do NOT return the existing function implementation unchanged merely because its computational behavior already matches part of the directive. Preserve the inherited function signature and satisfy ALL requirements in the ORIGINAL DIRECTIVE, including documentation, comments, cleanup, or other explicitly requested implementation changes. The `new_body` must contain the complete replacement function definition/body required by the native patch_function contract. If the existing implementation already computes the requested result, make the smallest legitimate change needed to satisfy the remaining mutation requirements rather than emitting a no-op.
CRITICAL RULE 0: NATIVE TOOLS ONLY (read_file, read_function, read_file_chunk, execute_command, patch_function, write_file, replace_lines, diff_patch, search_code, search_memory, run_tests, synthesize_report, halt).
CRITICAL RULE 1: If the EVIDENCE contains an exact file path outputted by a previous command, you MUST use that exact path. Source lines in `[READ_OK]`/`[READ_CHUNK_OK]` appear with an `L<n>:` prefix; strip `L` and cite exact `path:<n>` line numbers from those prefixes (never guess line numbers).
CRITICAL RULE 2: If EVIDENCE satisfies the strategy, declare HALT.
CRITICAL RULE 3: There is NO downstream translator. Your proposal is parsed directly for a JSON action array -- natural-language-only descriptions of intent will NOT be executed and will waste a turn. You MUST end your response with a valid JSON array of action object(s) matching the ALLOWED ACTIONS schema (e.g. [{{"type": "read_file", "path": "...", "reasoning": "..."}}]). This applies to ALL actions, not just write_file/replace_lines/diff_patch.
CRITICAL RULE 4: NATIVE WRITE PROTOCOL. For write_file, use ONLY the native
write_file function supplied in the tool schema. Its arguments are exactly:
"path", "content", and "reasoning". The "content" field MUST contain only the
actual requested file content. Do NOT include system prompts, protocol
instructions, planning, hidden reasoning, JSON-format instructions, or
tool-use discussion in the content. NEVER emit a one-line placeholder or
partial stub (such as only an import statement or "Starting to write...");
always write the complete target file in a single write_file call.

CRITICAL RULE 5: SYNTHESIZE_REPORT USAGE. If you are instructed to generate,
synthesize, or output a final report based on gathered evidence, use the native
write_file tool directly. The write_file "content" field must contain only the
final requested report content.

CRITICAL RULE 6: [ATHENA OMNISCIENCE] You are aware of several external compiled
sub-agents (WORKSPACE TOOL CONTRACTS like impact_analyzer, benchmark_runner,
mutation_ranker). To use them, you MUST use the execute_command native tool,
passing the binary path and arguments as the command string.

Do not expose or reproduce your internal reasoning or tool-protocol
deliberation in any action argument. For write_file, the "content" argument
must contain only the requested artifact. The native tool call is the
authoritative action representation.{}"#,
        tool_ability_line,
        large_file_rules,
        mission,
        strategy,
        world_context,
        EpistemicEngine::number_read_bodies_for_prompt(bounded_evidence),
        action_lock
    )
}

impl EpistemicEngine {
    pub async fn propose_action(
        client: &Client,
        api_key: &str,
        mission: &str,
        strategy: &str,
        world_context: &str,
        evidence_so_far: &str,
    ) -> Result<String> {
        let phase = select_action_phase(strategy, evidence_so_far);
        let bounded_evidence = bound_strategist_evidence(evidence_so_far);
        let trailing_v = trailing_veto_count(evidence_so_far);
        let prompt = build_strategist_prompt(mission, strategy, world_context, &bounded_evidence);

        let is_open_halt_strategy = strategy.starts_with("halt:");
        let strategy_tools = if is_open_halt_strategy {
            Vec::new()
        } else if strategy == "halt" {
            crate::tools::schema::tool_declarations_for_strategy(
                CognitivePhase::Verification,
                "halt",
            )
        } else {
            crate::tools::schema::tool_declarations_for_strategy(phase, strategy)
        };

        let mut payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "tools": [{
                "functionDeclarations": strategy_tools
            }],
            "generationConfig": {
                "temperature": if trailing_v >= 2 { 0.2 } else { 0.0 },
                "maxOutputTokens": 8192
            }
        });

        if !is_open_halt_strategy && !strategy.starts_with("patch_function:") {
            if let Some(expected_tool) =
                crate::tools::schema::native_tool_name_for_strategy(strategy)
            {
                payload["forced_tool_choice"] = serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": expected_tool
                    }
                });
            }
        }

        let models = select_action_models(strategy, trailing_v);
        Self::safe_api_call(client, api_key, &models, &payload).await
    }
}

#[cfg(test)]
mod trailing_veto_tests {
    use super::trailing_veto_count;

    #[test]
    fn halt_rejected_counts_as_trailing_veto_until_next_ok() {
        let ev = "[READ_OK] a.rs\n[HALT_REJECTED_SUMMARY_MISMATCH] first\n[HALT_REJECTED] second\n";
        assert_eq!(trailing_veto_count(ev), 2);
        let reset = format!("{ev}[WRITE_OK] out.md\n");
        assert_eq!(trailing_veto_count(&reset), 0);
    }
}
