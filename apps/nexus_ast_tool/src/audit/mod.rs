mod heal;
mod helpers;
mod report;

use anyhow::Result;
use helpers::run_project_test_suite;
use nexus_ast_tool::polyglot::{PolyglotScanner, SecurityFinding, SecurityRule};
use nexus_ast_tool::sandbox::HealSandbox;
use nexus_ast_tool::sarif::AuditFindingRecord;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct AuditConfig {
    pub path: PathBuf,
    pub repo: Option<String>,
    pub ai_triage: bool,
    pub auto_heal: bool,
    pub sandbox_verify: bool,
    pub poc_verify: bool,
    pub generate_report: bool,
    pub format: String,
    pub sarif_out: Option<PathBuf>,
    pub json_out: Option<PathBuf>,
    pub branch_fix: bool,
    pub run_tests: bool,
    pub hold: bool,
    pub hold_dir: PathBuf,
}

pub(super) struct AuditState {
    pub report_md: String,
    pub actionable_count: usize,
    pub fixed_count: usize,
    pub failed_fix_count: usize,
    pub unconfirmed_count: usize,
    pub already_resolved_count: usize,
    pub safe_count: usize,
    pub unknown_count: usize,
    pub triage_error_count: usize,
    pub audit_records: Vec<AuditFindingRecord>,
    pub sandbox_modified_files: Vec<PathBuf>,
    pub written_files: Vec<PathBuf>,
}

impl AuditState {
    fn new() -> Self {
        Self {
            report_md: String::from("# 🛡️ Nexus Singularity Bug Bounty Report\n\n"),
            actionable_count: 0,
            fixed_count: 0,
            failed_fix_count: 0,
            unconfirmed_count: 0,
            already_resolved_count: 0,
            safe_count: 0,
            unknown_count: 0,
            triage_error_count: 0,
            audit_records: Vec::new(),
            sandbox_modified_files: Vec::new(),
            written_files: Vec::new(),
        }
    }
}

pub fn run_audit(cfg: AuditConfig) -> Result<()> {
    if cfg.hold && !(cfg.auto_heal && cfg.sandbox_verify) {
        return Err(anyhow::anyhow!("--hold requires --auto-heal and --sandbox-verify"));
    }
    let (scan_path, branch_name) =
        prepare_scan_target(&cfg.path, cfg.repo.as_deref(), cfg.branch_fix)?;

    println!(
        "==> [Security Auditor] Commencing AST vulnerability scan on: {}",
        scan_path.display()
    );
    let rules_dir = {
        let cwd_rules = PathBuf::from("apps/nexus_ast_tool/rules");
        if cwd_rules.exists() {
            cwd_rules
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("rules")
        }
    };
    let rules = PolyglotScanner::load_rules(&rules_dir);
    println!(
        "==> [Rules Engine] Loaded {} dynamic security rules from {:?}",
        rules.len(),
        rules_dir
    );

    let mut findings = PolyglotScanner::scan_security_vulnerabilities(&scan_path, &rules);
    let mut state = AuditState::new();
    let heal_sandbox = if cfg.auto_heal && cfg.sandbox_verify {
        let sb = HealSandbox::create(&scan_path)?;
        println!("==> [Sandbox] Isolated remediation workspace: {}", sb.sandbox_root.display());
        Some(sb)
    } else {
        None
    };

    if findings.is_empty() {
        println!("==> [Security Auditor] No obvious dangerous sinks found. Codebase looks clean!");
    } else {
        println!(
            "==> [Security Auditor] WARNING: Discovered {} potential vulnerabilities.",
            findings.len()
        );
        if cfg.ai_triage || cfg.auto_heal {
            println!("\n==> [Processing] Analyzing {} finding(s)...", findings.len());
            findings.sort_by(|a, b| {
                a.path.cmp(&b.path).then(a.sink_start_line.cmp(&b.sink_start_line))
            });
            for finding in findings {
                process_finding(finding, &cfg, &rules, &heal_sandbox, &mut state)?;
            }
        } else {
            report::record_untriaged_findings(&findings, &mut state);
        }
    }

    let test_target_root = heal_sandbox
        .as_ref()
        .map(|sb| sb.sandbox_root.clone())
        .unwrap_or_else(|| scan_path.clone());
    let tests_outcome =
        if cfg.run_tests { run_project_test_suite(&test_target_root) } else { None };
    let tests_passed = tests_outcome.unwrap_or(true);
    let remediation_clean = state.failed_fix_count == 0
        && state.unknown_count == 0
        && state.triage_error_count == 0
        && state.unconfirmed_count == 0
        && state.actionable_count == (state.fixed_count + state.already_resolved_count)
        && tests_passed;

    log_debug_summary(&state, tests_passed, cfg.hold);
    report::finalize_sandbox(&heal_sandbox, cfg.hold, &cfg.hold_dir, tests_passed, &state)?;
    if cfg.generate_report {
        report::write_reports(
            &cfg,
            &mut state,
            &rules,
            &scan_path,
            tests_outcome,
            tests_passed,
            remediation_clean,
        )?;
    }
    if cfg.branch_fix && state.fixed_count > 0 && remediation_clean {
        commit_remediation_branch(&scan_path, &branch_name, state.fixed_count);
    }
    if cfg.auto_heal && !remediation_clean {
        std::process::exit(2);
    }
    Ok(())
}

