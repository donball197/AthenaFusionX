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
        unread_source_refs
    }
}
