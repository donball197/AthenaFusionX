use super::path_safety::{sanitize, validate_search_query};
use super::RoboticExecutor;
use crate::memory_cortex::MemoryCortex;
use anyhow::{anyhow, Result};
use nexus_substrate::taint::TaintLabel;
use std::path::PathBuf;
use std::sync::Arc;

impl RoboticExecutor {
    pub(super) async fn execute_search_code(&self, path: String, query: String) -> Result<String> {
        validate_search_query(&query)?;

        let safe_path =
            if path.trim().is_empty() { PathBuf::from("crates") } else { sanitize(&path)? };

        let p_str = safe_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("SEARCH_FAILED: search path is not valid UTF-8"))?;

        let is_workspace_root = p_str == "crates"
            || p_str == "bins"
            || p_str.starts_with("crates/")
            || p_str.starts_with("bins/");

        let run_argv = |program: &str, args: &[&str]| -> Result<String> {
            match crate::podman::PodmanShield::execute_argv(program, args) {
                Ok(o) => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
                Err(e) => {
                    let s = e.to_string();
                    if s.contains("Command failed with status: exit status: 1\n") {
                        return Ok(String::new());
                    }
                    Err(anyhow::anyhow!("{}", s))
                }
            }
        };

        let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let searching_vendor = p_str == "vendor"
            || p_str.starts_with("vendor/")
            || p_str.contains("/vendor/")
            || p_str.ends_with("/vendor");
        let searching_root =
            safe_path == workspace_root || path.trim() == "." || path.trim() == "./";

        let mut rg_args: Vec<&str> = Vec::new();
        if is_workspace_root {
            rg_args.extend_from_slice(&["--type", "rust"]);
        }
        rg_args.extend_from_slice(&[
            "--glob=!.git/**",
            "--glob=!.nexus_debug/**",
            "--glob=!**/target/**",
            "--glob=!.venv/**",
            "--glob=!.nexus_venv/**",
            "--glob=!.patch_backups/**",
            "--glob=!**/.zig-cache/**",
            "--glob=!.surgical_backup/**",
            "--glob=!.nexus/**",
            "--glob=!.lazarus/**",
            "--glob=!node_modules/**",
            "--glob=!.fastembed_cache/**",
            "--glob=!.nexus_ast/**",
            "--glob=!audit_out/**",
            "--glob=!repository_analysis/**",
            "--glob=!.nexus_snapshots.json",
            "--glob=!active_workspace_signatures.txt",
            "--glob=!*.log",
            "--glob=!*.bak*",
            "--glob=!*tokenizer*.json",
        ]);
        if searching_root && !searching_vendor {
            rg_args.extend_from_slice(&[
                "--glob=!vendor/**",
                "--glob=!nexus_audit_target/**",
                "--glob=!**/tests/fixtures/**",
            ]);
        }
        rg_args.extend_from_slice(&[
            "-n",
            "-H",
            "-C",
            "2",
            "-i",
            "-F",
            "-e",
            query.as_str(),
            p_str,
        ]);

        let mut grep_args: Vec<&str> = vec!["-rnH", "-C", "2"];
        if is_workspace_root {
            grep_args.push("--include=*.rs");
        }
        grep_args.extend_from_slice(&[
            "--exclude-dir=.git",
            "--exclude-dir=.nexus_debug",
            "--exclude-dir=target",
            "--exclude-dir=.venv",
            "--exclude-dir=.nexus_venv",
            "--exclude-dir=.patch_backups",
            "--exclude-dir=.zig-cache",
            "--exclude-dir=.surgical_backup",
            "--exclude-dir=.nexus",
            "--exclude-dir=.lazarus",
            "--exclude-dir=node_modules",
            "--exclude-dir=.fastembed_cache",
            "--exclude-dir=.nexus_ast",
            "--exclude-dir=audit_out",
            "--exclude-dir=repository_analysis",
            "--exclude=.nexus_snapshots.json",
            "--exclude=active_workspace_signatures.txt",
            "--exclude=*.log",
            "--exclude=*.bak*",
            "--exclude=*tokenizer*.json",
        ]);
        if searching_root && !searching_vendor {
            grep_args.extend_from_slice(&[
                "--exclude-dir=vendor",
                "--exclude-dir=nexus_audit_target",
                "--exclude-dir=fixtures",
            ]);
        }
        grep_args.extend_from_slice(&["-iF", "-e", query.as_str(), p_str]);

