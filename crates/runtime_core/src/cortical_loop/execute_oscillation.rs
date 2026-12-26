//! Pre/post-turn code state hashing and conformance oscillation rollback.

use super::*;

impl CorticalLoop {
    pub(super) async fn check_conformance_oscillation(
        &self,
        session: &mut EpistemicSession,
        pre_turn_file_contents: &std::collections::HashMap<String, Option<String>>,
        mutation_paths: &mut Vec<String>,
        latest_evidence: &mut String,
    ) -> Option<CortexState> {
        let prior_conf_hashes: std::collections::HashSet<(String, String)> = session
            .local_evidence
            .lines()
            .filter_map(|l| {
                l.trim_start().strip_prefix(crate::evidence_markers::tag::CONF_STATE_HASH_PREFIX)
            })
            .filter_map(|rest| {
                let inner = rest.strip_suffix(']')?;
                let (path_part, hash_part) = inner.rsplit_once(':')?;
                Some((path_part.to_string(), hash_part.to_string()))
            })
            .collect();
        let prior_conf_reasons: std::collections::HashMap<(String, String), String> = session
            .local_evidence
            .lines()
            .filter_map(|l| {
                l.trim_start().strip_prefix(crate::evidence_markers::tag::CONF_STATE_REASON_PREFIX)
            })
            .filter_map(|rest| {
                let inner = rest.strip_suffix(']')?;
                let mut parts = inner.splitn(3, ':');
                let path_part = parts.next()?;
                let hash_part = parts.next()?;
                let reason_part = parts.next()?;
                Some(((path_part.to_string(), hash_part.to_string()), reason_part.to_string()))
            })
            .collect();
        if !prior_conf_hashes.is_empty() && !mutation_paths.is_empty() {
            let mut reverted_paths: Vec<String> = Vec::new();
            for p in mutation_paths.iter() {
                if !(p.ends_with(".py")
                    || p.ends_with(".rs")
                    || p.ends_with(".ts")
                    || p.ends_with(".js"))
                {
                    continue;
                }
                let Ok(new_content) = tokio::fs::read_to_string(p).await else {
                    continue;
                };
                let p_norm = p.trim().trim_start_matches("./");
                let changed_from_pre = pre_turn_file_contents
                    .get(p_norm)
                    .and_then(|o| o.as_ref())
                    .is_none_or(|old| old != &new_content);
                if !changed_from_pre {
                    continue;
                }
                let post_hash = format!("{:016x}", normalized_code_state_hash(&new_content));
                if prior_conf_hashes.contains(&(p.clone(), post_hash.clone())) {
                    let revert_res = match pre_turn_file_contents.get(p_norm) {
                        Some(Some(old_content)) => tokio::fs::write(p, old_content).await,
                        Some(None) => match tokio::fs::remove_file(p).await {
                            Ok(()) => Ok(()),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                            Err(e) => Err(e),
                        },
                        None => Err(std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "no pre-turn snapshot available",
                        )),
                    };
                    if let Err(e) = revert_res {
                        let warn = format!(
                            "[REVERT_FAILED] Oscillation detected on `{}` (hash `{}`), but rollback failed: {}",
                            p, post_hash, e
                        );
                        self.log(format!("\x1b[1;31m>> [OSCILLATION GUARD] {}\x1b[0m", warn));
                        session.local_evidence.push_str(&warn);
                        session.local_evidence.push('\n');
                        latest_evidence.push_str(&warn);
                        latest_evidence.push('\n');
                        continue;
                    }
                    let reason_note = prior_conf_reasons
                        .get(&(p.clone(), post_hash.clone()))
                        .map(|r| format!(" Failure at that state was: `{}`.", r))
                        .unwrap_or_default();
                    let mut osc_patched_fns: Vec<String> = Vec::new();
                    for l in latest_evidence.lines() {
                        if let Some(rest) =
                            l.trim().strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                        {
                            if let Some((pp, fp)) = rest.trim().rsplit_once(':') {
                                let pp_trim = pp.trim().trim_start_matches("./");
                                let fn_trim = fp.split_whitespace().next().unwrap_or("").trim();
                                if (pp_trim == p_norm || pp.trim() == p.as_str())
                                    && !fn_trim.is_empty()
                                    && !osc_patched_fns.iter().any(|x| x == fn_trim)
                                {
                                    osc_patched_fns.push(fn_trim.to_string());
                                }
                            }
                        }
                    }
                    let marker_matches_path = |line: &str| -> bool {
                        let t = line.trim();
                        let extracted = if let Some(rest) =
                            t.strip_prefix(crate::evidence_markers::tag::WRITE_OK)
                        {
                            rest.split_whitespace().next()
                        } else if let Some(rest) =
                            t.strip_prefix(crate::evidence_markers::tag::DIFF_PATCH_OK)
                        {
                            let r = rest.trim();
                            r.strip_prefix("Applied changes to ")
                                .unwrap_or(r)
                                .split_whitespace()
                                .next()
                        } else if let Some(rest) =
                            t.strip_prefix(crate::evidence_markers::tag::REPLACE_LINES_OK)
                        {
                            rest.split_whitespace().next()
                        } else if let Some(rest) =
                            t.strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                        {
                            rest.trim().rsplit_once(':').map(|(pp, _)| pp.trim())
                        } else {
                            None
                        };
                        extracted
                            .map(|ep| ep.trim().trim_start_matches("./") == p_norm)
                            .unwrap_or(false)
                    };
                    let msg = format!(
                        "[DIFF_PATCH_REJECTED] Oscillation detected on `{}`: this edit restored an earlier code state (hash `{}`) that ALREADY FAILED conformance.{} Do NOT undo or toggle a previously changed assertion just because the test now fails on a later line—check `[CONFORMANCE_PROGRESS]` and `Defect 1` for the exact failing line and fix ONLY the remaining broken assertion or another failing test.",
                        p, post_hash, reason_note
                    );
                    self.log(format!("\x1b[1;31m>> [OSCILLATION GUARD] {}\x1b[0m", msg));
                    let mut kept_local = String::new();
                    for line in session.local_evidence.lines() {
                        if !marker_matches_path(line) {
                            kept_local.push_str(line);
                            kept_local.push('\n');
                        }
                    }
                    let prior_oscillations = kept_local
                        .matches(&format!("[DIFF_PATCH_REJECTED] Oscillation detected on `{}`:", p))
                        .count();
                    session.local_evidence = kept_local;
                    session.local_evidence.push_str(&msg);
                    session.local_evidence.push('\n');
                    if prior_oscillations >= 1 {
                        for fn_trim in &osc_patched_fns {
                            session
                                .local_evidence
                                .push_str(&format!("[AST_TARGET_STALLED]:{}:{}\n", p, fn_trim));
                        }
                    }

                    let mut kept_latest = String::new();
                    for line in latest_evidence.lines() {
                        if !marker_matches_path(line) {
                            kept_latest.push_str(line);
                            kept_latest.push('\n');
                        }
                    }
                    *latest_evidence = kept_latest;
                    latest_evidence.push_str(&msg);
                    latest_evidence.push('\n');
                    reverted_paths.push(p.clone());
                }
            }
            if !reverted_paths.is_empty() {
                mutation_paths.retain(|p| !reverted_paths.contains(p));
                if mutation_paths.is_empty() {
                    return Some(CortexState::Strategize);
                }
            }
        }
        None
    }
}

pub(super) fn normalized_code_state_hash(content: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for line in content.lines() {
        let trimmed_end = line.trim_end();
        let trimmed_start = trimmed_end.trim_start();
        if trimmed_start.is_empty()
            || trimmed_start.starts_with('#')
            || trimmed_start.starts_with("//")
        {
            continue;
        }
        trimmed_end.hash(&mut h);
        "\n".hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod conformance_oscillation_tests {
    use super::normalized_code_state_hash;

    #[test]
    fn code_state_hash_ignores_comments_and_blank_lines() {
        let a = "def f():\n    # comment one\n    x = 1\n\n    assert x == 1\n";
        let b = "def f():\n    # completely different comment\n    x = 1   \n    assert x == 1\n";
        let c = "def f():\n    x = 2\n    assert x == 1\n";
        assert_eq!(normalized_code_state_hash(a), normalized_code_state_hash(b));
        assert_ne!(normalized_code_state_hash(a), normalized_code_state_hash(c));
    }
}
