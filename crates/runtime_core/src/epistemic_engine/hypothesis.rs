use super::{sanitize_json_escapes, EpistemicEngine};
use anyhow::Result;
use nexus_strategy_algorithms::{DirectiveInputs, DirectiveStrategyCompiler};
use reqwest::Client;

impl EpistemicEngine {
    pub async fn generate_hypotheses(
        client: &Client,
        api_key: &str,
        problem: &str,
        world_context: &str,
        contract_signature: &str,
    ) -> Result<Vec<String>> {
        Self::generate_hypotheses_with_signature(
            client,
            api_key,
            problem,
            world_context,
            contract_signature,
        )
        .await
    }

    pub async fn generate_hypotheses_with_signature(
        client: &Client,
        api_key: &str,
        problem: &str,
        world_context: &str,
        contract_signature: &str,
    ) -> Result<Vec<String>> {
        // DETERMINISTIC-COMPILER SCOPING:
        //
        // task_manager.rs embeds the complete original directive under
        // "ROOT DIRECTIVE CONTEXT:" and lineage information under
        // "LINEAGE CONTEXT:". Those sections are background context for the
        // probabilistic model and are NOT this node's instructions.
        //
        // The deterministic compiler must operate only on the node-local
        // OBJECTIVE / ROLE / SUCCESS CRITERIA / COMPLETION RULE section.
        // Otherwise a later step such as "use write_file to create X" can
        // contaminate an earlier node whose actual objective is to clone or
        // inspect a repository.
        //
        // The full `problem` remains available below for the probabilistic
        // prompt, where the broader mission context is intentionally useful.
        let scoped_problem = Self::scope_to_node_instructions(problem);

        // EXPLICIT NATIVE TOOL CONTRACT:
        // If the original directive explicitly names SearchMemory, the
        // Executive Cortex must not reinterpret the mission as filesystem
        // exploration, code search, or host observation. Preserve the
        // directive's requested native operation as the authoritative strategy.
        let problem_lower = scoped_problem.to_lowercase();

        // Inline-analysis nodes (ANALYSIS_OK): the code is in the directive.
        // The only valid strategy is to deliver the answer via halt.
        if is_inline_analysis_hypothesis(scoped_problem) {
            return Ok(vec![
                "halt: the material to analyze is inline in the directive; deliver the complete written analysis in one halt action with no searches, reads, or commands".to_string(),
            ]);
        }

        let has_explicit_success_criterion = problem_lower.contains("search_memory_ok:")
            || problem_lower.contains("search_code_ok:")
            || problem_lower.contains("read_ok:")
            || problem_lower.contains("write_ok:")
            || problem_lower.contains("read_function_ok:")
            || problem_lower.contains("read_file_chunk_ok:")
            || problem_lower.contains("patch_function_ok:")
            || problem_lower.contains("diff_patch_ok:")
            || problem_lower.contains("replace_lines_ok:")
            || problem_lower.contains("cmd_ok")
            || problem_lower.contains("search_checked_ok:")
            || problem_lower.contains("dag_lineage_ok")
            || problem_lower.contains("node_objective_executed_and_verified");

        let search_memory_explicit = !has_explicit_success_criterion
            && (crate::completion_engine::any_word_unnegated(&problem_lower, &["searchmemory"])
                || crate::completion_engine::any_word_unnegated(
                    &problem_lower,
                    &["search_memory"],
                )
                || (crate::completion_engine::any_word_unnegated(&problem_lower, &["search"])
                    && crate::completion_engine::any_word_unnegated(&problem_lower, &["memory"])));

        let read_targets =
            crate::completion_engine::extract_all_named_targets(scoped_problem, "READ_OK:");

        let required_command = crate::completion_engine::extract_required_command(scoped_problem);

        let lineage_inherit_only =
            crate::completion_engine::is_lineage_inherit_only_objective(scoped_problem);

        let host_observation =
            crate::completion_engine::is_host_observation_objective(scoped_problem);

        let structural_analysis_target =
            crate::completion_engine::structural_analysis_target(scoped_problem)
                .filter(|_| !has_explicit_success_criterion);

        let directive_inputs = DirectiveInputs {
            problem: scoped_problem.to_string(),
            problem_lower: problem_lower.clone(),
            has_explicit_success_criterion,
            search_memory_explicit,
            structural_analysis_target,
            read_targets,
            required_command,
            lineage_inherit_only,
            host_observation,
        };

        let mut search_checked_strategies: Vec<String> =
            crate::completion_engine::extract_all_named_targets(
                scoped_problem,
                "SEARCH_CHECKED_OK:",
            )
            .into_iter()
            .filter_map(|t| {
                let t = t.trim();
                if t.is_empty() {
                    None
                } else if t.contains(':') {
                    Some(format!("search_code:{}", t))
                } else {
                    Some(format!("search_code:.:{}", t))
                }
            })
            .collect();

        if let Some(strategies) = DirectiveStrategyCompiler::compile(&directive_inputs) {
            if !search_checked_strategies.is_empty() {
                for s in strategies {
                    if !search_checked_strategies.contains(&s) {
                        search_checked_strategies.push(s);
                    }
                }
                return Ok(search_checked_strategies);
            }
            return Ok(strategies);
        }

        if !search_checked_strategies.is_empty() {
            return Ok(search_checked_strategies);
        }

        // Episodic recall: strategies that succeeded on similar past objectives.
        // No-op when the corpus is empty or the embedder is unreachable.
        let episodic_priors: String = match crate::episodic::suggest(
            client,
            "http://127.0.0.1:9380/v1/embeddings",
            scoped_problem,
            contract_signature,
            &crate::episodic::load_corpus(),
            3,
        )
        .await
        {
            Ok(v) if !v.is_empty() => {
                let hints: Vec<String> = v.into_iter().map(|(s, _)| format!("  - {s}")).collect();
                format!("\nEPISODIC PRIORS:\n{}\n", hints.join("\n"))
            }
            _ => String::new(),
        };

        // PROBABILISTIC-PROMPT SCOPING:
        //
        // The deterministic compiler above already operates on scoped_problem.
        // Everything past this point -- audit_guidance/analysis_guidance
        // detection and the LLM strategy-generation prompt itself -- must
        // ALSO see only this node's own instructions, not the full
        // combined_mission (which still carries every OTHER step of a
        // multi-step directive under ROOT DIRECTIVE CONTEXT). Without this,
        // a node whose deterministic strategy could not be derived (e.g.
        // extract_required_command failing to parse an unquoted "run
        // exactly: <cmd>" phrasing) falls through to the LLM, which then
        // sees the entire multi-step mission and invents one strategy per
        // overall mission step instead of per-node alternatives. Confirmed
        // root cause of the external repository-roadmap mission's task_1 oscillation:
        // task_1's own job was only the git clone, but its turn-1
        // hypothesis set included a `search_code` strategy (task_2's job)
        // and a `write_file` strategy (task_3's job), which then competed
        // with the real clone hypothesis turn after turn.
        //
        // Shadowing `problem` here scopes every remaining reference in this
        // function (audit_guidance, analysis_guidance, the prompt's
        // DIRECTIVE line, and the final "Execute directive: {}" fallback)
        // without editing each call site individually.
        let problem = scoped_problem;

        let audit_guidance = if problem_lower.contains("audit")
            || problem.to_lowercase().contains("vulnerabilit")
            || problem.to_lowercase().contains("security")
        {
            "\nCRITICAL RULE FOR SECURITY AUDITS: At least ONE strategy MUST be: execute_command 'nexus_ast_tool audit -p nexus_audit_target --ai-triage --auto-heal --generate-report'.\n"
        } else {
            ""
        };

        let analysis_guidance = if problem.to_lowercase().contains("analy")
            || problem.to_lowercase().contains("compar")
            || problem.to_lowercase().contains("dissect")
            || problem.to_lowercase().contains("investigat")
        {
            "\nCRITICAL RULE FOR CODE ANALYSIS / COMPARISON TASKS: Prefer read-only exploration strategies (read_file, search_code, or execute_command 'ls -R' / 'find') over 'cargo build' or 'cargo test'. Only propose a build or test command if the directive EXPLICITLY asks to build, run, or execute the code -- a request to analyze, compare, dissect, or investigate architecture does NOT require compiling it.\n"
        } else {
            ""
        };

        let prompt = format!(
            r#"You are AthenaFusionX. Analyze this directive.
DIRECTIVE: {problem}
WORLD CONTEXT: {world_context}{audit_guidance}{analysis_guidance}{episodic_priors}
CRITICAL RULE: If the directive explicitly tells you to execute a specific command, at least ONE of your strategies MUST be to simply execute that exact command.
Generate 3 distinct, actionable strategies. OUTPUT ONLY A JSON ARRAY OF STRINGS. No markdown."#
        );
        let payload = serde_json::json!({"contents": [{"role": "user", "parts": [{"text": prompt}]}], "generationConfig": { "temperature": 0.0, "maxOutputTokens": 8192 }});
        let models_default = match nexus_algorithms::Router::select("reasoning") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };
        let models = Self::env_model_cascade(&["NEXUS_STRATEGIST_MODEL"], models_default);
        let text = Self::safe_api_call(client, api_key, &models, &payload).await?;
        let clean_text = sanitize_json_escapes(&text);
        let stripped = Self::strip_thought_tags(&clean_text);
        let json_candidate = match (stripped.find('['), stripped.rfind(']')) {
            (Some(s), Some(e)) if e > s => &stripped[s..=e],
            _ => stripped.trim(),
        };