        let rg_out = run_argv("rg", &rg_args).unwrap_or_default();
        let stdout = if !rg_out.is_empty() {
            rg_out
        } else {
            match run_argv("grep", &grep_args) {
                Ok(s) if s.is_empty() => {
                    return Ok(format!(
                        "[SEARCH_CODE_OK] Path: {} | Query: '{}'\nNo code matches found in specified path.",
                        p_str, query
                    ));
                }
                Ok(s) => s,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "SEARCH_FAILED path={} query={:?}: {}",
                        p_str,
                        query,
                        e
                    ));
                }
            }
        };

        let trunc = if stdout.chars().count() > 8000 {
            let prefix: String = stdout.chars().take(8000).collect();
            format!("{}...\n[MATCHES TRUNCATED: OUTPUT TOO LARGE]", prefix)
        } else {
            stdout
        };

        Ok(format!("[SEARCH_CODE_OK] Path: {} | Query: '{}'\nMATCHES:\n{}", p_str, query, trunc))
    }

    pub(super) async fn execute_scrape_url(
        &self,
        url: String,
        prompt: String,
        memory: Arc<MemoryCortex>,
    ) -> Result<String> {
        let lower = url.to_lowercase();

        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(anyhow!("SCRAPE_URL_REJECTED: URL must use http:// or https://"));
        }

        let host_part = if lower.starts_with("https://") { &url[8..] } else { &url[7..] };

        if host_part.trim().is_empty() {
            return Err(anyhow!("SCRAPE_URL_REJECTED: URL has no host"));
        }

        if prompt.trim().is_empty() {
            return Err(anyhow!("SCRAPE_URL_REJECTED: extraction prompt is empty"));
        }

        let workspace_root = std::env::current_dir()
            .map_err(|e| anyhow!("SCRAPE_EXECUTOR_ERROR: cannot resolve workspace: {}", e))?;

        let binary = workspace_root.join("target/release/nexus-scrape");

        let metadata = tokio::fs::metadata(&binary).await.map_err(|e| {
            anyhow!(
                "SCRAPE_EXECUTOR_ERROR: nexus_scrape binary unavailable at {}: {}",
                binary.display(),
                e
            )
        })?;

        if !metadata.is_file() {
            return Err(anyhow!(
                "SCRAPE_EXECUTOR_ERROR: nexus_scrape path is not a regular file: {}",
                binary.display()
            ));
        }

        let output = tokio::time::timeout(
            std::time::Duration::from_secs(120),
            tokio::process::Command::new(&binary).arg(&url).arg("--extract").arg(&prompt).output(),
        )
        .await
        .map_err(|_| anyhow!("SCRAPE_TIMEOUT: nexus_scrape exceeded 120 seconds for {}", url))?
        .map_err(|e| anyhow!("SCRAPE_EXECUTOR_ERROR: failed to launch nexus_scrape: {}", e))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        if !output.status.success() {
            let stderr_tail = {
                let count = stderr.chars().count();
                if count > 2500 {
                    stderr.chars().skip(count.saturating_sub(2500)).collect::<String>()
                } else {
                    stderr.clone()
                }
            };

            return Err(anyhow!(
                "SCRAPE_FAILED: nexus_scrape exited with {}\nSTDERR:\n{}",
                output.status,
                stderr_tail
            ));
        }

        let extracted = stdout.trim();

        if extracted.is_empty() {
            return Err(anyhow!("SCRAPE_VALIDATION_FAILED: nexus_scrape returned empty stdout"));
        }

        let persisted: String = extracted.chars().take(100_000).collect();
        let embedding_text: String = persisted.chars().take(8_000).collect();

        let embedding =
            nexus_substrate::vector_bridge::get_embedding(&self.api_key, &embedding_text)
                .await
                .ok();

        memory
            .store_memory_with_episode(
                "WebScrape",
                &url,
                &persisted,
                TaintLabel::UNTRUSTED_PUBLIC,
                embedding,
                &self.episode,
            )
            .await
            .map_err(|e| anyhow!("SCRAPE_MEMORY_STORE_FAILED: {}", e))?;

        let evidence: String = crate::evidence_markers::defang_markers(
            &persisted.chars().take(5000).collect::<String>(),
        )
        .into_owned();

        Ok(format!(
            "[SCRAPE_OK] URL: {}\n[SCRAPE_TAINT: Untrusted]\nEXTRACTION:\n{}",
            url, evidence
        ))
    }

    pub(super) async fn execute_search_memory(
        &self,
        query: String,
        memory: Arc<MemoryCortex>,
    ) -> Result<String> {
        let emb = nexus_substrate::vector_bridge::get_embedding(&self.api_key, &query)
            .await
            .map_err(|e| anyhow!("SEMANTIC_SEARCH_EMBEDDING_FAILED: {}", e))?;

        let results = memory
            .semantic_search_scoped(
                &emb,
                12,
                nexus_substrate::episode::RecallScope::ExplicitCrossEpisode,
                &self.episode,
                nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
            )
            .await
            .map_err(|e| anyhow!("SEMANTIC_SEARCH_VECTOR_RECALL_FAILED: {}", e))?;

        if results.is_empty() {
            return Ok(format!(
                "[SEARCH_MEMORY_EMPTY] Semantic search completed successfully but returned zero matches for: '{}'",
                query
            ));
        }

        let query_lower = query.to_lowercase();
        let host_terms =
            ["uptime", "disk", "filesystem", "available", "memory", "ram", "load average"];

        let host_term_hits = host_terms.iter().filter(|term| query_lower.contains(**term)).count();

        let host_observation_query = host_term_hits >= 2;

        let mut ranked_results: Vec<_> = results
            .into_iter()
            .enumerate()
            .map(|(original_order, r)| {
                let score = if !host_observation_query {
                    0
                } else {
                    let content =
                        format!("{} {}", r.directive.to_lowercase(), r.result.to_lowercase());

                    let term_hits =
                        host_terms.iter().filter(|term| content.contains(**term)).count();

                    let factual_origin = matches!(
                        r.origin.to_lowercase().as_str(),
                        "readfile" | "executecommand" | "execute_command"
                    );

                    let reflection_memory = r.origin.eq_ignore_ascii_case("ReflectionEngine");

                    let actual_metric_output =
                        ["filesystem", "mem:", "load average", "total used free", " up "]
                            .iter()
                            .any(|marker| content.contains(marker));

                    (term_hits as i32 * 2)
                        + if factual_origin { 3 } else { 0 }
                        + if actual_metric_output { 3 } else { 0 }
                        - if reflection_memory { 5 } else { 0 }
                };

                (score, original_order, r)
            })
            .collect();

        ranked_results.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut results_text = String::new();

        for (_, _, r) in ranked_results.into_iter().take(3) {
            let snippet: String = crate::evidence_markers::defang_markers(
                &r.result.chars().take(1500).collect::<String>(),
            )
            .into_owned();

            results_text.push_str(&format!("Source: {}\nData: {}...\n---\n", r.directive, snippet));
        }

        Ok(format!("[SEARCH_MEMORY_OK] Found semantic context:\n{}", results_text))
    }

    pub(super) async fn execute_read_file(
        &self,
        path: String,
        memory: Arc<MemoryCortex>,
    ) -> Result<String> {
        let safe_path = sanitize(&path)?;
        // A directory cannot be read as a file (EISDIR). Return a sorted
        // listing under the same [READ_OK] marker so a path-bound read of a
        // directory is satisfiable, but under a distinct header so the
        // coverage ledger (keyed on FULL FILE CONTENT:) does not treat a
        // listing as a fully-read file.
        let is_dir_listing =
            tokio::fs::metadata(&safe_path).await.map(|m| m.is_dir()).unwrap_or(false);
        let content = if is_dir_listing {
            let mut names: Vec<String> = Vec::new();
            let mut rd = tokio::fs::read_dir(&safe_path).await?;
            while let Some(entry) = rd.next_entry().await? {
                let name = entry.file_name().to_string_lossy().to_string();
                let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
                names.push(if is_dir { format!("{}/", name) } else { name });
            }
            names.sort();
            let total_entries = names.len();
            names.truncate(200);
            let base = path.trim_end_matches('/');
            let mut listing = format!(
                "ENTRIES: {} (read individual files with read_file or read_file_chunk)\n",
                total_entries
            );
            for n in &names {
                listing.push_str(&format!("{}/{}\n", base, n));
            }
            listing
        } else {
            tokio::fs::read_to_string(&safe_path).await?
        };
        let snippet: String = content.chars().take(4000).collect();
        if let Ok(emb) =
            nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet).await
        {
            let _ = memory
                .store_memory_with_episode(
                    "ReadFile",
                    &path,
                    &content,
                    TaintLabel::OBSERVED,
                    Some(emb),
                    &self.episode,
                )
                .await;
        } else {
            let _ = memory
                .store_memory_with_episode(
                    "ReadFile",
                    &path,
                    &content,
                    TaintLabel::OBSERVED,
                    None,
                    &self.episode,
                )
                .await;
        }

        let total_lines = content.lines().count();
        // Files up to this many chars are returned whole so the coverage
        // ledger, strategist and critic never see a partial read.
        const READ_TRUNCATE_CHARS: usize = 80_000;
        let return_content = if content.chars().count() > READ_TRUNCATE_CHARS {
            let prefix: String = content.chars().take(READ_TRUNCATE_CHARS).collect();
            format!("{}...\n\n[CONTENT TRUNCATED TO SAVE TOKENS. TOTAL LINES: {}. USE THE `read_file_chunk` TOOL BY SPECIFYING `start_line` AND `max_lines` TO READ BEYOND THIS POINT.]", prefix, total_lines)
        } else {
            content.clone()
        };

        let header = if is_dir_listing { "DIRECTORY LISTING:" } else { "FULL FILE CONTENT:" };
        Ok(format!(
            "[READ_OK] {}\n{}\n{}",
            path,
            header,
            crate::evidence_markers::defang_markers(&return_content)
        ))
    }

    pub(super) async fn execute_read_function(
        &self,
        path: String,
        function_name: String,
        memory: Arc<MemoryCortex>,
    ) -> Result<String> {
        let safe_path = sanitize(&path)?;

        let source_res: anyhow::Result<String> = {
            #[cfg(feature = "ast-mutation")]
            {
                nexus_ast_tool::agent::RefactorAgent::read_function_source(
                    &safe_path,
                    &function_name,
                )
            }
            #[cfg(not(feature = "ast-mutation"))]
            {
                let _ = (&safe_path, &function_name);
                Err(anyhow!("ReadFunction requires ast-mutation feature"))
            }
        };
        let source = source_res?;

        let snippet: String = source.chars().take(4000).collect();

        if let Ok(emb) =
            nexus_substrate::vector_bridge::get_embedding(&self.api_key, &snippet).await
        {
            let _ = memory
                .store_memory_with_episode(
                    "ReadFunction",
                    &format!("{}:{}", path, function_name),
                    &source,
                    TaintLabel::OBSERVED,
                    Some(emb),
                    &self.episode,
                )
                .await;
        } else {
            let _ = memory
                .store_memory_with_episode(
                    "ReadFunction",
                    &format!("{}:{}", path, function_name),
                    &source,
                    TaintLabel::OBSERVED,
                    None,
                    &self.episode,
                )
                .await;
        }

        Ok(format!(
            "[READ_FUNCTION_OK] {}:{}\nFile: {} | Function: {}\nEXACT AST SOURCE:\n{}",
            path,
            function_name,
            path,
            function_name,
            crate::evidence_markers::defang_markers(&source)
        ))
    }

    pub(super) async fn execute_read_file_chunk(
        &self,
        path: String,
        start_line: usize,
        max_lines: usize,
    ) -> Result<String> {
        let safe_path = sanitize(&path)?;
        let content = tokio::fs::read_to_string(&safe_path).await?;
        let lines: Vec<&str> = content.lines().collect();
        let total_lines = lines.len();

        // start_line is 1-based (matches the coverage ledger and the
        // model's own arithmetic). Slicing with the raw value skipped
        // the first requested line while the label still claimed it.
        // Tiny chunks make large-file audits unfinishable, so enforce
        // a floor and a cap.
        let start_idx = start_line.saturating_sub(1);
        let max_lines = max_lines.clamp(1, 800);

        if start_idx >= total_lines {
            return Ok(format!(
                "[READ_CHUNK_EOF] Reached end of file {}. Total lines: {}",
                path, total_lines
            ));
        }

        let end_line = std::cmp::min(start_idx + max_lines, total_lines);
        let chunk = crate::evidence_markers::defang_markers(&lines[start_idx..end_line].join("\n"))
            .into_owned();

        Ok(format!(
            "[READ_CHUNK_OK] File: {} | Lines {}-{} of {}\nCONTENT:\n{}",
            path,
            start_idx + 1,
            end_line,
            total_lines,
            chunk
        ))
    }
}
