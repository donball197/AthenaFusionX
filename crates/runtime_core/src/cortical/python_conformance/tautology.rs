use super::is_python_test_file;

fn mask_python_strings_and_comments(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut q: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(qc) = q {
            if c == '\\' {
                chars.next();
            } else if c == qc {
                q = None;
                out.push('"');
            }
            continue;
        }
        if c == '#' {
            break;
        }
        if c == '"' || c == '\'' {
            q = Some(c);
            out.push('"');
        } else {
            out.push(c);
        }
    }
    out
}

fn scan_python_ternary_and_or_true_defects(content: &str, defects: &mut Vec<String>) {
    let mut in_doc: Option<&str> = None;
    let mut in_assert = false;
    let mut paren: i32 = 0;
    for (idx, raw) in content.lines().enumerate() {
        let tr = raw.trim();
        if let Some(d) = in_doc {
            if tr.contains(d) {
                in_doc = None;
            }
            continue;
        }
        if tr.is_empty() || tr.starts_with('#') {
            continue;
        }
        let mut opened = false;
        for d in ["\"\"\"", "'''"] {
            if let Some(p) = tr.find(d) {
                if !tr[p + 3..].contains(d) {
                    in_doc = Some(d);
                    opened = true;
                }
                break;
            }
        }
        if opened {
            continue;
        }
        let masked = mask_python_strings_and_comments(raw);
        let mt = masked.trim();
        if mt.is_empty() {
            continue;
        }
        let norm_sp: String =
            mt.replace(['(', ')'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
        let wrapped = format!(" {} ", norm_sp);
        if wrapped.contains(" if False else ") || wrapped.contains(" if True else ") {
            defects.push(format!("line {} contains dead ternary `if False/True else`", idx + 1));
        }
        let is_assert_line =
            mt == "assert" || mt.starts_with("assert ") || mt.starts_with("assert(");
        if is_assert_line {
            in_assert = true;
            paren = 0;
        }
        if in_assert {
            let norm = format!(" {} ", mt);
            if norm.contains(" or True ")
                || norm.contains(" or True)")
                || norm.contains(" or True,")
                || norm.contains(" or True:")
                || norm.contains(" True or ")
                || mt.ends_with(" or True")
            {
                defects
                    .push(format!("line {} contains tautological `or True` in assertion", idx + 1));
            }
            paren += mt.matches('(').count() as i32 + mt.matches('[').count() as i32
                - mt.matches(')').count() as i32
                - mt.matches(']').count() as i32;
            if paren <= 0 {
                in_assert = false;
                paren = 0;
            }
        }
    }
}

fn scan_python_shape0_only_defects(content: &str, defects: &mut Vec<String>) {
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let tr = lines[i].trim_start();
        if !(tr.starts_with("def test_") || tr.starts_with("async def test_")) {
            i += 1;
            continue;
        }
        let ind = lines[i].len() - tr.len();
        let mut end = i + 1;
        while end < lines.len() {
            let ltr = lines[end].trim_start();
            let lind = lines[end].len() - ltr.len();
            if !ltr.is_empty()
                && !ltr.starts_with('#')
                && lind <= ind
                && (ltr.starts_with("def ")
                    || ltr.starts_with("async def ")
                    || ltr.starts_with("class "))
            {
                break;
            }
            end += 1;
        }
        let bm: Vec<(usize, String)> =
            (i..end).map(|li| (li, mask_python_strings_and_comments(lines[li]))).collect();
        let bc: String = bm
            .iter()
            .map(|(_, m)| m.chars().filter(|c| !c.is_whitespace()).collect::<String>())
            .collect();
        for (li, m) in &bm {
            let t = m.trim();
            if !(t.starts_with("assert ") || t.starts_with("assert(")) {
                continue;
            }
            let body = t.strip_prefix("assert").unwrap_or("").trim_start();
            if let Some(pos) = body.find(".shape[0]") {
                let after = body[pos + 9..].trim_start();
                if !after.starts_with("==") {
                    continue;
                }
                let base: String = body[..pos]
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                let base = base.trim_start_matches('.');
                if base.is_empty() {
                    continue;
                }
                let full = bc.contains(&format!("{base}.shape=="))
                    || bc.contains(&format!("{base}.shape)=="))
                    || bc.contains(&format!("{base}.shape[1]"))
                    || bc.contains(&format!("{base}.shape[2]"));
                if !full {
                    defects.push(format!("line {} checks only `{base}.shape[0] ==`", li + 1));
                }
            }
        }
        i = end;
    }
}

pub(crate) fn python_test_tautology_defects(path: &str, content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    if !is_python_test_file(path) {
        return defects;
    }
    scan_python_ternary_and_or_true_defects(content, &mut defects);
    scan_python_shape0_only_defects(content, &mut defects);
    defects
}
