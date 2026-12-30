use super::tag;

pub fn parse_read_ok_path(line: &str) -> Option<&str> {
    let p = line.trim_start().strip_prefix(tag::READ_OK)?.trim();
    (!p.is_empty()).then_some(p)
}

pub fn parse_read_chunk_path(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix(tag::READ_CHUNK_OK)?.trim();
    let p = rest.strip_prefix("File:")?.split('|').next().unwrap_or("").trim();
    (!p.is_empty()).then_some(p)
}

pub fn parse_read_path(line: &str) -> Option<&str> {
    parse_read_ok_path(line).or_else(|| parse_read_chunk_path(line))
}

pub fn parse_write_ok_path(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix(tag::WRITE_OK)?.trim();
    let p =
        rest.strip_prefix("Successfully synthesized and wrote report to ").unwrap_or(rest).trim();
    (!p.is_empty()).then_some(p)
}

pub fn parse_cmd_ok_command(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix(tag::CMD_OK)?.trim_start();
    rest.strip_prefix("Command:").map(str::trim_start)
}

pub fn has_read_ok_for_path(evidence: &str, path: &str) -> bool {
    let target = path.trim();
    evidence.lines().any(|l| {
        parse_read_ok_path(l).is_some_and(|p| crate::evidence_paths::paths_equivalent(p, target))
    })
}

pub fn has_read_for_path(evidence: &str, path: &str) -> bool {
    let target = path.trim();
    evidence.lines().any(|l| {
        parse_read_path(l).is_some_and(|p| crate::evidence_paths::paths_equivalent(p, target))
    })
}
