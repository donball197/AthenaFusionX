use super::is_python_test_file;

struct ParsedReferenceHelpers {
    ref_names: Vec<String>,
    ref_bodies: Vec<(String, String)>,
    trivial_refs: Vec<String>,
}

fn extract_def_signature_and_body(
    lines: &[&str],
    idx: usize,
    rest: &str,
    def_indent: usize,
) -> (Vec<String>, Vec<String>, usize) {
    let mut sig_end = idx;
    let mut pdepth: i32 = rest.matches('(').count() as i32 - rest.matches(')').count() as i32;
    let mut sig_buf = rest.to_string();
    while pdepth > 0 && sig_end + 1 < lines.len() {
        sig_end += 1;
        let sl = lines[sig_end];
        sig_buf.push(' ');
        sig_buf.push_str(sl.trim());
        pdepth += sl.matches('(').count() as i32 - sl.matches(')').count() as i32;
    }
    let params: Vec<String> = sig_buf
        .split('(')
        .nth(1)
        .and_then(|s| s.split(')').next())
        .unwrap_or("")
        .split(',')
        .filter_map(|p| {
            let p = p
                .split('=')
                .next()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('*')
                .trim();
            if p.is_empty() || p == "self" || p == "cls" {
                None
            } else {
                Some(p.to_string())
            }
        })
        .collect();

    let mut body_lines: Vec<String> = Vec::new();
    if let Some(inline) = sig_buf.find('(').and_then(|o| {
        let mut depth = 0usize;
        for (off, ch) in sig_buf[o..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let ap = &sig_buf[o + off + 1..];
                        let (_, t) = ap.split_once(':')?;
                        let ts = t.trim();
                        let ok = !ts.is_empty() && !ts.starts_with('#');
                        return ok.then(|| ts.to_string());
                    }
                }
                _ => {}
            }
        }
        None
    }) {
        body_lines.push(inline);
    }

    let mut in_docstring: Option<&str> = None;
    let mut k = sig_end + 1;
    while k < lines.len() {
        let b = lines[k];
        let bt = b.trim();
        if !bt.is_empty() && (b.len() - b.trim_start().len()) <= def_indent {
            break;
        }
        if let Some(q) = in_docstring {
            if bt.contains(q) {
                in_docstring = None;
            }
            k += 1;
            continue;
        }
        if bt.starts_with("\"\"\"") || bt.starts_with("'''") {
            let q = if bt.starts_with("\"\"\"") { "\"\"\"" } else { "'''" };
            let rest_doc = &bt[3..];
            if !rest_doc.contains(q) {
                in_docstring = Some(q);
            }
            k += 1;
            continue;
        }
        if !bt.is_empty() && !bt.starts_with('#') {
            body_lines.push(bt.to_string());
        }
        k += 1;
    }

    (params, body_lines, k)
}

fn is_trivial_ref_helper(params: &[String], body_lines: &[String], body_joined: &str) -> bool {
    let math_body = [
        "torch.manual_seed",
        "torch.cuda.manual_seed",
        "torch.no_grad",
        "torch.inference_mode",
        "torch.enable_grad",
        "torch.set_grad_enabled",
        "torch.device",
        "torch.dtype",
        "torch.float",
        "torch.bfloat16",
        "torch.int",
        "torch.long",
        "torch.bool",
        "torch.Tensor",
        "torch.Size",
        "torch.nn.",
    ]
    .iter()
    .fold(body_joined.to_string(), |acc, b| acc.replace(b, ""));
    let has_math_or_weights = [
        ".weight",
        ".bias",
        "@",
        "torch.",
        "F.",
        "nn.functional.",
        "math.",
        "np.",
        "numpy.",
        "matmul",
        "bmm",
        "einsum",
        "for ",
        "range(",
        "sum(",
        ".rsqrt",
        ".softmax",
        ".silu",
        ".gelu",
        ".sigmoid",
        ".tanh",
        ".mean(",
        ".sum(",
        ".pow(",
        ".sqrt(",
        " + ",
        " - ",
        " * ",
        " / ",
        "_ref",
    ]
    .iter()
    .any(|tok| math_body.contains(tok));
    let calls_param_directly = params.iter().any(|p| {
        body_joined.contains(&format!("{}(", p)) || body_joined.contains(&format!("{}.forward(", p))
    });
    let calls_local_inst = body_lines.iter().any(|l| {
        let Some((lhs, rhs)) = l.split_once('=') else {
            return false;
        };
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if lhs.is_empty()
            || !lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || rhs.starts_with('=')
        {
            return false;
        }
        let callee = rhs.split('(').next().unwrap_or("").trim();
        let cls = callee.rsplit('.').next().unwrap_or(callee);
        let is_cls =
            cls.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && rhs.contains('(');
        is_cls
            && (body_joined.contains(&format!("{lhs}("))
                || body_joined.contains(&format!("{lhs}.forward(")))
    });
    (!has_math_or_weights && body_lines.len() <= 5)
        || ((calls_param_directly || calls_local_inst) && !has_math_or_weights)
}

