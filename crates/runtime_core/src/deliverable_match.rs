/// Bare `data.json` also matches `<dir>/data.json` when the directive names `<dir>`.
pub fn deliverable_matches(node_path: &str, expected: &str, directive: &str) -> bool {
    if crate::evidence_paths::paths_equivalent(node_path, expected) {
        return true;
    }
    !expected.contains('/')
        && node_path
            .strip_suffix(expected)
            .and_then(|d| d.strip_suffix('/'))
            .is_some_and(|d| !d.is_empty() && directive.contains(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_directory_matches() {
        let d = "In tmp/stress/a8: create data.json";
        assert!(deliverable_matches("tmp/stress/a8/data.json", "data.json", d));
        assert!(!deliverable_matches("other/data.json", "data.json", d));
        assert!(!deliverable_matches("tmp/stress/a8/mydata.json", "data.json", d));
    }
}
