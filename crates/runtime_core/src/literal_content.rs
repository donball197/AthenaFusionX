/// `<path> with content '<lit>'` -> lit. None if not declared in that exact form.
pub fn declared_literal<'a>(objective: &'a str, path: &str) -> Option<&'a str> {
    let marker = format!("{path} with content '");
    let rest = &objective[objective.find(&marker)? + marker.len()..];
    rest.match_indices('\'').find_map(|(i, _)| {
        let tail = &rest[i + 1..];
        (tail.is_empty() || tail == "." || tail.starts_with(" and ")).then(|| &rest[..i])
    })
}

/// True when no literal is declared, or the file matches it (trailing whitespace ignored).
pub fn literal_satisfied(objective: &str, path: &str, on_disk: &str) -> bool {
    declared_literal(objective, path).is_none_or(|lit| on_disk.trim_end() == lit.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    const O: &str = r#"Create a/config.toml with content 'retries = 3' and a/config.json with content '{"retries": 3}'."#;

    #[test]
    fn stale_value_fails() {
        assert!(!literal_satisfied(O, "a/config.toml", "retries = 5\n"));
        assert!(!literal_satisfied(O, "a/config.json", r#"{"retries": 5}"#));
    }

    #[test]
    fn exact_value_passes() {
        assert!(literal_satisfied(O, "a/config.toml", "retries = 3\n"));
        assert!(literal_satisfied(O, "a/config.json", r#"{"retries": 3}"#));
    }
}