        if let Ok(hyps) = serde_json::from_str::<Vec<String>>(json_candidate) {
            let cleaned: Vec<String> =
                hyps.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if !cleaned.is_empty() {
                return Ok(cleaned);
            }
        }

        let lines: Vec<String> = stripped
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("```") && t != "[" && t != "]" && t != "],"
            })
            .map(|l| {
                let s = l
                    .trim()
                    .trim_start_matches(|c: char| {
                        c == '-'
                            || c == '*'
                            || c == '•'
                            || c.is_ascii_digit()
                            || c == '.'
                            || c == '>'
                    })
                    .trim()
                    .trim_end_matches(',')
                    .trim();
                let s = s
                    .strip_prefix('"')
                    .and_then(|r| r.strip_suffix('"'))
                    .or_else(|| s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
                    .unwrap_or(s)
                    .trim();
                s.to_string()
            })
            .filter(|l| !l.is_empty() && l.len() > 5)
            .take(3)
            .collect();

        if !lines.is_empty() {
            Ok(lines)
        } else {
            Ok(vec![format!("Execute directive: {}", problem)])
        }
    }
}

pub(crate) fn is_inline_analysis_hypothesis(scoped_problem: &str) -> bool {
    let has_inline_code = scoped_problem.contains("fn ")
        || scoped_problem.contains("```")
        || scoped_problem.contains("struct ")
        || scoped_problem.contains("enum ")
        || scoped_problem.contains("impl ");
    let has_tool_criterion = scoped_problem.contains("READ_OK:")
        || scoped_problem.contains("SEARCH_CODE_OK:")
        || scoped_problem.contains("SEARCH_CHECKED_OK:")
        || scoped_problem.contains("WRITE_OK:")
        || scoped_problem.contains("PATCH_FUNCTION_OK:")
        || scoped_problem.contains("DIFF_PATCH_OK:")
        || scoped_problem.contains("REPLACE_LINES_OK:");
    scoped_problem.contains("ANALYSIS_OK") && has_inline_code && !has_tool_criterion
}
