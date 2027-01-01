use super::*;

impl CorticalLoop {
    /// Referenced sources that still need a read before writing.
    pub(super) fn collect_unread_source_refs(
        &mut self,
        session: &mut EpistemicSession,
        requires_structured_deliverable_early: bool,
        target_is_code_early: bool,
        coverage_gaps_closed: bool,
        pytest_failure_unresolved: bool,
    ) -> Vec<String> {
        let unread_source_refs: Vec<String> = if !session.contract.read_only
            && !requires_structured_deliverable_early
            && (target_is_code_early || session.contract.is_mutation_task)
            && !crate::evidence_markers::has_mutation_marker(&session.local_evidence)
        {
            let targets: Vec<String> =
                session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
            let raw_refs = crate::cortical::source_ref::unread_referenced_sources(
                &session.contract.objective,
                &targets,
                &session.local_evidence,
                session.coverage.current_path(),
                !coverage_gaps_closed,
            );
            let needs_existing_read = |p: &str| -> bool {
                let is_write_target = targets.iter().any(|t| is_deliverable_alias(p, t));
                let test_target = is_write_target
                    && (crate::cortical::python_conformance::is_python_test_file(p)
                        || p.to_ascii_lowercase().contains("test_"));
                std::path::Path::new(p).is_file() && !test_target
            };
            let mut refs: Vec<String> =
                raw_refs.into_iter().filter(|r| needs_existing_read(r)).collect();
            for t in &targets {
                if crate::cortical::source_ref::is_code_or_test_path(t)
                    && needs_existing_read(t)
                    && !crate::cortical::source_ref::source_read_satisfied(
                        &session.local_evidence,
                        t,
                    )
                    && !refs.iter().any(|r| crate::evidence_paths::paths_equivalent(r, t))
                {
                    refs.push(t.clone());
                }
            }
            refs
        } else {
            Vec::new()
        };
        let mut unread_source_refs = unread_source_refs;
        if !session.contract.read_only
            && !requires_structured_deliverable_early
            && !pytest_failure_unresolved
        {
            for cond in &session.contract.conditions {
                if let crate::completion_engine::CompletionCondition::PatchPathAcquired {
                    path,
                    ..
                } = cond
                {
                    if !crate::cortical::contract_advance::condition_is_met(
                        cond,
                        &session.local_evidence,
                    ) && std::path::Path::new(path).is_file()
                        && !crate::cortical::python_conformance::is_python_test_file(path)
                        && !path.to_ascii_lowercase().contains("test_")
                        && !crate::cortical::source_ref::source_read_satisfied(
                            &session.local_evidence,
                            path,
                        )
                        && !unread_source_refs
                            .iter()
                            .any(|r| crate::evidence_paths::paths_equivalent(r, path))
                    {
                        unread_source_refs.push(path.clone());
                    }
                }
            }
        }
        if !pytest_failure_unresolved
            && !crate::evidence_markers::has_mutation_marker(&session.local_evidence)
        {
            for path in collect_post_search_discovered_reads(
                &session.contract.objective,
                &session.local_evidence,
            ) {
                if !crate::cortical::source_ref::source_read_satisfied(
                    &session.local_evidence,
                    &path,
                ) && !unread_source_refs
                    .iter()
                    .any(|r| crate::evidence_paths::paths_equivalent(r, &path))
                {
                    unread_source_refs.push(path);
                }
            }
        }
        unread_source_refs
    }
}

fn wants_post_search_reads(objective: &str) -> bool {
    let ol = objective.to_ascii_lowercase();
    ol.contains("read the matching")
        || ol.contains("read matching")
        || ol.contains("matching .rs")
        || ol.contains("files you find")
        || ol.contains("located gate")
        || ol.contains("discovered files")
        || ol.contains("search for and read")
        || ol.contains("search and read")
        || ol.contains("locate and read")
}

fn normalize_workspace_path(raw: &str) -> String {
    let p = raw.trim();
    if let Ok(cwd) = std::env::current_dir() {
        let prefix = format!("{}/", cwd.to_string_lossy().trim_end_matches('/'));
        if let Some(rel) = p.strip_prefix(&prefix) {
            return rel.to_string();
        }
    }
    p.to_string()
}

