/// True while the objective asks for a read_file that evidence does not show.
pub(super) fn still_needs_read(objective: &str, local_evidence: &str) -> bool {
    let obj = objective.to_lowercase();
    if !obj.contains("read_file") {
        false
    } else {
        let required: Vec<&str> = objective
            .lines()
            .filter_map(|line| {
                let t =
                    line.trim().trim_start_matches(['-', '*', '`']).trim_end_matches('`').trim();
                if t.contains('/')
                    && t.contains('.')
                    && !t.contains(' ')
                    && !t.contains('(')
                    && (t.ends_with(".rs")
                        || t.ends_with(".toml")
                        || t.ends_with(".md")
                        || t.ends_with(".json")
                        || t.ends_with(".yaml")
                        || t.ends_with(".yml"))
                {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        if required.is_empty() {
            !local_evidence
                .lines()
                .any(|l| crate::evidence_markers::starts_with_any(l, &crate::evidence_markers::READ_TAGS))
        } else {
            required.iter().any(|path| {
                !crate::evidence_markers::has_read_for_path(local_evidence, path)
                    && !local_evidence.contains(&format!("File: {}", path))
            })
        }
    }
}
