//! Hard reject for stubbed code in new writes and patches.

pub fn stubs(path: &str, text: &str) -> Vec<String> {
    if path.ends_with(".rs") {
        rust_stub(text)
    } else if path.ends_with(".py") {
        python_stub(text)
    } else {
        Vec::new()
    }
}

#[cfg(test)]
pub fn find_stub(path: &str, text: &str) -> Option<String> {
    stubs(path, text).into_iter().next()
}

/// Drop-in for tokio::fs::write that refuses newly added stubs.
pub async fn write<P: AsRef<std::path::Path>, C: AsRef<[u8]>>(
    path: P,
    content: C,
) -> std::io::Result<()> {
    let name = path.as_ref().to_string_lossy().into_owned();
    let old = tokio::fs::read_to_string(path.as_ref()).await.unwrap_or_default();
    let mut before = stubs(&name, &old);
    for s in stubs(&name, &String::from_utf8_lossy(content.as_ref())) {
        match before.iter().position(|b| *b == s) {
            Some(k) => {
                before.remove(k);
            }
            None => {
                return Err(std::io::Error::other(format!(
                    "[STUB_REJECTED] {name}: `{s}`. Nothing written. Write the full implementation."
                )))
            }
        }
    }
    tokio::fs::write(path, content).await
}

fn rust_stub(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        for m in ["todo!(", "unimplemented!("] {
            if let Some(p) = t.find(m) {
                if t[..p].matches('"').count() % 2 == 0 {
                    out.push(t.to_string());
                    break;
                }
            }
        }
    }
    out
}

fn header_end(code: &str, depth: &mut i32) -> Option<usize> {
    for (k, c) in code.char_indices() {
        match c {
            '(' | '[' | '{' => *depth += 1,
            ')' | ']' | '}' => *depth -= 1,
            ':' if *depth == 0 => return Some(k),
            '#' => return None,
            _ => {}
        }
    }
    None
}

fn python_stub(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let indent = |s: &str| s.len() - s.trim_start().len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if !(t.starts_with("def ") || t.starts_with("async def ")) {
            continue;
        }
        let (mut j, mut depth, mut rest) = (i, 0, None);
        while j < lines.len() {
            if let Some(k) = header_end(lines[j], &mut depth) {
                rest = Some(lines[j][k + 1..].trim());
                break;
            }
            j += 1;
        }
        let Some(rest) = rest else { continue };
        let mut body = Vec::new();
        if !rest.is_empty() && !rest.starts_with('#') {
            body.push(rest);
        } else {
            let mut doc: Option<&str> = None;
            for l in &lines[j + 1..] {
                let s = l.trim();
                if let Some(q) = doc {
                    if s.contains(q) {
                        doc = None;
                    }
                    continue;
                }
                if s.is_empty() || s.starts_with('#') {
                    continue;
                }
                if indent(l) <= indent(line) {
                    break;
                }
                if let Some(q) = ["\"\"\"", "'''"].into_iter().find(|q| s.starts_with(q)) {
                    if !s[3..].contains(q) {
                        doc = Some(q);
                    }
                    continue;
                }
                body.push(s);
            }
        }
        if body.iter().all(|s| {
            let s = s.split('#').next().unwrap_or("").trim();
            s == "pass" || s == "..." || s.starts_with("raise NotImplementedError")
        }) {
            out.push(t.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::find_stub;

    #[test]
    fn rejects_stubs() {
        assert!(find_stub("a.rs", "fn f() {\n    todo!()\n}\n").is_some());
        assert!(find_stub("a.py", "def f():\n    pass\n").is_some());
        assert!(find_stub("a.py", "def f(x: int) -> None: ...\n").is_some());
        assert!(find_stub("a.py", "def f():\n    \"\"\"Doc.\"\"\"\n").is_some());
    }

    #[tokio::test]
    async fn write_refuses_only_new_stubs() {
        let p = std::env::temp_dir().join(format!("stub_gate_{}.rs", std::process::id()));
        std::fs::write(&p, "fn a() {\n    todo!()\n}\n").unwrap();
        let keep = "fn a() {\n    todo!()\n}\nfn b() {}\n";
        assert!(super::write(&p, keep).await.is_ok());
        let add = "fn a() {\n    todo!()\n}\nfn b() {\n    unimplemented!()\n}\n";
        assert!(super::write(&p, add).await.is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), keep);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn allows_real_code() {
        assert!(find_stub("a.rs", "// todo!()\nlet s = \"todo!()\";\n").is_none());
        let py = "def f():\n    try:\n        g()\n    except OSError:\n        pass\n";
        assert!(find_stub("a.py", py).is_none());
        assert!(find_stub("a.py", "def f(): return 1\n").is_none());
    }
}