fn collect_post_search_discovered_reads(objective: &str, evidence: &str) -> Vec<String> {
    if !wants_post_search_reads(objective) {
        return Vec::new();
    }
    let ol = objective.to_ascii_lowercase();
    let allow_tests = ol.contains("test");
    let own = crate::evidence_markers::own_evidence(evidence);
    let mut out: Vec<String> = Vec::new();
    let mut in_search = false;
    let mut in_matches = false;

    for line in own.lines() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK) {
            in_search = true;
            in_matches = false;
            continue;
        }
        if t.starts_with('[') {
            in_search = false;
            in_matches = false;
            continue;
        }
        if !in_search {
            continue;
        }
        if t.trim() == "MATCHES:" {
            in_matches = true;
            continue;
        }
        if !in_matches {
            continue;
        }
        let Some((left, right)) = line.split_once(".rs:") else {
            continue;
        };
        let digits: String = right.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || !right[digits.len()..].starts_with(':') {
            continue;
        }
        let matched_code = &right[digits.len() + 1..];
        let hit_path = normalize_workspace_path(&format!("{left}.rs"));
        if hit_path.contains("/target/")
            || hit_path.starts_with("target/")
            || hit_path.contains(".patch_backups")
        {
            continue;
        }

        let mut candidates = Vec::new();
        if let Some(mod_pos) = matched_code.find("mod ") {
            let ident: String = matched_code[mod_pos + 4..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !ident.is_empty() {
                if let Some(parent) = std::path::Path::new(&hit_path).parent() {
                    let sub_rs = parent.join(format!("{ident}.rs"));
                    if sub_rs.is_file() {
                        candidates.push(sub_rs.to_string_lossy().into_owned());
                    }
                    let sub_mod = parent.join(&ident).join("mod.rs");
                    if sub_mod.is_file() {
                        candidates.push(sub_mod.to_string_lossy().into_owned());
                    }
                }
            }
        }
        if !hit_path.ends_with("/mod.rs") || candidates.is_empty() {
            candidates.push(hit_path);
        }

        for cand in candidates {
            let low = cand.to_ascii_lowercase();
            if !allow_tests
                && (low.contains("/tests/") || low.ends_with("_tests.rs") || low.contains("/test_"))
            {
                continue;
            }
            if std::path::Path::new(&cand).is_file()
                && !crate::cortical::source_ref::source_read_satisfied(evidence, &cand)
                && !out.iter().any(|x| x == &cand)
            {
                out.push(cand);
                if out.len() >= 8 {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod post_search_read_tests {
    use super::collect_post_search_discovered_reads;

    #[test]
    fn collects_matched_files_and_mod_subfiles_only_when_requested() {
        let ev = concat!(
            "[SEARCH_CODE_OK] Path: src | Query: 'audit_report_gate'
",
            "MATCHES:
",
            "src/cortical/mod.rs:3:pub(crate) mod audit_report_gate;
",
            "src/cortical_loop/critic.rs:217: crate::cortical::audit_report_gate::check()
",
        );

        assert!(collect_post_search_discovered_reads("Audit runtime_core", ev).is_empty());

        let found = collect_post_search_discovered_reads(
            "Search and read the matching .rs files you find in full.",
            ev,
        );
        assert!(
            found.iter().any(|p| p.ends_with("cortical/audit_report_gate.rs")),
            "expected resolved mod file, got {found:?}"
        );
        assert!(
            found.iter().any(|p| p.ends_with("cortical_loop/critic.rs")),
            "expected matched file, got {found:?}"
        );

        let with_read = format!("[READ_OK] src/cortical_loop/critic.rs\n{ev}");
        let unread_only = collect_post_search_discovered_reads(
            "Search and read the matching .rs files you find in full.",
            &with_read,
        );
        assert!(
            unread_only.iter().all(|p| !p.ends_with("cortical_loop/critic.rs")),
            "already-read file should be skipped before cap: {unread_only:?}"
        );
    }
}