fn prepare_scan_target(
    path: &Path,
    repo: Option<&str>,
    branch_fix: bool,
) -> Result<(PathBuf, String)> {
    let path = path.to_path_buf();
    let repo = repo.map(str::to_string);
    let mut scan_path = path.clone();
    let mut branch_name = String::new();

    if let Some(repo_url) = repo {
        scan_path = std::env::temp_dir().join(format!("nexus_audit_target_{}", std::process::id()));
        if scan_path.exists() {
            fs::remove_dir_all(&scan_path)?;
        }
        println!("==> [Git] Cloning target repository: {}...", repo_url);
        let status = Command::new("git")
            .args(["clone", "--depth", "1", &repo_url, scan_path.to_str().unwrap()])
            .status()?;
        if !status.success() {
            return Err(anyhow::anyhow!("Failed to clone repository"));
        }
    }

    if branch_fix {
        // Check if working tree has uncommitted modifications
        let status_out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&scan_path)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();

        if !status_out.is_empty() {
            println!(
                "==> [Git Automation Warning] Working directory contains uncommitted changes. Branching will include dirty state."
            );
        }

        let ts =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        branch_name = format!("nexus/security-remediation-{}", ts);
        println!("==> [Git Automation] Creating isolated remediation branch: {}...", branch_name);
        let _ = Command::new("git")
            .args(["checkout", "-b", &branch_name])
            .current_dir(&scan_path)
            .output();
    }
    Ok((scan_path, branch_name))
}

fn triage_finding(
    finding: &SecurityFinding,
    ai_triage: bool,
) -> std::result::Result<(String, String, String), String> {
    let triage_result: Result<(String, String, String), String> = if ai_triage {
        let triage_snippet = if finding.taint_path.is_empty() {
            finding.source_snippet.clone()
        } else {
            format!(
                "{}\n// Static taint trace: {}",
                finding.source_snippet,
                finding.taint_path.join(" -> ")
            )
        };
        nexus_ast_tool::client::ApiClient::triage_vulnerability(
            &finding.pattern_name,
            &triage_snippet,
        )
        .map_err(|e| e.to_string())
    } else {
        Ok((
            "EXPLOITABLE".to_string(),
            finding.severity.clone(),
            "Auto-heal mode - no LLM triage".to_string(),
        ))
    };
    triage_result
}

