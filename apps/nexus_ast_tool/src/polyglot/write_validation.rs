use super::{PolyglotScanner, SupportedLanguage};
use std::path::{Path, PathBuf};

fn is_test_source_path(path: &Path) -> bool {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    name.starts_with("test_")
        || name.ends_with("_test.rs")
        || name.ends_with("_test.go")
        || name.ends_with(".spec.ts")
        || name.ends_with(".test.ts")
        || name.ends_with(".spec.js")
        || name.ends_with(".test.js")
}

pub fn validate_code_write(path: &Path, prev_source: &str, new_source: &str) -> Vec<String> {
    let mut defects = Vec::new();
    let Some(lang) = SupportedLanguage::from_path(path) else {
        return defects;
    };
    if lang != SupportedLanguage::Python {
        let orig_err = if prev_source.trim().is_empty() {
            Some(0)
        } else {
            lang.tree_sitter_error_count_for_path(path, prev_source)
        };
        let new_err = lang.tree_sitter_error_count_for_path(path, new_source);
        match (orig_err, new_err) {
            (Some(oe), Some(ne)) if ne > oe => {
                defects.push(format!("tree-sitter syntax check failed ({} parse errors)", ne));
            }
            (_, None) => {
                defects.push("tree-sitter syntax parse unavailable".into());
            }
            _ => {}
        }
    }
    if matches!(lang, SupportedLanguage::JavaScript | SupportedLanguage::TypeScript) {
        if new_source.contains(".query(") || new_source.contains(".execute(") {
            if let Err(e) = PolyglotScanner::verify_sqli_patch(lang, prev_source, new_source) {
                defects.push(e);
            }
        }
        if !is_test_source_path(path) {
            if let Err(e) = PolyglotScanner::verify_xss_patch(lang, prev_source, new_source) {
                defects.push(e);
            }
        }
    }
    if !is_test_source_path(path) {
        let rules_dir = std::env::var("NEXUS_AST_RULES_DIR")
            .ok()
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .or_else(|| {
                let p = PathBuf::from("apps/nexus_ast_tool/rules");
                p.exists().then_some(p)
            })
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("rules"));
        if rules_dir.exists() {
            let rules = PolyglotScanner::load_rules(&rules_dir);
            let mut base_counts: std::collections::HashMap<(String, String), usize> =
                std::collections::HashMap::new();
            if !prev_source.trim().is_empty() {
                for f in PolyglotScanner::scan_source(path, prev_source, &rules) {
                    let k = (f.pattern_name, f.patch_snippet.trim().to_string());
                    *base_counts.entry(k).or_insert(0) += 1;
                }
            }
            let mut seen: std::collections::HashMap<(String, String), usize> =
                std::collections::HashMap::new();
            for f in PolyglotScanner::scan_source(path, new_source, &rules) {
                let key = (f.pattern_name.clone(), f.patch_snippet.trim().to_string());
                let idx = seen.entry(key.clone()).or_insert(0);
                *idx += 1;
                let base = base_counts.get(&key).copied().unwrap_or(0);
                if *idx > base {
                    defects.push(format!(
                        "security rule {} ({}) near line {}: fix unsafe sink",
                        f.pattern_name, f.severity, f.sink_start_line
                    ));
                }
            }
        }
    }
    defects
}

#[cfg(test)]
mod semantic_rule_tests {
    use super::*;

    #[test]
    fn rejects_sequelize_bare_array_second_arg() {
        let src = "models.sequelize.query(`SELECT * FROM Products`)";
        let bad = concat!(
            "models.sequelize.query(",
            "`SELECT * FROM Products WHERE name LIKE ?`, ",
            "[`%${criteria}%`])"
        );
        assert!(
            PolyglotScanner::verify_sqli_patch(SupportedLanguage::TypeScript, src, bad).is_err()
        );

        let good = concat!(
            "models.sequelize.query(",
            "`SELECT * FROM Products WHERE name LIKE ?`, ",
            "{ replacements: [`%${criteria}%`] })"
        );
        assert!(
            PolyglotScanner::verify_sqli_patch(SupportedLanguage::TypeScript, src, good).is_ok()
        );
    }

    #[test]
    fn rejects_one_arg_angular_sanitizer() {
        let src = "this.sanitizer.bypassSecurityTrustHtml(data.image)";
        let bad = "this.captcha = this.sanitizer.sanitize(data.image)";
        assert!(PolyglotScanner::verify_xss_patch(SupportedLanguage::TypeScript, src, bad).is_err());

        let good =
            concat!("this.captcha = this.sanitizer.sanitize(", "SecurityContext.HTML, data.image)");
        assert!(PolyglotScanner::verify_xss_patch(SupportedLanguage::TypeScript, src, good).is_ok());
    }

    #[test]
    fn rejects_mixed_sql_placeholders_and_opts() {
        let src = "models.sequelize.query(`SELECT 1`)";
        let mix = concat!(
            "models.sequelize.query('SELECT * FROM Users WHERE ",
            "email = $1 AND password = ?', { bind: [a, b] })"
        );
        assert!(
            PolyglotScanner::verify_sqli_patch(SupportedLanguage::TypeScript, src, mix).is_err()
        );
        let wrong_opt = concat!(
            "models.sequelize.query('SELECT * FROM Users WHERE ",
            "email = ?', { bind: [a] })"
        );
        assert!(PolyglotScanner::verify_sqli_patch(SupportedLanguage::TypeScript, src, wrong_opt)
            .is_err());
        let good = concat!(
            "models.sequelize.query('SELECT * FROM Users WHERE ",
            "email = $1 AND password = $2', { bind: [a, b] })"
        );
        assert!(
            PolyglotScanner::verify_sqli_patch(SupportedLanguage::TypeScript, src, good).is_ok()
        );
    }
}
