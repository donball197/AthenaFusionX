/// True when mission text declares read-only intent, including negated forms
/// ("No edits.", "Do not modify"). Missions that declare mutation criteria
/// (WRITE_OK: etc.) are never read-only. "No edits to X" is a scoped carve-out,
/// not a read-only declaration, so negations followed by a scope word are ignored.
const CARVE_OUTS: &[&str] =
    &["other than", "except", "besides", "aside from", "apart from", "save for", "outside"];

const SCOPE_WORDS: &[&str] = &[
    "to",
    "in",
    "on",
    "outside",
    "beyond",
    "except",
    "besides",
    "within",
    "for",
    "of",
    "source",
    "src",
    "config",
    "cargo",
    "existing",
    "tracked",
    "crate",
    "crates",
    "other",
    "unrelated",
];

fn contains_whole_phrase(text: &str, phrase: &str) -> bool {
    let mut from = 0;
    while let Some(i) = text[from..].find(phrase) {
        let s = from + i;
        let e = s + phrase.len();
        let l = text[..s].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let r = text[e..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if l && r {
            return true;
        }
        from = e;
    }
    false
}

fn split_prose_sentences(lower: &str) -> Vec<(usize, usize)> {
    let bytes = lower.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let sep = matches!(b, b'\n' | b';' | b'!' | b'?')
            || (b == b'.' && bytes.get(i + 1).is_none_or(|n| n.is_ascii_whitespace()));
        if sep {
            out.push((start, i));
            start = i + 1;
        }
    }
    if start <= lower.len() {
        out.push((start, lower.len()));
    }
    out
}

fn sentence_has_carve_out(sentence_lower: &str) -> bool {
    CARVE_OUTS.iter().any(|c| contains_whole_phrase(sentence_lower, c))
}

pub(crate) fn has_unscoped_negated_phrase(text: &str, phrase: &str) -> bool {
    let t = text.to_lowercase();
    let sentences = split_prose_sentences(&t);
    let mut from = 0;
    while let Some(i) = t[from..].find(phrase) {
        let start = from + i;
        let end = start + phrase.len();
        from = end;
        let l = t[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let r = t[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if !(l && r) {
            continue;
        }
        let next_word: String =
            t[end..].trim_start().chars().take_while(|c| c.is_alphabetic()).collect();
        if SCOPE_WORDS.contains(&next_word.as_str()) {
            continue;
        }
        let sent = sentences
            .iter()
            .find(|&&(a, b)| start >= a && start <= b)
            .map(|&(a, b)| &t[a..b])
            .unwrap_or(&t);
        if !sentence_has_carve_out(sent) {
            return true;
        }
    }
    false
}

pub(crate) fn mission_declares_read_only(text: &str) -> bool {
    let t = text.to_lowercase();
    if ["write_ok:", "patch_function_ok:", "diff_patch_ok:", "replace_lines_ok:"]
        .iter()
        .any(|m| t.contains(m))
    {
        return false;
    }
    const DIRECT: &[&str] = &["read-only", "read only", "readonly", "strictly read"];
    const NEGATED: &[&str] = &[
        "no edits",
        "no edit",
        "do not edit",
        "don't edit",
        "do not modify",
        "don't modify",
        "no writes",
        "no write",
        "do not write",
        "don't write",
    ];
    if DIRECT.iter().any(|p| contains_whole_phrase(&t, p)) {
        return true;
    }
    NEGATED.iter().any(|p| has_unscoped_negated_phrase(&t, p))
}

/// True when `word` occurs at the start of a token (not preceded by a letter or
/// digit): matches "patch", "patch_function", "patching"; not "dispatcher".
pub(crate) fn contains_word_start(text: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(i) = text[from..].find(word) {
        let start = from + i;
        if text[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric()) {
            return true;
        }
        from = start + word.len();
    }
    false
}

/// True when one sentence negates two or more mutation verbs ("Do not attempt to
/// create the file, patch anything, ..."). A single negated verb is a scoped
/// carve-out ("Patch X. Do not create new files.") and does not count.
pub(crate) fn negated_mutation_sentence(text: &str) -> bool {
    const VERBS: &[&str] =
        &["create", "patch", "edit", "modify", "write", "delete", "replace", "overwrite", "rename"];
    const CUES: &[&str] =
        &["do not", "don't", "must not", "should not", "never", "without", "cannot", "can't"];
    let t = text.to_lowercase();
    if t.contains("write_file") || t.contains("write_ok:") {
        return false;
    }
    split_prose_sentences(&t).into_iter().any(|(a, b)| {
        let sentence = &t[a..b];
        if sentence_has_carve_out(sentence) {
            return false;
        }
        let start = CUES.iter().filter_map(|c| sentence.find(c).map(|i| i + c.len())).min();
        start.is_some_and(|s| {
            let tail = &sentence[s..];
            VERBS.iter().filter(|v| contains_word_start(tail, v)).count() >= 2
        })
    })
}

/// Read-only intent: the explicit/negated phrases plus the multi-verb negation.
pub(crate) fn mission_read_only_intent(text: &str) -> bool {
    mission_declares_read_only(text) || negated_mutation_sentence(text)
}
