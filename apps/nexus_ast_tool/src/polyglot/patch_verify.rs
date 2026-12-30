use super::{PolyglotScanner, SupportedLanguage};

impl PolyglotScanner {
    /// Universal Polyglot Semantic Gate:
    /// Covers PHP, Python, JavaScript, and Go for SQLi and Command Injection.
    pub fn verify_semantic_integrity(
        finding_type: &str,
        lang: SupportedLanguage,
        source: &str,
        patch_snippet: &str,
    ) -> Result<(), String> {
        match finding_type {
            "SQL_INJECTION" | "GO_SQL_INJECTION" => {
                Self::verify_sqli_patch(lang, source, patch_snippet)
            }
            "PHP_COMMAND_INJECTION"
            | "OS_COMMAND"
            | "PYTHON_OS_COMMAND_INJECTION"
            | "COMMAND_INJECTION"
            | "GO_COMMAND_INJECTION" => Self::verify_cmdi_patch(lang, source, patch_snippet),
            "JS_XSS" | "TS_XSS" | "XSS" => Self::verify_xss_patch(lang, source, patch_snippet),
            _ => Ok(()),
        }
    }

    fn has_quoted_sql_placeholder(patch: &str) -> bool {
        patch.contains("'%?")
            || patch.contains("?%'")
            || patch.contains("\"%?")
            || patch.contains("?%\"")
            || patch.contains("'%$1")
            || patch.contains("$1%'")
            || patch.contains("\"%$1")
            || patch.contains("$1%\"")
    }

