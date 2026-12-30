use super::tag;

/// Evidence this node produced itself: drops DAG-lineage blocks inherited from
/// ancestor nodes. Write/mutation predicates must use this, because an
/// ancestor's write is not this node's write (the verifier strips lineage the
/// same way).
pub(crate) fn own_evidence(evidence: &str) -> std::borrow::Cow<'_, str> {
    if !evidence.contains(tag::DAG_LINEAGE_INHERITED_PREFIX) {
        return std::borrow::Cow::Borrowed(evidence);
    }
    let mut out = String::with_capacity(evidence.len());
    let mut depth: usize = 0;
    for line in evidence.lines() {
        let t = line.trim_start();
        if t.starts_with(tag::DAG_LINEAGE_INHERITED_PREFIX) {
            depth += 1;
            continue;
        }
        if depth > 0 {
            if t.starts_with(tag::DAG_LINEAGE_COMPLETE_PREFIX) {
                depth -= 1;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    std::borrow::Cow::Owned(out)
}

/// WORD JOINER (U+2060). Not Unicode White_Space, so `trim_start()` keeps it and every
/// line-anchored `[`-prefix check fails on a defanged line, while it stays invisible.
const DEFANG_PREFIX: char = '\u{2060}';

/// True when `line` looks like a harness marker (`[READ_OK] ...`, `[CMD_OK] ...`,
/// `[DAG LINEAGE ...`, `[HALT] ...`): an uppercase-only tag of >= 4 chars, or a lineage /
/// command-hash header. Ordinary bracket lines (`[dependencies]`, `[0]`) do not match.
pub(crate) fn is_marker_line(line: &str) -> bool {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return false;
    }
    if t.starts_with(tag::DAG_LINEAGE_PREFIX) || t.starts_with("[CMD_HASH") {
        return true;
    }
    match t.find(']') {
        Some(i) if i >= 4 => t[1..i].chars().all(|c| {
            c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | ' ' | '-' | ':')
        }),
        _ => false,
    }
}

/// Neutralize marker lookalikes in UNTRUSTED text (file bodies, command output, scraped pages,
/// recalled memory, model-written halt text) before it is embedded in the evidence log.
/// The executor is the only legitimate producer of markers, so any line in a body that
/// *looks* like one is data. Line count and all other bytes are preserved; clean text is
/// returned borrowed. Idempotent.
pub(crate) fn defang_markers(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.lines().any(is_marker_line) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if is_marker_line(line) {
            out.push(DEFANG_PREFIX);
        }
        out.push_str(line);
    }
    std::borrow::Cow::Owned(out)
}
