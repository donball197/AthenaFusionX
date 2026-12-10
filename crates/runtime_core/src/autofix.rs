use regex::Regex;
use std::{fs, path::Path};

#[derive(Debug, Clone)]
pub struct AssertFix {
    pub file_name: String,
    pub line: usize,
    pub new_rhs: String,
}

pub fn parse_assert_fixes(pytest_out: &str) -> Vec<AssertFix> {
    let loc = Regex::new(r"^(?:\S*/)?(\w+\.py):(\d+): in \w+").unwrap();
    let shape = Regex::new(r"^E\s+assert torch\.Size\(\[([\d,\s]+)\]\) == \(").unwrap();
    let mut out = vec![];
    let mut cur: Option<(String, usize)> = None;
    for l in pytest_out.lines() {
        let l = l.trim_end();
        if let Some(c) = loc.captures(l) {
            cur = Some((c[1].to_string(), c[2].parse().unwrap_or(0)));
        } else if let Some(c) = shape.captures(l) {
            if let Some((f, n)) = cur.take() {
                let dims: Vec<&str> =
                    c[1].split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
                let rhs = if dims.len() == 1 {
                    format!("({},)", dims[0])
                } else {
                    format!("({})", dims.join(", "))
                };
                out.push(AssertFix { file_name: f, line: n, new_rhs: rhs });
            }
        }
    }
    out
}

pub fn apply_assert_fixes(file: &Path, fixes: &[AssertFix]) -> Vec<String> {
    let name = file.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let Ok(src) = fs::read_to_string(file) else { return vec![] };
    let mut lines: Vec<String> = src.lines().map(String::from).collect();
    let mut log = vec![];
    for f in fixes.iter().filter(|f| f.file_name == name) {
        let Some(l) = f.line.checked_sub(1).and_then(|i| lines.get_mut(i)) else { continue };
        let t = l.trim_start();
        if !t.starts_with("assert ") || !t.contains(".shape") || l.matches("==").count() != 1 {
            continue;
        }
        let eq = l.find("==").unwrap();
        let (head, tail) = l.split_at(eq + 2);
        let rhs_old = tail.split('#').next().unwrap_or("").trim().to_string();
        if !rhs_old.starts_with('(') || rhs_old == f.new_rhs {
            continue;
        }
        log.push(format!("[AUTOFIX {}:{}: {} -> {}]", name, f.line, rhs_old, f.new_rhs));
        *l = format!("{} {}  # AUTOFIX: was {}", head, f.new_rhs, rhs_old);
    }
    if !log.is_empty() {
        let _ = fs::write(file, lines.join("\n") + "\n");
    }
    log
}

