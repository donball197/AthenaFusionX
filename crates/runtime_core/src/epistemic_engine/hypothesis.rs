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
        // DETERMINISTIC-COMPILER SCOPING: operate only on node-local instructions.
        let scoped_problem = Self::scope_to_node_instructions(problem);
        if let Some(strategies) = try_compile_deterministic_hypotheses(scoped_problem) {
            return Ok(strategies);
        }

        let episodic_priors =
            fetch_episodic_priors(client, scoped_problem, contract_signature).await;
        let prompt = build_hypothesis_prompt(scoped_problem, world_context, &episodic_priors);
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
        Ok(parse_hypothesis_response(&stripped, scoped_problem))
    }
}

pub(crate) fn is_inline_analysis_hypothesis(scoped_problem: &str) -> bool {
    let has_inline_code = scoped_problem.contains("fn ")
        || scoped_problem.contains("```")
        || scoped_problem.contains("struct ")
        || scoped_problem.contains("enum ")
        || scoped_problem.contains("impl ");
    let has_tool_criterion = scoped_problem.contains("READ_OK:")
        || scoped_problem.contains("READ_FULL_OK:")
        || scoped_problem.contains("SEARCH_CODE_OK:")
        || scoped_problem.contains("SEARCH_CHECKED_OK:")
        || scoped_problem.contains("WRITE_OK:")
        || scoped_problem.contains("PATCH_FUNCTION_OK:")
        || scoped_problem.contains("DIFF_PATCH_OK:")
        || scoped_problem.contains("REPLACE_LINES_OK:");
    scoped_problem.contains("ANALYSIS_OK") && has_inline_code && !has_tool_criterion
}

fn has_explicit_success_marker(problem_lower: &str) -> bool {
    problem_lower.contains("search_memory_ok:")
        || problem_lower.contains("search_code_ok:")
        || problem_lower.contains("read_ok:")
        || problem_lower.contains("read_full_ok:")
        || problem_lower.contains("write_ok:")
        || problem_lower.contains("read_function_ok:")
        || problem_lower.contains("read_file_chunk_ok:")
        || problem_lower.contains("patch_function_ok:")
        || problem_lower.contains("diff_patch_ok:")
        || problem_lower.contains("replace_lines_ok:")
        || problem_lower.contains("cmd_ok")
        || problem_lower.contains("search_checked_ok:")
        || problem_lower.contains("dag_lineage_ok")
        || problem_lower.contains("node_objective_executed_and_verified")
}

fn try_compile_deterministic_hypotheses(scoped_problem: &str) -> Option<Vec<String>> {
    if is_inline_analysis_hypothesis(scoped_problem) {
        return Some(vec![
            "halt: the material to analyze is inline in the directive; deliver the complete written analysis in one halt action with no searches, reads, or commands".to_string(),
        ]);
    }

    let problem_lower = scoped_problem.to_lowercase();
    let has_explicit_success_criterion = has_explicit_success_marker(&problem_lower);
    let search_memory_explicit = !has_explicit_success_criterion
        && (crate::completion_engine::any_word_unnegated(&problem_lower, &["searchmemory"])
            || crate::completion_engine::any_word_unnegated(&problem_lower, &["search_memory"])
            || (crate::completion_engine::any_word_unnegated(&problem_lower, &["search"])
                && crate::completion_engine::any_word_unnegated(&problem_lower, &["memory"])));

    let directive_inputs = DirectiveInputs {
        problem: scoped_problem.to_string(),
        problem_lower,
        has_explicit_success_criterion,
        search_memory_explicit,
        structural_analysis_target: crate::completion_engine::structural_analysis_target(
            scoped_problem,
        )
        .filter(|_| !has_explicit_success_criterion),
        read_targets: {
            let mut targets = crate::completion_engine::extract_all_named_targets(
                scoped_problem,
                "READ_FULL_OK:",
            );
            for t in crate::completion_engine::extract_all_named_targets(scoped_problem, "READ_OK:")
            {
                if !targets.iter().any(|existing| existing == &t) {
                    targets.push(t);
                }
            }
            targets
        },
        required_command: crate::completion_engine::extract_required_command(scoped_problem),
        lineage_inherit_only: crate::completion_engine::is_lineage_inherit_only_objective(
            scoped_problem,
        ),
        host_observation: crate::completion_engine::is_host_observation_objective(scoped_problem),
    };

    let mut search_checked_strategies: Vec<String> =
        crate::completion_engine::extract_all_named_targets(scoped_problem, "SEARCH_CHECKED_OK:")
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
            return Some(search_checked_strategies);
        }
        return Some(strategies);
    }

    if !search_checked_strategies.is_empty() {
        return Some(search_checked_strategies);
    }
    None
}

async fn fetch_episodic_priors(
    client: &Client,
    scoped_problem: &str,
    contract_signature: &str,
) -> String {
    match crate::episodic::suggest(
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
    }
}

fn build_hypothesis_prompt(problem: &str, world_context: &str, episodic_priors: &str) -> String {
    let lower = problem.to_lowercase();
    let audit_guidance = if lower.contains("audit")
        || lower.contains("vulnerabilit")
        || lower.contains("security")
    {
        "\nCRITICAL RULE FOR SECURITY AUDITS: At least ONE strategy MUST be: execute_command 'nexus_ast_tool audit -p nexus_audit_target --ai-triage --auto-heal --generate-report'.\n"
    } else {
        ""
    };
    let analysis_guidance = if lower.contains("analy")
        || lower.contains("compar")
        || lower.contains("dissect")
        || lower.contains("investigat")
    {
        "\nCRITICAL RULE FOR CODE ANALYSIS / COMPARISON TASKS: Prefer read-only exploration strategies (read_file, search_code, or execute_command 'ls -R' / 'find') over 'cargo build' or 'cargo test'. Only propose a build or test command if the directive EXPLICITLY asks to build, run, or execute the code -- a request to analyze, compare, dissect, or investigate architecture does NOT require compiling it.\n"
    } else {
        ""
    };
    format!(
        r#"You are AthenaFusionX. Analyze this directive.
DIRECTIVE: {problem}
WORLD CONTEXT: {world_context}{audit_guidance}{analysis_guidance}{episodic_priors}
CRITICAL RULE: If the directive explicitly tells you to execute a specific command, at least ONE of your strategies MUST be to simply execute that exact command.
Generate 3 distinct, actionable strategies. OUTPUT ONLY A JSON ARRAY OF STRINGS. No markdown."#
    )
}

fn parse_hypothesis_response(stripped: &str, problem: &str) -> Vec<String> {
    let json_candidate = match (stripped.find('['), stripped.rfind(']')) {
        (Some(s), Some(e)) if e > s => &stripped[s..=e],
        _ => stripped.trim(),
    };

    if let Ok(hyps) = serde_json::from_str::<Vec<String>>(json_candidate) {
        let cleaned: Vec<String> =
            hyps.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if !cleaned.is_empty() {
            return cleaned;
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
                    c == '-' || c == '*' || c == '•' || c.is_ascii_digit() || c == '.' || c == '>'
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
        lines
    } else {
        vec![format!("Execute directive: {}", problem)]
    }
}