    fn is_valid_php_lvalue_ref(arg: &str) -> bool {
        let s = arg.trim();
        if !s.starts_with('$') || s.len() < 2 {
            return false;
        }
        let bytes = s.as_bytes();
        let mut i = 1;
        if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            return false;
        }
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        while i < bytes.len() {
            if bytes[i] == b'[' {
                let mut depth = 0i32;
                let mut in_sq = false;
                let mut in_dq = false;
                let mut esc = false;
                while i < bytes.len() {
                    let b = bytes[i];
                    if esc {
                        esc = false;
                    } else if b == b'\\' && (in_sq || in_dq) {
                        esc = true;
                    } else if b == b'\'' && !in_dq {
                        in_sq = !in_sq;
                    } else if b == b'"' && !in_sq {
                        in_dq = !in_dq;
                    } else if !in_sq && !in_dq {
                        if b == b'[' {
                            depth += 1;
                        } else if b == b']' {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                    }
                    i += 1;
                }
                if depth != 0 {
                    return false;
                }
            } else if s[i..].starts_with("->") {
                i += 2;
                if i >= bytes.len() || !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
                    return false;
                }
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            } else {
                return false;
            }
        }
        true
    }

    fn validate_php_bind_param_args(patch: &str) -> Result<(), String> {
        let mut search_from = 0usize;
        while let Some(rel) = patch[search_from..].find("bind_param(") {
            let open_idx = search_from + rel + "bind_param(".len();
            let bytes = patch.as_bytes();
            let mut p_depth = 1i32;
            let mut b_depth = 0i32;
            let mut in_sq = false;
            let mut in_dq = false;
            let mut esc = false;
            let mut args = Vec::new();
            let mut cur_start = open_idx;
            let mut i = open_idx;
            let mut closed = false;

            while i < bytes.len() {
                let b = bytes[i];
                if esc {
                    esc = false;
                } else if b == b'\\' && (in_sq || in_dq) {
                    esc = true;
                } else if b == b'\'' && !in_dq {
                    in_sq = !in_sq;
                } else if b == b'"' && !in_sq {
                    in_dq = !in_dq;
                } else if !in_sq && !in_dq {
                    match b {
                        b'(' => p_depth += 1,
                        b')' => {
                            p_depth -= 1;
                            if p_depth == 0 {
                                args.push(patch[cur_start..i].trim());
                                closed = true;
                                i += 1;
                                break;
                            }
                        }
                        b'[' => b_depth += 1,
                        b']' => b_depth -= 1,
                        b',' if p_depth == 1 && b_depth == 0 => {
                            args.push(patch[cur_start..i].trim());
                            cur_start = i + 1;
                        }
                        _ => {}
                    }
                }
                i += 1;
            }

            let is_procedural = patch[..open_idx].ends_with("mysqli_stmt_bind_param(");
            let is_method = patch[..open_idx].ends_with("->bind_param(");
            if closed && (is_procedural || is_method) {
                let ref_start = if is_procedural { 2 } else { 1 };
                if is_procedural && !args.is_empty() && !Self::is_valid_php_lvalue_ref(args[0]) {
                    return Err(format!(
                        "PHP RUNTIME ERROR: mysqli_stmt_bind_param() first arg must be a statement variable, got '{}'",
                        args[0]
                    ));
                }
                if args.len() > ref_start {
                    for arg in &args[ref_start..] {
                        if !Self::is_valid_php_lvalue_ref(arg) {
                            return Err(format!(
                                "PHP RUNTIME ERROR: bind_param() requires variable references, not expression '{}' — assign it to a local $var first",
                                arg
                            ));
                        }
                    }
                }
            }
            search_from = i.max(open_idx);
        }
        Ok(())
    }

    pub(super) fn verify_sqli_patch(lang: SupportedLanguage, source: &str, patch: &str) -> Result<(), String> {
        if Self::has_quoted_sql_placeholder(patch) {
            return Err("BROKEN SQL PLACEHOLDER: '?' or '$1' must not be inside SQL quotes like LIKE '%?%' — write LIKE ? and pass '%' + val + '%' as parameter".into());
        }
        match lang {
            SupportedLanguage::PHP => Self::verify_php_sqli_patch(source, patch),
            SupportedLanguage::Python => Self::verify_python_sqli_patch(patch),
            SupportedLanguage::JavaScript | SupportedLanguage::TypeScript => {
                Self::verify_js_sqli_patch(source, patch)
            }
            _ => Ok(()),
        }
    }

    fn verify_php_sqli_patch(source: &str, patch: &str) -> Result<(), String> {
        if patch.contains("->get_result()")
            && !patch.contains("->prepare(")
            && !patch.contains("->bind_param(")
        {
            return Err("INCOMPLETE PATCH REJECTED: get_result() without preceding prepare()/bind_param()".into());
        }
        let has_var_prepare =
            patch.contains("->prepare($") || patch.contains("mysqli_prepare($con, $");
        if has_var_prepare && !patch.contains('?') {
            return Err("SECURITY THEATER REJECTED: prepare() called with raw variable without parameterized template".into());
        }

        if patch.contains("->prepare(") || patch.contains("mysqli_prepare(") {
            let placeholder_count = patch.matches('?').count();
            if placeholder_count == 0
                && (patch.contains("WHERE")
                    || patch.contains("where")
                    || patch.contains("VALUES")
                    || patch.contains("values")
                    || patch.contains("SET")
                    || patch.contains("set"))
            {
                return Err("MISSING PLACEHOLDERS: SQL query inside prepare() contains 0 '?' parameter markers".into());
            }
            if placeholder_count > 0 && !patch.contains("bind_param") {
                return Err(format!(
                    "UNBOUND PLACEHOLDERS: Query contains {} '?' placeholder(s) but bind_param was omitted",
                    placeholder_count
                ));
            }
            Self::validate_php_bind_param_args(patch)?;

            let mut start_idx = 0;
            while let Some(pos) = patch[start_idx..].find('$') {
                let abs_pos = start_idx + pos;
                let var_part = &patch[abs_pos..];
                let end_pos = var_part
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(var_part.len());
                let var_name = &var_part[..end_pos];
                start_idx = abs_pos + var_name.len().max(1);

                if matches!(
                    var_name,
                    "$con" | "$stmt" | "$result" | "$row" | "$q" | "$msg" | "$search_term"
                ) || var_name.starts_with("$_")
                {
                    continue;
                }

                let assigned_in_patch = patch.contains(&format!("{} =", var_name))
                    || patch.contains(&format!("{}=", var_name));
                if !source.contains(var_name) && !assigned_in_patch {
                    return Err(format!(
                        "HALLUCINATED SYMBOL REJECTED: Variable '{}' does not exist in the source file",
                        var_name
                    ));
                }
            }
        }
        Ok(())
    }

    fn verify_python_sqli_patch(patch: &str) -> Result<(), String> {
        if patch.contains("execute(f\"")
            || patch.contains("execute(f'")
            || patch.contains("text(f\"")
            || patch.contains("text(f'")
            || ((patch.contains("execute(\"\"\"") || patch.contains("text(\"\"\""))
                && patch.contains('{'))
        {
            return Err("UNSAFE PYTHON SQL: query uses f-string interpolation instead of bound parameters".into());
        }
        if (patch.contains("execute(") || patch.contains("text("))
            && (patch.contains(" % ") || patch.contains(".format("))
        {
            return Err("UNSAFE PYTHON SQL: query uses string formatting instead of bound parameters".into());
        }
        Ok(())
    }

    fn has_interpolated_sql_template(patch: &str, call: &str) -> bool {
        let mut idx = 0;
        while let Some(rel) = patch[idx..].find(call) {
            let after_call = idx + rel + call.len();
            let ws = patch[after_call..].len() - patch[after_call..].trim_start().len();
            let arg_start = after_call + ws;
            if patch[arg_start..].starts_with('`') {
                let bytes = patch.as_bytes();
                let mut j = arg_start + 1;
                while j < bytes.len() {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'`' {
                        break;
                    }
                    if bytes[j] == b'$' && j + 1 < bytes.len() && bytes[j + 1] == b'{' {
                        return true;
                    }
                    j += 1;
                }
            }
            idx = after_call;
        }
        false
    }

    fn verify_js_sqli_patch(source: &str, patch: &str) -> Result<(), String> {
        if Self::has_interpolated_sql_template(patch, "query(")
            || Self::has_interpolated_sql_template(patch, "execute(")
        {
            return Err(concat!(
                "UNSAFE JS SQL: query uses template literal ",
                "interpolation ${...} instead of bound params"
            )
            .into());
        }
        let seq_ctx = source.contains("sequelize") || patch.contains("sequelize");
        for call in [".query(", ".execute("] {
            for args in split_call_args_after(patch, call) {
                if args.is_empty() {
                    continue;
                }
                let sql_arg = args[0].trim();
                if seq_ctx
                    && call == ".query("
                    && args.len() >= 2
                    && args[1].trim_start().starts_with('[')
                {
                    return Err(concat!(
                        "INVALID SEQUELIZE QUERY ARGS: ",
                        "sequelize.query(sql, options) needs ",
                        "{ replacements: [...] } as 2nd arg, ",
                        "not a bare array [...]"
                    )
                    .into());
                }
                if has_top_level_plus(sql_arg) && looks_like_sql(sql_arg) {
                    return Err(concat!(
                        "UNSAFE JS SQL: query uses '+' concat ",
                        "instead of bound placeholders"
                    )
                    .into());
                }
                if args.len() == 1
                    && looks_like_sql(sql_arg)
                    && (sql_arg.contains('?') || sql_arg.contains("$1"))
                {
                    return Err(concat!(
                        "UNBOUND JS SQL PLACEHOLDER: SQL query ",
                        "has placeholders but omits 2nd arg"
                    )
                    .into());
                }
                if looks_like_sql(sql_arg) {
                    let has_q = sql_arg.contains('?');
                    let has_d = sql_arg
                        .as_bytes()
                        .windows(2)
                        .any(|w| w[0] == b'$' && matches!(w[1], b'1'..=b'9'));
                    if has_q && has_d {
                        return Err(concat!(
                            "INCONSISTENT PLACEHOLDERS: ",
                            "do not mix '?' and '$1'; ",
                            "use '?' + replacements"
                        )
                        .into());
                    }
                    if seq_ctx && call == ".query(" && args.len() >= 2 {
                        let o = &args[1];
                        if has_q && o.contains("bind:") && !o.contains("replacements:") {
                            return Err(concat!(
                                "INVALID SEQUELIZE OPT: ",
                                "'?' needs replacements, ",
                                "not bind"
                            )
                            .into());
                        }
                        if has_d && o.contains("replacements:") && !o.contains("bind:") {
                            return Err(concat!(
                                "INVALID SEQUELIZE OPT: ",
                                "'$1' needs bind, not ",
                                "replacements"
                            )
                            .into());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn verify_cmdi_patch(
        lang: SupportedLanguage,
        _source: &str,
        patch: &str,
    ) -> Result<(), String> {
        match lang {
            SupportedLanguage::PHP
                if (patch.contains("shell_exec(")
                    || patch.contains("system(")
                    || patch.contains("exec(")
                    || patch.contains("passthru("))
                    && !patch.contains("escapeshellarg(")
                    && !patch.contains("escapeshellcmd(") =>
            {
                return Err("UNSANITIZED COMMAND EXECUTION: System call does not sanitize arguments with escapeshellarg()".into());
            }
            SupportedLanguage::Python if patch.contains("shell=True") => {
                return Err("UNSAFE SUBPROCESS: subprocess call uses shell=True".into());
            }
            SupportedLanguage::JavaScript | SupportedLanguage::TypeScript
                if patch.contains("exec(") && !patch.contains("execFile(") =>
            {
                return Err("UNSAFE COMMAND EXECUTION: Use child_process.execFile with argument array instead of exec(shell_string)".into());
            }
            SupportedLanguage::Go => {
                let has_allowlist = patch.contains("map[string]bool{")
                    || patch.contains(":= map[")
                    || patch.contains("allowed :=")
                    || patch.contains("allowed =")
                    || patch.contains("allowlist :=")
                    || patch.contains("allowlist =")
                    || patch.contains("switch ");
                if !has_allowlist {
                    for call in ["exec.Command(", "exec.CommandContext("] {
                        if let Some(pos) = patch.find(call) {
                            let after = &patch[pos + call.len()..];
                            let trimmed = after.trim_start();
                            let arg_start = if call.contains("CommandContext") {
                                match trimmed.find(',') {
                                    Some(c) => trimmed[c + 1..].trim_start(),
                                    None => continue,
                                }
                            } else {
                                trimmed
                            };
                            if arg_start.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                            {
                                if let Some(close) = arg_start.find(')') {
                                    let arg = &arg_start[..close];
                                    if !arg.contains(',') && !arg.contains('"') {
                                        return Err(format!(
                                            "unsafe: user-controlled variable `{}` passed directly to {} without allowlist",
                                            arg.trim(),
                                            call.trim_end_matches('('),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn verify_xss_patch(
        lang: SupportedLanguage,
        source: &str,
        patch: &str,
    ) -> Result<(), String> {
        if !matches!(lang, SupportedLanguage::JavaScript | SupportedLanguage::TypeScript) {
            return Ok(());
        }
        let code = strip_js_comments(patch);
        let angular_ctx = source.contains("DomSanitizer")
            || source.contains("bypassSecurityTrust")
            || source.contains("SecurityContext")
            || code.contains("DomSanitizer")
            || code.contains("SecurityContext")
            || code.contains("sanitizer.sanitize(");
        if angular_ctx {
            for args in split_call_args_after(&code, ".sanitize(") {
                if args.len() == 1 && !args[0].trim().is_empty() {
                    return Err(concat!(
                        "INVALID ANGULAR DOMSANITIZER CALL: ",
                        "sanitizer.sanitize(context, value) requires ",
                        "2 args (e.g. SecurityContext.HTML, val)"
                    )
                    .into());
                }
                if args.iter().any(|a| a.contains("sanitizer.Context")) {
                    return Err(concat!(
                        "INVALID ANGULAR PROPERTY: DomSanitizer has no ",
                        ".Context property — use SecurityContext.HTML (if ",
                        "imported) or 1 as the 1st argument to sanitize()"
                    )
                    .into());
                }
                if args.iter().any(|a| a.contains("bypassSecurityTrust")) {
                    return Err(concat!(
                        "UNSAFE ANGULAR SANITIZER CALL: do not nest ",
                        "bypassSecurityTrust* inside sanitize(); pass ",
                        "SecurityContext.HTML as 1st arg"
                    )
                    .into());
                }
            }
        }
        for sink in [
            "bypassSecurityTrustHtml(",
            "bypassSecurityTrustScript(",
            "bypassSecurityTrustResourceUrl(",
        ] {
            if code.contains(sink) {
                return Err(format!("RESIDUAL XSS SINK: patch still calls {}", sink));
            }
        }
        if contains_call_ident(&code, "eval") || code.contains("new Function(") {
            return Err("RESIDUAL CODE_EXEC SINK: patch calls eval/Function".into());
        }
        Ok(())
    }
}

fn split_call_args_after(src: &str, call_suffix: &str) -> Vec<Vec<String>> {
    let mut all = Vec::new();
    let mut from = 0usize;
    let bytes = src.as_bytes();
    while let Some(rel) = src[from..].find(call_suffix) {
        let open = from + rel + call_suffix.len();
        let mut i = open;
        let mut p_depth = 1i32;
        let mut b_depth = 0i32;
        let mut c_depth = 0i32;
        let mut in_sq = false;
        let mut in_dq = false;
        let mut in_tpl = false;
        let mut tpl_expr_depth = 0i32;
        let mut esc = false;
        let mut cur_start = open;
        let mut args = Vec::new();
        while i < bytes.len() {
            let b = bytes[i];
            if esc {
                esc = false;
            } else if b == b'\\' && (in_sq || in_dq || in_tpl) {
                esc = true;
            } else if in_sq {
                if b == b'\'' {
                    in_sq = false;
                }
            } else if in_dq {
                if b == b'"' {
                    in_dq = false;
                }
            } else if in_tpl && tpl_expr_depth == 0 {
                if b == b'`' {
                    in_tpl = false;
                } else if b == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    tpl_expr_depth = 1;
                    i += 1;
                }
            } else if in_tpl && tpl_expr_depth > 0 {
                if b == b'{' {
                    tpl_expr_depth += 1;
                } else if b == b'}' {
                    tpl_expr_depth -= 1;
                }
                i += 1;
                continue;
            } else {
                match b {
                    b'\'' => in_sq = true,
                    b'"' => in_dq = true,
                    b'`' => in_tpl = true,
                    b'(' => p_depth += 1,
                    b')' => {
                        p_depth -= 1;
                        if p_depth == 0 {
                            let tail = src[cur_start..i].trim();
                            if !tail.is_empty() || !args.is_empty() {
                                args.push(tail.to_string());
                            }
                            i += 1;
                            break;
                        }
                    }
                    b'[' => b_depth += 1,
                    b']' => b_depth -= 1,
                    b'{' => c_depth += 1,
                    b'}' => c_depth -= 1,
                    b',' if p_depth == 1 && b_depth == 0 && c_depth == 0 => {
                        args.push(src[cur_start..i].trim().to_string());
                        cur_start = i + 1;
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        all.push(args);
        from = i.max(open);
    }
    all
}

fn has_top_level_plus(expr: &str) -> bool {
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut esc = false;
    while i < bytes.len() {
        let b = bytes[i];
        if esc {
            esc = false;
        } else if b == b'\\' && (in_sq || in_dq) {
            esc = true;
        } else if b == b'\'' && !in_dq {
            in_sq = !in_sq;
        } else if b == b'"' && !in_sq {
            in_dq = !in_dq;
        } else if !in_sq && !in_dq && b == b'+' {
            return true;
        }
        i += 1;
    }
    false
}

fn looks_like_sql(s: &str) -> bool {
    let u = s.to_ascii_uppercase();
    u.contains("SELECT ")
        || u.contains("INSERT ")
        || u.contains("UPDATE ")
        || u.contains("DELETE ")
        || u.contains("WHERE ")
}

fn strip_js_comments(src: &str) -> String {
    src.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

fn contains_call_ident(src: &str, name: &str) -> bool {
    let pat = format!("{}(", name);
    let mut from = 0usize;
    while let Some(rel) = src[from..].find(&pat) {
        let idx = from + rel;
        let prev_ok = idx == 0
            || (!src.as_bytes()[idx - 1].is_ascii_alphanumeric()
                && src.as_bytes()[idx - 1] != b'_'
                && src.as_bytes()[idx - 1] != b'.');
        if prev_ok {
            return true;
        }
        from = idx + pat.len();
    }
    false
}

