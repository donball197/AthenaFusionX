use super::path_safety::{resolve_workspace_root, resolve_write_path_in, sanitize};
use super::write_sanitize::{
    maybe_injected_source, py_syntax_error_for_edit, sanitize_python_write_source,
    strip_code_wrapper, validate_python_write_source,
};
use super::RoboticExecutor;
use crate::distributed_scheduler::DistributedScheduler;
use crate::memory_cortex::MemoryCortex;
use anyhow::{anyhow, Result};
use nexus_substrate::taint::TaintLabel;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl RoboticExecutor {
    pub(crate) async fn verify_diff_patch_noop(
        &self,
        path: &str,
        search: &str,
        replace: &str,
    ) -> Result<Option<String>> {
        let safe_path = sanitize(path)?;
        let original = tokio::fs::read_to_string(&safe_path).await?;
        let stripped_search = crate::diff::strip_view_prefixes(search);
        let stripped_replace = crate::diff::strip_view_prefixes(replace);
        let matched = crate::diff::DiffEngine::apply_allowing_noop(&original, search, replace)
            .or_else(|e| {
                if stripped_search != search || stripped_replace != replace {
                    crate::diff::DiffEngine::apply_allowing_noop(
                        &original,
                        &stripped_search,
                        &stripped_replace,
                    )
                } else {
                    Err(e)
                }
            })?;
        Ok((!matched.1).then(|| {
            format!("[PATCH_IDEMPOTENT_OK] {}:diff_patch\nDiffPatch already satisfied; file left unchanged.", path)
        }))
    }

    pub(super) async fn execute_diff_patch(
        &mut self,
        path: String,
        search: String,
        replace: String,
        memory: Arc<MemoryCortex>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        let safe_path = sanitize(&path)?;
        let original = tokio::fs::read_to_string(&safe_path).await?;

        // Already-satisfied DiffPatch → success (prevents the a4 reject/stuck loop).
        // If the file already contains the desired end state, treat it as
        // DIFF_PATCH_OK so the contract can advance instead of rejecting.
        if let Ok(Some(noop_msg)) = self
            .verify_diff_patch_noop(&path, &search, &replace)
            .await
        {
            return Ok(noop_msg.replacen(
                "[PATCH_IDEMPOTENT_OK]",
                "[DIFF_PATCH_OK]",
                1,
            ));
        }

        let stripped_search = crate::diff::strip_view_prefixes(&search);
        let stripped_replace = crate::diff::strip_view_prefixes(&replace);
        let applied = crate::diff::DiffEngine::apply(&original, &search, &replace).or_else(|e| {
            if stripped_search != search || stripped_replace != replace {
                crate::diff::DiffEngine::apply(&original, &stripped_search, &stripped_replace)
            } else {
                Err(e)
            }
        });
        let patched = match applied {
            Ok(p) => p,
            Err(e) => {
                let search_lines: Vec<&str> =
                    search.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
                let source_lines: Vec<&str> = original.lines().collect();
                let mut ctx = String::new();
                let win_len = search_lines.len().max(1);
                let mut best_match: Option<(usize, usize)> = None;
                let is_trivial = |s: &str| {
                    matches!(
                        s,
                        "}" | "{" | "};" | ");" | ")" | "(" | "else {" | "break;" | "continue;"
                    )
                };
                let has_nontrivial = search_lines.iter().any(|l| !is_trivial(l));
                for (i, src_line) in source_lines.iter().enumerate() {
                    let src_trimmed = src_line.trim();
                    if (!has_nontrivial || !is_trivial(src_trimmed))
                        && search_lines.contains(&src_trimmed)
                    {
                        let win_end = (i + win_len + 4).min(source_lines.len());
                        let score: usize = source_lines[i..win_end]
                            .iter()
                            .map(|l| l.trim())
                            .filter(|l| {
                                (!has_nontrivial || !is_trivial(l)) && search_lines.contains(l)
                            })
                            .map(|l| l.len().min(80))
                            .sum();
                        if best_match.is_none_or(|(_, best)| score > best) {
                            best_match = Some((i, score));
                        }
                    }
                }
                if let Some((best_i, _)) = best_match {
                    let start = best_i.saturating_sub(10);
                    let end = (best_i + win_len + 10).min(source_lines.len());
                    for (j, l) in source_lines[start..end].iter().enumerate() {
                        ctx.push_str(&format!("{:4} | {}\n", start + j + 1, l));
                    }
                }
                if ctx.is_empty() {
                    let end = 30.min(source_lines.len());
                    for (j, l) in source_lines[..end].iter().enumerate() {
                        ctx.push_str(&format!("{:4} | {}\n", j + 1, l));
                    }
                }
                return Ok(format!(
                    "[DIFF_PATCH_REJECTED] {} NOT applied (file unchanged): {}\n\n[CURRENT_FILE_STATE]\n{}\nSearch block failed to match. Copy the code WITHOUT the `NNNN | ` line-number gutter, or use `replace_lines` with the line numbers shown above.",
                    path, e, ctx
                ));
            }
        };
        if safe_path.extension().and_then(|e| e.to_str()) == Some("py")
            && py_syntax_error_for_edit(&original).await.is_none()
        {
            if let Some(err) = py_syntax_error_for_edit(&patched).await {
                let source_lines: Vec<&str> = original.lines().collect();
                let patched_lines: Vec<&str> = patched.lines().collect();
                let diff_i = source_lines
                    .iter()
                    .zip(patched_lines.iter())
                    .position(|(a, b)| a != b)
                    .unwrap_or_else(|| source_lines.len().min(patched_lines.len()));
                let lo = diff_i.saturating_sub(6);
                let hi = (diff_i + 12).min(source_lines.len());
                let mut ctx = String::new();
                for (j, l) in source_lines[lo..hi].iter().enumerate() {
                    ctx.push_str(&format!("{:4} | {}\n", lo + j + 1, l));
                }
                return Ok(format!(
                    "[DIFF_PATCH_REJECTED] {} NOT applied (file unchanged): result would not parse as Python: {}\n\n[CURRENT_FILE_STATE]\n{}",
                    path, err, ctx
                ));
            }
        }
        crate::cortical::stub_gate::write(&safe_path, &patched).await?;
        dist.broadcast_file_shift(&path, "diff_patch");
        *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();

        let snippet: String = patched.chars().take(4000).collect();
        let emb = nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet).await.ok();
        let _ = memory
            .store_memory_with_episode(
                "DiffPatch",
                &path,
                &patched,
                TaintLabel::MUTATED,
                emb,
                &self.episode,
            )
            .await;

        Ok(format!("[DIFF_PATCH_OK] Applied changes to {}", path))
    }

    pub(super) async fn execute_synthesize_report(
        &mut self,
        output_path: String,
        source_files: Vec<String>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        if source_files.is_empty() {
            return Err(anyhow::anyhow!("SynthesizeReport requires at least one source file"));
        }
        let mut combined_context = String::new();
        let mut local_evidence = String::new();
        let mut missing_sources = Vec::new();
        for file in &source_files {
            match sanitize(file) {
                Ok(safe_p) => match tokio::fs::read_to_string(&safe_p).await {
                    Ok(content) => {
                        combined_context
                            .push_str(&format!("\n--- FILE: {} ---\n{}\n", file, content));
                        local_evidence.push_str(&format!(
                            "[READ_OK] {}\nFULL FILE CONTENT:\n{}\n",
                            file, content
                        ));
                    }
                    Err(e) => missing_sources.push(format!("{} ({})", file, e)),
                },
                Err(e) => missing_sources.push(format!("{} ({})", file, e)),
            }
        }
        if !missing_sources.is_empty() {
            return Err(anyhow::anyhow!(
                "SynthesizeReport aborted: unreadable source file(s): {}",
                missing_sources.join(", ")
            ));
        }

        let prompt = format!("You are a Synthesis Subagent. Analyze the following source code files and output a comprehensive architectural markdown report. DO NOT output JSON. Output raw markdown only.\n\nFILES:\n{}", combined_context);

        let payload = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": { "temperature": 0.2, "maxOutputTokens": 8192 }
        });

        let models = match nexus_algorithms::Router::select("synthesize") {
            Some(nexus_algorithms::ModelTier::Heavy) => crate::model_config::get_heavy_models(),
            Some(nexus_algorithms::ModelTier::Light) => crate::model_config::get_light_models(),
            Some(nexus_algorithms::ModelTier::Planner) => crate::model_config::get_planner_models(),
            None => crate::model_config::get_heavy_models(),
        };

        static HTTP_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = HTTP_CLIENT.get_or_init(reqwest::Client::new);

        match crate::epistemic_engine::EpistemicEngine::safe_api_call(
            client,
            &self.api_key,
            &models,
            &payload,
        )
        .await
        {
            Ok(markdown) => {
                if markdown.trim().is_empty() {
                    return Err(anyhow::anyhow!("Synthesis Failed: model returned empty output"));
                }
                let unverified = crate::cortical::halt_claims::write_report_unverified_symbols(
                    &output_path,
                    &markdown,
                    &local_evidence,
                    "",
                    false,
                );
                if !unverified.is_empty() {
                    return Err(anyhow::anyhow!(
                        "Synthesis rejected: report cites unverified symbol(s): {}",
                        unverified.join(", ")
                    ));
                }
                let absences = crate::cortical::halt_claims::write_report_unsupported_absences(
                    &output_path,
                    &markdown,
                    &local_evidence,
                );
                if !absences.is_empty() {
                    return Err(anyhow::anyhow!(
                        "Synthesis rejected: report makes unsupported absence claim(s): {}",
                        absences.join(", ")
                    ));
                }
                let workspace_root = resolve_workspace_root()?;
                let safe_path = resolve_write_path_in(&workspace_root, &output_path)?;

                if let Some(parent) = safe_path.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                crate::cortical::stub_gate::write(&safe_path, markdown).await?;
                dist.broadcast_file_shift(&output_path, "synthesize_report");
                *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();
                Ok(format!(
                    "[WRITE_OK] {}\nSuccessfully synthesized and wrote report to {}",
                    output_path, output_path
                ))
            }
            Err(e) => Err(anyhow::anyhow!("Synthesis Failed: {}", e)),
        }
    }

    pub(super) async fn execute_replace_lines(
        &mut self,
        path: String,
        start_line: usize,
        end_line: usize,
        replacement: String,
    ) -> Result<String> {
        let safe_path = sanitize(&path)?;
        let content = tokio::fs::read_to_string(&safe_path).await?;
        let lines: Vec<&str> = content.split('\n').collect();
        let start_idx = start_line.saturating_sub(1);
        let end_idx = end_line.saturating_sub(1);

        if start_idx > lines.len() || start_idx > end_idx {
            return Err(anyhow::anyhow!("Invalid line range for replacement"));
        }
        let end_idx_actual = std::cmp::min(end_idx, lines.len().saturating_sub(1));

        let before = lines[..start_idx].to_vec();
        let after = if end_idx_actual + 1 < lines.len() {
            lines[end_idx_actual + 1..].to_vec()
        } else {
            vec![]
        };

        let mut new_lines = before.clone();
        new_lines.push(replacement.as_str());
        new_lines.extend(after.iter().copied());

        let mut new_content = new_lines.join("\n");
        if safe_path.extension().and_then(|e| e.to_str()) == Some("py")
            && py_syntax_error_for_edit(&content).await.is_none()
        {
            let mut py_err = None;
            let trimmed_repl = replacement.trim_start();
            let top_level_decl = trimmed_repl.starts_with("def ")
                || trimmed_repl.starts_with("async def ")
                || trimmed_repl.starts_with("class ")
                || trimmed_repl.starts_with("import ")
                || trimmed_repl.starts_with("from ")
                || trimmed_repl.starts_with('@');
            if start_idx == end_idx_actual
                && !replacement.contains('\n')
                && !replacement.starts_with(char::is_whitespace)
                && !trimmed_repl.is_empty()
                && !top_level_decl
            {
                let orig_indent: String =
                    lines[start_idx].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
                if !orig_indent.is_empty() {
                    let indented_line = format!("{}{}", orig_indent, replacement);
                    let mut indented_lines = before.clone();
                    indented_lines.push(indented_line.as_str());
                    indented_lines.extend(after.iter().copied());
                    let candidate = indented_lines.join("\n");
                    if py_syntax_error_for_edit(&candidate).await.is_none() {
                        new_content = candidate;
                    } else {
                        py_err = py_syntax_error_for_edit(&new_content).await;
                    }
                } else {
                    py_err = py_syntax_error_for_edit(&new_content).await;
                }
            } else {
                py_err = py_syntax_error_for_edit(&new_content).await;
            }
            if let Some(err) = py_err {
                let lo = start_idx.saturating_sub(4);
                let hi = std::cmp::min(end_idx_actual + 4, lines.len());
                let ctx: Vec<String> =
                    (lo..hi).map(|i| format!("{:>5}| {}", i + 1, lines[i])).collect();
                return Ok(format!(
                    "[REPLACE_LINES_REJECTED] {} lines {}-{} NOT applied (file unchanged): result would not parse as Python: {}\nCurrent file lines {}-{} (exact; any earlier edit shifts numbers):\n{}",
                    path, start_line, end_line, err, lo + 1, hi, ctx.join("\n")
                ));
            }
        }
        let current = tokio::fs::read_to_string(&safe_path).await.unwrap_or_default();
        if current.trim_end() == new_content.trim_end() {
            return Ok(format!(
                "[REPLACE_LINES_REJECTED] {} NOT applied (file unchanged): replacement is identical to existing content.",
                path
            ));
        }
        crate::cortical::stub_gate::write(&safe_path, new_content).await?;
        *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();
        Ok(format!("[REPLACE_LINES_OK] Replaced lines {}-{} in {}", start_line, end_line, path))
    }

    pub(super) async fn execute_atomic_patch(
        &mut self,
        patches: Vec<crate::agent_protocol::FilePatch>,
        memory: Arc<MemoryCortex>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        // Stage and validate all edits in memory before touching disk.
        let mut staged: std::collections::HashMap<PathBuf, (String, String, String)> =
            std::collections::HashMap::new();
        let mut order: Vec<PathBuf> = Vec::new();
        for patch in patches {
            let safe_path = sanitize(&patch.path)?;
            if !staged.contains_key(&safe_path) {
                let original = tokio::fs::read_to_string(&safe_path).await?;
                order.push(safe_path.clone());
                staged.insert(safe_path.clone(), (patch.path.clone(), original.clone(), original));
            }
            let (_, _, current) = staged.get_mut(&safe_path).unwrap();
            let next = crate::diff::DiffEngine::apply(current, &patch.search, &patch.replace)?;
            *current = next;
        }
        for safe_path in &order {
            let (disp, original, current) = &staged[safe_path];
            if safe_path.extension().and_then(|e| e.to_str()) == Some("py")
                && py_syntax_error_for_edit(original).await.is_none()
            {
                if let Some(err) = py_syntax_error_for_edit(current).await {
                    return Ok(format!(
                        "[DIFF_PATCH_REJECTED] AtomicPatch NOT applied (no files modified): {} would not parse as Python: {}",
                        disp, err
                    ));
                }
            }
        }
        let mut written: Vec<(PathBuf, String)> = Vec::new();
        let mut patched_files = Vec::new();
        for safe_path in &order {
            let (disp, original, current) = &staged[safe_path];
            if current == original {
                continue;
            }
            if let Err(e) = crate::cortical::stub_gate::write(safe_path, current).await {
                for (wp, orig_content) in written.iter().rev() {
                    let _ = tokio::fs::write(wp, orig_content).await;
                }
                if !written.is_empty() {
                    *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();
                }
                return Err(e.into());
            }
            written.push((safe_path.clone(), original.clone()));
            patched_files.push(disp.clone());
        }
        if !written.is_empty() {
            *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();
            for (safe_path, _) in &written {
                let (disp, _, current) = &staged[safe_path];
                dist.broadcast_file_shift(disp, "atomic_patch");
                let snippet: String = current.chars().take(4000).collect();
                let emb = nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet)
                    .await
                    .ok();
                let _ = memory
                    .store_memory_with_episode(
                        "AtomicPatch",
                        disp,
                        current,
                        TaintLabel::MUTATED,
                        emb,
                        &self.episode,
                    )
                    .await;
            }
        }
        Ok(format!(
            "[ATOMIC_PATCH_OK] Successfully patched {} files: {:?}",
            patched_files.len(),
            patched_files
        ))
    }

    pub(super) async fn execute_write_file(
        &mut self,
        path: String,
        content: String,
        memory: Arc<MemoryCortex>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        // Validate the final content at the physical write boundary.
        // Strategist/coder checks may have run before this content existed.
        let content = if Path::new(&path)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("py"))
            .unwrap_or(false)
        {
            let sanitized = sanitize_python_write_source(&content);
            validate_python_write_source(&path, &sanitized).await?;
            sanitized
        } else {
            strip_code_wrapper(&path, content)
        };

        let workspace_root = resolve_workspace_root()?;
        let safe_path = resolve_write_path_in(&workspace_root, &path)?;

        if let Ok(existing) = tokio::fs::read_to_string(&safe_path).await {
            if existing == content {
                return Ok(format!("[WRITE_NOOP] {} -- content identical to existing file", path));
            }
        }
        if let Some(parent) = safe_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        crate::cortical::stub_gate::write(&safe_path, &content).await?;
        dist.broadcast_file_shift(&path, "write_file");
        *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();

        let snippet: String = content.chars().take(4000).collect();
        let emb = nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet).await.ok();
        let _ = memory
            .store_memory_with_episode(
                "WriteFile",
                &path,
                &content,
                TaintLabel::MUTATED,
                emb,
                &self.episode,
            )
            .await;

        Ok(format!("[WRITE_OK] {}", path))
    }

    pub(super) async fn execute_patch_function(
        &mut self,
        path: String,
        function_name: String,
        new_body: String,
        memory: Arc<MemoryCortex>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        let safe_path = sanitize(&path)?;

        // Use the path-aware structural mutation directly. This is
        // the same AST mutation path used by nexus_ast_tool itself.
        let source = tokio::fs::read_to_string(&safe_path).await?;

        let patched_res: anyhow::Result<String> = {
            #[cfg(feature = "ast-mutation")]
            {
                nexus_ast_tool::mutation::ReplaceFunctionBody::apply_for_path(
                    &safe_path,
                    &source,
                    &function_name,
                    &new_body,
                )
                .map_err(|e| anyhow!("PatchFunction failed for '{}': {}", function_name, e))
            }
            #[cfg(not(feature = "ast-mutation"))]
            {
                let _ = (&safe_path, &source, &function_name, &new_body);
                Err(anyhow!("PatchFunction requires ast-mutation feature"))
            }
        };
        let patched = patched_res?;

        // The requested patch is already physically satisfied.
        // This is success, but it is NOT a mutation: do not rewrite
        // the file, broadcast a file shift, invalidate the action
        // cache, or record a new TaintLabel::MUTATED memory.
        if patched == source {
            return Ok(format!(
                "[PATCH_IDEMPOTENT_OK] {}:{}\nPatchFunction already satisfied; source unchanged.",
                path, function_name
            ));
        }

        // Optional one-shot fault injection (test-only, env-gated).
        let final_source =
            match maybe_injected_source(&safe_path, &patched, &function_name, &new_body) {
                Some(corrupted) => corrupted,
                None => patched,
            };

        crate::cortical::stub_gate::write(&safe_path, &final_source).await?;
        dist.broadcast_file_shift(&path, "patch_function");
        *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();

        let snippet: String = final_source.chars().take(4000).collect();
        let emb = nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet).await.ok();
        let _ = memory
            .store_memory_with_episode(
                "PatchFunction",
                &path,
                &final_source,
                TaintLabel::MUTATED,
                emb,
                &self.episode,
            )
            .await;

        Ok(format!(
            "[PATCH_FUNCTION_OK] {}:{}\nUpdated function '{}' in {}",
            path, function_name, function_name, path
        ))
    }

    pub(super) async fn execute_patch_file(
        &mut self,
        path: String,
        target: String,
        replacement: String,
        memory: Arc<MemoryCortex>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        if target.is_empty() {
            return Err(anyhow!("PatchFile target string must not be empty"));
        }
        let safe_path = sanitize(&path)?;
        let file_content = tokio::fs::read_to_string(&safe_path)
            .await
            .map_err(|e| anyhow!("Failed to read file: {}", e))?;
        let match_count = file_content.matches(&target).count();
        if match_count == 0 {
            return Err(anyhow!("Target string not found in file: {}", target));
        }
        if match_count > 1 {
            return Err(anyhow!(
                "Target string matched {} times in {} (must be unique; include more context)",
                match_count,
                path
            ));
        }
        let new_content = file_content.replacen(&target, &replacement, 1);
        if new_content == file_content {
            return Ok(format!("[WRITE_NOOP] {} -- patch produced no change", path));
        }
        if safe_path.extension().and_then(|e| e.to_str()) == Some("py")
            && py_syntax_error_for_edit(&file_content).await.is_none()
        {
            if let Some(err) = py_syntax_error_for_edit(&new_content).await {
                return Ok(format!(
                    "[DIFF_PATCH_REJECTED] {} NOT applied (file unchanged): result would not parse as Python: {}",
                    path, err
                ));
            }
        }
        crate::cortical::stub_gate::write(&safe_path, &new_content)
            .await
            .map_err(|e| anyhow!("Failed to write file: {}", e))?;
        dist.broadcast_file_shift(&path, "patch_file");
        *self.action_cache.lock().await = crate::memory_cortex::ActionCache::new();
        let snippet: String = new_content.chars().take(4000).collect();
        let emb = nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet).await.ok();
        let _ = memory
            .store_memory_with_episode(
                "PatchFile",
                &path,
                &new_content,
                TaintLabel::MUTATED,
                emb,
                &self.episode,
            )
            .await;
        Ok(format!("[DIFF_PATCH_OK] Applied changes to {}", path))
    }
}