fn collect_reference_helpers(lines: &[&str]) -> ParsedReferenceHelpers {
    let mut ref_names: Vec<String> = Vec::new();
    let mut ref_bodies: Vec<(String, String)> = Vec::new();
    let mut trivial_refs: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let raw = lines[idx];
        let ts = raw.trim_start();
        let after = ts.strip_prefix("def ").or_else(|| ts.strip_prefix("async def "));
        if let Some(rest) = after {
            let name = rest.split('(').next().unwrap_or("").trim();
            if name.starts_with("_ref") || name.starts_with("_reference") {
                let def_indent = raw.len() - ts.len();
                let (params, body_lines, next_idx) =
                    extract_def_signature_and_body(lines, idx, rest, def_indent);
                let body_joined = body_lines.join("\n");
                if is_trivial_ref_helper(&params, &body_lines, &body_joined) {
                    if !trivial_refs.iter().any(|n| n == name) {
                        trivial_refs.push(name.to_string());
                    }
                } else if !ref_names.iter().any(|n| n == name) {
                    ref_names.push(name.to_string());
                    ref_bodies.push((name.to_string(), body_joined));
                }
                idx = next_idx;
                continue;
            }
        }
        idx += 1;
    }

    ParsedReferenceHelpers { ref_names, ref_bodies, trivial_refs }
}

fn calls_python_ident(hay: &str, ident: &str) -> bool {
    let bytes = hay.as_bytes();
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    hay.match_indices(ident).any(|(pos, _)| {
        let left_ok = pos == 0 || !is_id(bytes[pos - 1]);
        let end = pos + ident.len();
        let right_ok = end == bytes.len() || !is_id(bytes[end]);
        left_ok && right_ok
    })
}

