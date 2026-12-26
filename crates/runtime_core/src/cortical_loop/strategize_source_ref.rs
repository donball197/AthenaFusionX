use super::*;

impl CorticalLoop {
    /// Rewrite a read strategy whose path is not in the workspace.
    pub(super) fn normalize_source_ref(
        &mut self,
        session: &mut EpistemicSession,
        active_strategy: &mut String,
        unread_source_refs: &[String],
        unwritten_targets: &[String],
        pytest_failure_unresolved: bool,
        allow_full_rewrite: bool,
    ) {
        let (read_prefix, raw_ref_opt) =
            if let Some(rest) = active_strategy.strip_prefix("read_file:") {
                ("read_file:", Some(rest.trim().to_string()))
            } else if let Some(rest) = active_strategy.strip_prefix("read_file_chunk:") {
                ("read_file_chunk:", Some(rest.trim().to_string()))
            } else {
                ("", None)
            };
        if let Some(raw_ref) = raw_ref_opt {
            if !raw_ref.is_empty() && !std::path::Path::new(&raw_ref).exists() {
                let all_targets: Vec<String> = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .map(|a| a.path.clone())
                    .collect();
                let resolved =
                    crate::cortical::source_ref::resolve_reference_path(&raw_ref, &all_targets);
                let next_strat = match resolved {
                    Some(ref r) if unwritten_targets.iter().any(|t| t == r) => {
                        Some(format!("write_file:{}", r))
                    }
                    Some(ref r)
                        if !crate::cortical::source_ref::source_read_satisfied(
                            &session.local_evidence,
                            r,
                        ) =>
                    {
                        Some(format!("{}{}", read_prefix, r))
                    }
                    _ if unwritten_targets.iter().any(|t| t == &raw_ref) => {
                        Some(format!("write_file:{}", raw_ref))
                    }
                    _ if !unread_source_refs.is_empty() => {
                        Some(format!("read_file:{}", unread_source_refs[0]))
                    }
                    _ if pytest_failure_unresolved => all_targets
                        .iter()
                        .find(|p| p.ends_with(".py") && std::path::Path::new(p.as_str()).is_file())
                        .map(|p| format!("surgical_edit:{}", p)),
                    _ if !unwritten_targets.is_empty() => {
                        let t = &unwritten_targets[0];
                        let existing_py = !allow_full_rewrite
                            && t.ends_with(".py")
                            && std::fs::read_to_string(t.as_str())
                                .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                                .unwrap_or(false)
                            && strip_read_bodies_for_markers(&session.local_evidence)
                                .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED);
                        if existing_py {
                            Some(format!("surgical_edit:{}", t))
                        } else {
                            let needs_patch = session.contract.conditions.iter().any(|c| matches!(c,
                                    crate::completion_engine::CompletionCondition::PatchPathAcquired { path, .. } if path == t));
                            let note = format!("\n[NODE PHASE] {} does not exist yet. If the mission gives initial content, write exactly that now; apply the change later with a targeted edit.\n", t);
                            if needs_patch
                                && !std::path::Path::new(t.as_str()).exists()
                                && !session.local_evidence.contains(&note)
                            {
                                session.local_evidence.push_str(&note);
                            }
                            Some(format!("write_file:{}", t))
                        }
                    }
                    _ => resolved.map(|r| format!("{}{}", read_prefix, r)),
                };
                if let Some(s) = next_strat {
                    if s != *active_strategy {
                        self.log(format!(
                                "\x1b[1;35m>> [SOURCE_REF NORMALIZE]\x1b[0m Hypothesis `{}` is not a workspace path; rewriting to `{}`.",
                                active_strategy, s
                            ));
                        *active_strategy = s;
                    }
                }
            }
        }
    }
}