fn process_finding(
    finding: SecurityFinding,
    cfg: &AuditConfig,
    rules: &[SecurityRule],
    heal_sandbox: &Option<HealSandbox>,
    state: &mut AuditState,
) -> Result<()> {
    let file_source = match fs::read_to_string(&finding.path) {
        Ok(s) => s,
        Err(_) => return Ok(()),
    };

    if !file_source.contains(&finding.sink_text) {
        state.already_resolved_count += 1;
        return Ok(());
    }

    println!(
        "\n    [?] Evaluating {} at line {} in {}...",
        finding.pattern_name.to_uppercase(),
        finding.sink_start_line,
        finding.path.file_name().unwrap_or_default().to_string_lossy()
    );
    let file_path_str = finding.path.display().to_string();
    let lang_str = format!("{:?}", finding.language);

    match triage_finding(&finding, cfg.ai_triage) {
        Ok((state_raw, llm_severity, reason)) => {
            let classification = match state_raw.trim().to_uppercase().as_str() {
                "EXPLOITABLE" => "EXPLOITABLE",
                "SAFE" => "SAFE",
                _ => "UNKNOWN",
            };
            if classification == "EXPLOITABLE" {
                state.actionable_count += 1;
                println!(
                    "        [🔴 EXPLOITABLE] Rule severity: {} (model said: {})",
                    finding.severity, llm_severity
                );
                println!("        [🧠 AI Reasoning] {}", reason);

                state.report_md.push_str(&format!(
                    "## 🚨 Vulnerability: {}\n",
                    finding.pattern_name.to_uppercase()
                ));
                state.report_md.push_str(&format!("- **Severity:** {}\n", finding.severity));
                state.report_md.push_str(&format!(
                    "- **File:** `{}` (Sink lines {}-{})\n\n",
                    file_path_str, finding.sink_start_line, finding.sink_end_line
                ));
                state.report_md.push_str(&format!("### Description\n{}\n\n", reason));
                state.report_md.push_str(&format!(
                    "### Vulnerable Code\n```{}\n{}\n```\n\n",
                    lang_str.to_lowercase(),
                    finding.patch_snippet
                ));

                if cfg.auto_heal {
                    return heal::auto_heal_finding(
                        &finding,
                        classification,
                        &reason,
                        &llm_severity,
                        &lang_str,
                        rules,
                        cfg.poc_verify,
                        heal_sandbox,
                        state,
                    );
                }
                state.audit_records.push(AuditFindingRecord {
                    finding: finding.clone(),
                    triage_state: classification.to_string(),
                    triage_reason: Some(reason.clone()),
                    model_severity: Some(llm_severity.clone()),
                    remediation_status: "NOT_ATTEMPTED".to_string(),
                    remediation_detail: None,
                    poc_verified: None,
                });
                state.report_md.push_str("---\n\n");
            } else if classification == "SAFE" {
                state.safe_count += 1;
                println!("        [🟢 SAFE] Explicitly classified safe.");
                state.audit_records.push(AuditFindingRecord {
                    finding: finding.clone(),
                    triage_state: "SAFE".to_string(),
                    triage_reason: Some(reason.clone()),
                    model_severity: Some(llm_severity.clone()),
                    remediation_status: "NOT_ATTEMPTED".to_string(),
                    remediation_detail: None,
                    poc_verified: None,
                });
            } else {
                state.unknown_count += 1;
                println!(
                        "        [🟡 UNKNOWN] Security state cannot be established without assumptions."
                    );
                state.audit_records.push(AuditFindingRecord {
                    finding: finding.clone(),
                    triage_state: "UNKNOWN".to_string(),
                    triage_reason: Some(reason.clone()),
                    model_severity: Some(llm_severity.clone()),
                    remediation_status: "NOT_ATTEMPTED".to_string(),
                    remediation_detail: None,
                    poc_verified: None,
                });
            }
        }
        Err(e) => {
            state.triage_error_count += 1;
            println!("        [⚠️ API Error] {}", e);
        }
    }
    Ok(())
}

fn log_debug_summary(state: &AuditState, tests_passed: bool, hold: bool) {
    eprintln!(
        ">>> [DEBUG] tests_passed={} fixed_count={} modified_files={} hold={}",
        tests_passed,
        state.fixed_count,
        state.written_files.len(),
        hold
    );
    eprintln!(
        ">>> [DEBUG] failed_fix_count={} unconfirmed_count={} actionable={}",
        state.failed_fix_count, state.unconfirmed_count, state.actionable_count
    );
    for (i, rec) in state.audit_records.iter().enumerate() {
        eprintln!(
            ">>> [DEBUG] rec[{}] pattern={} status={} path={}",
            i,
            rec.finding.pattern_name,
            rec.remediation_status,
            rec.finding.path.display()
        );
    }
}

fn commit_remediation_branch(scan_path: &Path, branch_name: &str, fixed_count: usize) {
    println!("\n==> [Git Automation] Staging verified fixes & creating commit...");
    let _ = Command::new("git").args(["add", "."]).current_dir(scan_path).output();
    let commit_msg = format!(
        "chore(security): automated remediation of {} vulnerabilities via AthenaFusionX",
        fixed_count
    );
    let commit_status =
        Command::new("git").args(["commit", "-m", &commit_msg]).current_dir(scan_path).status();
    if commit_status.map(|s| s.success()).unwrap_or(false) {
        println!(
            "    [🚀 Git Commit OK] Branch `{}` is ready for Pull Request creation.",
            branch_name
        );
    }
}