fn count_test_ref_usage(
    lines: &[&str],
    ref_names: &[String],
    ref_bodies: &[(String, String)],
) -> (usize, Vec<String>) {
    let mut tests_using_ref = 0usize;
    let mut reachable_refs: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let raw = lines[i];
        let ts = raw.trim_start();
        if ts.starts_with("def test_") || ts.starts_with("async def test_") {
            let def_indent = raw.len() - ts.len();
            let mut body = String::new();
            let mut j = i + 1;
            while j < lines.len() {
                let b = lines[j];
                let bt = b.trim();
                if !bt.is_empty() && (b.len() - b.trim_start().len()) <= def_indent {
                    break;
                }
                body.push_str(b);
                body.push('\n');
                j += 1;
            }
            let mut used = false;
            for r in ref_names {
                if calls_python_ident(&body, r) {
                    used = true;
                    if !reachable_refs.iter().any(|x| x == r) {
                        reachable_refs.push(r.clone());
                    }
                }
            }
            if used {
                tests_using_ref += 1;
            }
            i = j;
        } else {
            i += 1;
        }
    }

    loop {
        let mut changed = false;
        for (caller, rbody) in ref_bodies {
            if !reachable_refs.iter().any(|x| x == caller) {
                continue;
            }
            for r in ref_names {
                if !reachable_refs.iter().any(|x| x == r) && calls_python_ident(rbody, r) {
                    reachable_refs.push(r.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    (tests_using_ref, reachable_refs)
}

fn find_adhoc_mock_stub_line(lines: &[&str]) -> Option<usize> {
    for (ln_idx, raw_line) in lines.iter().enumerate() {
        let lt = raw_line.trim();
        if lt.starts_with('#') {
            continue;
        }
        if lt.contains("type(")
            && lt.contains("(),")
            && (lt.contains("lambda ") || lt.contains("torch.randn"))
        {
            return Some(ln_idx + 1);
        }
    }
    None
}

/// Deterministic test-methodology check when an objective explicitly requests
/// independent reference implementations (e.g. `_ref_*` helpers using explicit
/// loops/matmul) for Python test files. Rejects missing or dead `_ref_*` helpers
/// so a single ` @ ` or `.zero_()` weight tautology cannot masquerade as
/// numerical verification.
pub(crate) fn python_test_reference_defects(
    objective: &str,
    path: &str,
    content: &str,
) -> Vec<String> {
    let mut defects = Vec::new();
    if !is_python_test_file(path) {
        return defects;
    }
    let obj_l = objective.to_ascii_lowercase();
    if !(obj_l.contains("reference implementation")
        || obj_l.contains("independent reference")
        || obj_l.contains("explicit loops"))
    {
        return defects;
    }

    let lines: Vec<&str> = content.lines().collect();
    let parsed = collect_reference_helpers(&lines);

    if !parsed.trivial_refs.is_empty() {
        defects.push(format!(
            "reference helper(s) {} appear to be trivial pass-through wrappers calling the module under test (`return module(...)`) rather than independent reference math; rewrite `_ref_*` helpers using explicit loops/matmul/indexing over `.weight`/`.bias` parameters",
            parsed.trivial_refs.join(", ")
        ));
        return defects;
    }

    if parsed.ref_names.len() < 2 {
        defects.push(format!(
            "objective requires independent reference implementations (`_ref_*` helpers re-derived with explicit loops/matmul using each module's actual weights), found {}; write genuine `_ref_*` helpers for math-bearing components and avoid `.zero_()` weight tautologies",
            parsed.ref_names.len()
        ));
        return defects;
    }

    let (tests_using_ref, reachable_refs) =
        count_test_ref_usage(&lines, &parsed.ref_names, &parsed.ref_bodies);
    if tests_using_ref < 2 {
        defects.push(format!(
            "found `{}` helper(s) ({}) but only {} `def test_*` function(s) invoke them; cross-check non-zero seeded module outputs against `_ref_*` outputs across math components",
            parsed.ref_names.len(),
            parsed.ref_names.join(", "),
            tests_using_ref
        ));
    }
    let unused_refs: Vec<String> = parsed
        .ref_names
        .iter()
        .filter(|r| !reachable_refs.iter().any(|x| x == *r))
        .cloned()
        .collect();
    if !unused_refs.is_empty() {
        defects.push(format!(
            "reference helper(s) {} are defined but never called by any `def test_*`; invoke them to verify seeded module outputs or remove dead stubs",
            unused_refs.join(", ")
        ));
    }

    if let Some(line_no) = find_adhoc_mock_stub_line(&lines) {
        defects.push(format!(
            "line {} constructs an ad-hoc `type(..., (), ...)` mock stub with `lambda`/`torch.randn`; instantiate the real model class (e.g. `GLM53FlashFromScratch(ModelConfig(...))`) with `.eval()` and `torch.no_grad()` instead",
            line_no
        ));
    }

    defects
}

#[cfg(test)]
mod reference_implementation_tests {
    use super::python_test_reference_defects;

    const OBJ: &str = "Write pytest unit tests with independent reference implementations (_ref_*) using explicit loops/matmul.";

    #[test]
    fn rejects_trivial_passthrough_ref_helpers() {
        let bad = r#"import pytest

def _ref_attn(hidden_states, module):
    return module(hidden_states)

def _ref_mlp(x, layer):
    return layer.forward(x)

def test_attn():
    assert _ref_attn(None, None) is None

def test_mlp():
    assert _ref_mlp(None, None) is None
"#;
        let d = python_test_reference_defects(OBJ, "tests/test_vision_unit.py", bad);
        assert!(d.iter().any(|m| m.contains("trivial pass-through")), "{d:?}");
    }

    #[test]
    fn accepts_genuine_weight_based_ref_helpers() {
        let good = r#"import torch

def _ref_linear(x, layer):
    out = x @ layer.weight.t()
    if layer.bias is not None:
        out = out + layer.bias
    return out

def _ref_rmsnorm(x, norm):
    rms = torch.rsqrt(x.pow(2).mean(-1, keepdim=True) + norm.eps)
    return x * rms * norm.weight

def test_linear():
    assert _ref_linear is not None

def test_rmsnorm():
    assert _ref_rmsnorm is not None
"#;
        let d = python_test_reference_defects(OBJ, "tests/test_vision_unit.py", good);
        assert!(d.is_empty(), "unexpected defects: {:?}", d);
    }

    #[test]
    fn rejects_multiline_sig_passthrough_ref() {
        let bad = concat!(
            "import torch\n",
            "def _ref_x(\n",
            "    x: torch.Tensor,\n",
            "    layer,\n",
            ") -> torch.Tensor:\n",
            "    return layer(x)\n",
            "def _ref_y(x, m): return m(x)\n",
            "def test_a(): assert _ref_x is not None\n",
            "def test_b(): assert _ref_y is not None\n",
        );
        let d = python_test_reference_defects(OBJ, "tests/test_t.py", bad);
        assert!(d.iter().any(|x| x.contains("trivial pass-through")), "{d:?}");
    }

    #[test]
    fn rejects_seeded_local_class_wrapper_with_no_grad() {
        let bad = concat!(
            "import torch\n",
            "def _ref_linear(x, m):\n",
            "    return x @ m.weight.t()\n",
            "def _ref_vision(cfg, images):\n",
            "    torch.manual_seed(42)\n",
            "    enc = MiniGLMVisionEncoder(cfg, 16)\n",
            "    with torch.no_grad():\n",
            "        return enc(images)\n",
            "def test_a(): assert _ref_linear is not None\n",
            "def test_b(): assert _ref_vision is not None\n",
        );
        let d = python_test_reference_defects(OBJ, "tests/test_v.py", bad);
        assert!(d.iter().any(|x| x.contains("_ref_vision")), "{d:?}");
    }

    #[test]
    fn rejects_unused_ref_helper_when_two_tests_use_others() {
        let bad = concat!(
            "import torch\n",
            "def _ref_a(x, m): return x @ m.weight.t()\n",
            "def _ref_b(x, m): return x + m.bias\n",
            "def _ref_unused(x, m): return x @ m.weight.t()\n",
            "def test_a(): assert _ref_a is not None\n",
            "def test_b(): assert _ref_b is not None\n",
        );
        let d = python_test_reference_defects(OBJ, "tests/test_v.py", bad);
        assert!(d.iter().any(|x| x.contains("_ref_unused") && x.contains("never called")), "{d:?}");
    }
}