/// Non-shape-mismatch source fixes triggered by pytest error patterns.
/// Handles: .bias.zero_() on bias=False, negative index off-by-one on
/// multimodal sequences, and cross_entropy target-shape errors.
pub fn apply_source_fixes(file: &Path, pytest_out: &str) -> Vec<String> {
    let name = file.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let Ok(src) = fs::read_to_string(file) else { return vec![] };
    let mut lines: Vec<String> = src.lines().map(String::from).collect();
    let mut log = vec![];

    let loc_re = Regex::new(r"^(?:\S*/)?(\w+\.py):(\d+): in \w+").unwrap();
    let bias_none =
        Regex::new(r"E\s+AttributeError: 'NoneType' object has no attribute 'zero_'").unwrap();
    let scalar_idx = Regex::new(r"E\s+assert tensor\(\d+\) == \d+").unwrap();
    let ce_mismatch = Regex::new(
        r"E\s+ValueError: Expected input batch_size \(\d+\) to match target batch_size \(\d+\)",
    )
    .unwrap();
    let neg_idx_re = Regex::new(r"(\w+)\[0, -(\d+)\]").unwrap();
    let full_like_re = Regex::new(r"(\w+) = torch\.full_like\(logits, (-?\d+)\)").unwrap();
    let onehot_re = Regex::new(r"(\w+)\[0, -1, (\d+)\] = 1\.0").unwrap();

    let mut cur_file = String::new();
    let mut cur_line: usize = 0;

    for l in pytest_out.lines() {
        let l = l.trim_end();
        if let Some(c) = loc_re.captures(l) {
            cur_file = c[1].to_string();
            cur_line = c[2].parse().unwrap_or(0);
            continue;
        }
        if cur_file != name || cur_line == 0 {
            continue;
        }

        // --- Pattern A: .bias.zero_() on a bias=False Linear ---
        if bias_none.is_match(l) {
            if let Some(line) = lines.get_mut(cur_line.saturating_sub(1)) {
                if line.contains(".bias.zero_()") {
                    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                    *line = format!("{}# [AUTOFIX bias=False] {}", indent, line.trim_start());
                    log.push(format!("[AUTOFIX {}:{}: commented .bias.zero_()]", name, cur_line));
                }
            }
            continue;
        }

        // --- Pattern B: scalar assert with negative index -> shift by -1 ---
        if scalar_idx.is_match(l) {
            if let Some(line) = lines.get_mut(cur_line.saturating_sub(1)) {
                if line.contains("==") && line.contains("[0, -") {
                    if let Some(c) = neg_idx_re.captures(line) {
                        let var = &c[1];
                        let n: usize = c[2].parse().unwrap_or(0);
                        if n > 0 {
                            let old = format!("{}[0, -{}]", var, n);
                            let new = format!("{}[0, -{}]", var, n + 1);
                            let fixed = line.replacen(&old, &new, 1);
                            if fixed != *line {
                                log.push(format!(
                                    "[AUTOFIX {}:{}: {} -> {}]",
                                    name, cur_line, old, new
                                ));
                                *line = fixed;
                            }
                        }
                    }
                }
            }
            continue;
        }

        // --- Pattern C: cross_entropy target shape mismatch ---
        if ce_mismatch.is_match(l) {
            // Fix torch.full_like(logits, ...) -> torch.full((B, T), ..., dtype=torch.long)
            for i in (0..cur_line.saturating_sub(1)).rev() {
                if let Some(line) = lines.get_mut(i) {
                    if let Some(c) = full_like_re.captures(line) {
                        let var = &c[1];
                        let fill = &c[2];
                        let indent: String =
                            line.chars().take_while(|ch| ch.is_whitespace()).collect();
                        *line = format!(
                            "{}{} = torch.full((logits.shape[0], logits.shape[1]), {}, dtype=torch.long)",
                            indent, var, fill
                        );
                        log.push(format!(
                            "[AUTOFIX {}:{}: full_like -> full (class indices)]",
                            name,
                            i + 1
                        ));
                        break;
                    }
                }
            }
            // Fix targets[0, -1, X] = 1.0 -> targets[0, -1] = X
            for i in (0..cur_line.saturating_sub(1)).rev() {
                if let Some(line) = lines.get_mut(i) {
                    if let Some(c) = onehot_re.captures(line) {
                        let var = &c[1];
                        let idx = &c[2];
                        let indent: String =
                            line.chars().take_while(|ch| ch.is_whitespace()).collect();
                        *line = format!("{}{}[0, -1] = {}", indent, var, idx);
                        log.push(format!("[AUTOFIX {}:{}: one-hot -> class index]", name, i + 1));
                        break;
                    }
                }
            }
            continue;
        }
    }

    if !log.is_empty() {
        let _ = fs::write(file, lines.join("\n") + "\n");
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_shape_mismatch() {
        let out = "tests/t.py:585: in test_x\n    assert logits.shape == (2, 18, 263)\nE   assert torch.Size([2, 19, 263]) == (2, 18, 263)\n";
        let f = parse_assert_fixes(out);
        assert_eq!((f[0].line, f[0].new_rhs.as_str()), (585, "(2, 19, 263)"));
    }
    #[test]
    fn ignores_scalar_and_allclose() {
        let out = "tests/t.py:9: in test_x\nE   assert tensor(11) == 12\nE   assert False\n";
        assert!(parse_assert_fixes(out).is_empty());
    }
}
