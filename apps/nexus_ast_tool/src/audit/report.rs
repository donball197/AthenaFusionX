use super::{AuditConfig, AuditState};
use anyhow::Result;
use nexus_ast_tool::polyglot::{SecurityFinding, SecurityRule};
use nexus_ast_tool::sandbox::HealSandbox;
use nexus_ast_tool::sarif::{render_json, render_sarif, AuditFindingRecord};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn record_untriaged_findings(findings: &[SecurityFinding], state: &mut AuditState) {
    eprintln!(
        ">>> [WARN] AUTO-HEAL REQUIRES AI TRIAGE: {} finding(s) skipped. Add --ai-triage to classify and heal.",
        findings.len()
    );
    state.unknown_count = findings.len();
    for finding in findings {
        state.report_md.push_str(&format!(
            "## ⚠️ Potential Vulnerability (untriaged): {}\n",
            finding.pattern_name.to_uppercase()
        ));
        state.report_md.push_str(&format!("- **Rule severity:** {}\n", finding.severity));
        state.report_md.push_str(&format!(
            "- **File:** `{}` (Sink lines {}-{})\n\n",
            finding.path.display(),
            finding.sink_start_line,
            finding.sink_end_line
        ));
        state.report_md.push_str(&format!(
            "### Vulnerable Code\n```{}\n{}\n```\n\n",
            format!("{:?}", finding.language).to_lowercase(),
            finding.patch_snippet
        ));
        if !finding.taint_path.is_empty() {
            state
                .report_md
                .push_str(&format!("- **Taint Trace:** `{}`\n\n", finding.taint_path.join(" -> ")));
        }
        state.report_md.push_str(
            "> Not evaluated by AI triage — rerun with `--ai-triage` to classify.\n\n---\n\n",
        );
        state.audit_records.push(AuditFindingRecord {
            finding: finding.clone(),
            triage_state: "UNTRIAGED".to_string(),
            triage_reason: None,
            model_severity: None,
            remediation_status: "NOT_ATTEMPTED".to_string(),
            remediation_detail: None,
            poc_verified: None,
        });
    }
}

pub(super) fn finalize_sandbox(
    heal_sandbox: &Option<HealSandbox>,
    hold: bool,
    hold_dir: &Path,
    tests_passed: bool,
    state: &AuditState,
) -> Result<()> {
    let fixed_count = state.fixed_count;
    let failed_fix_count = state.failed_fix_count;
    let unconfirmed_count = state.unconfirmed_count;
    let sandbox_modified_files = &state.sandbox_modified_files;
    let audit_records = &state.audit_records;
    if let Some(ref sb) = heal_sandbox {
        if tests_passed && fixed_count > 0 && !sandbox_modified_files.is_empty() && hold {
            let entries = sandbox_modified_files
                .iter()
                .map(|p| {
                    let fl: Vec<nexus_ast_tool::hold::HeldFinding> = audit_records
                        .iter()
                        .filter(|r| r.remediation_status == "FIXED" && &r.finding.path == p)
                        .map(|r| nexus_ast_tool::hold::HeldFinding {
                            pattern: r.finding.pattern_name.clone(),
                            line: r.finding.sink_start_line,
                            patch: r.remediation_detail.clone().unwrap_or_default(),
                        })
                        .collect();
                    Ok((p.clone(), sb.sandbox_path(p)?, fl))
                })
                .collect::<Result<Vec<_>>>()?;
            let h = nexus_ast_tool::hold::create(&hold_dir, &sb.authoritative_root, entries)?;
            println!(
                "==> [Hold] {} file(s) held as {}. Nothing written to target. Review: nexus_ast_tool review --hold {}  |  Apply: nexus_ast_tool promote --hold {}",
                h.files.len(), h.id, h.id, h.id
            );
        } else if tests_passed && fixed_count > 0 && !sandbox_modified_files.is_empty() {
            let count = sb.promote(&sandbox_modified_files)?;
            println!(
                "==> [Sandbox] Promoted {} file(s) containing only accepted patches; {} finding(s) remain open (rejected/unconfirmed/failed) and need manual work.", count, failed_fix_count + unconfirmed_count
            );
        } else if !sandbox_modified_files.is_empty() {
            println!("==> [Sandbox] Test suite failed. Authoritative target left UNCHANGED.");
        }
    }
    Ok(())
}

pub(super) fn write_reports(
    cfg: &AuditConfig,
    state: &mut AuditState,
    rules: &[SecurityRule],
    scan_path: &Path,
    tests_outcome: Option<bool>,
    tests_passed: bool,
    remediation_clean: bool,
) -> Result<()> {
    let report_md = &mut state.report_md;
    let audit_records = &state.audit_records;
    let actionable_count = state.actionable_count;
    let fixed_count = state.fixed_count;
    let failed_fix_count = state.failed_fix_count;
    let unconfirmed_count = state.unconfirmed_count;
    let already_resolved_count = state.already_resolved_count;
    let safe_count = state.safe_count;
    let unknown_count = state.unknown_count;
    let format = &cfg.format;
    let sarif_out = &cfg.sarif_out;
    let json_out = &cfg.json_out;
    let generate_report = cfg.generate_report;
    if generate_report {
        report_md.push_str("\n# Final Audit Summary\n\n");
        report_md.push_str(&format!("- **Actionable findings:** {}\n", actionable_count));
        report_md.push_str(&format!("- **Sink removed (runtime unverified):** {}\n", fixed_count));
        report_md.push_str(&format!("- **Remediation failed:** {}\n", failed_fix_count));
        report_md.push_str(&format!("- **Unconfirmed:** {}\n", unconfirmed_count));
        report_md.push_str(&format!("- **Already resolved:** {}\n", already_resolved_count));
        report_md.push_str(&format!("- **Explicitly safe:** {}\n", safe_count));
        report_md.push_str(&format!("- **Unknown (needs manual review):** {}\n", unknown_count));
        report_md.push_str(&format!(
            "- **Test Suite Status:** {}\n",
            match tests_outcome {
                Some(true) => "PASSED",
                Some(false) => "FAILED",
                None => "SKIPPED",
            }
        ));

        let success_rate =
            if actionable_count > 0 { fixed_count as f64 / actionable_count as f64 } else { 1.0 };
        if remediation_clean && actionable_count > 0 {
            report_md.push_str("\n## Remediation Integrity\n\n**PASS** — Every actionable finding was verified fixed and passed all gates.\n\n");
        } else if success_rate >= 0.8 && actionable_count > 0 {
            report_md.push_str(&format!("\n## Remediation Integrity\n\n**PARTIAL** — {:.0}% of actionable findings remediated ({} of {}).\n\n", success_rate * 100.0, fixed_count, actionable_count));
        } else {
            report_md.push_str(&format!(
                "\n## Remediation Integrity\n\n**FAIL** — {:.0}% remediated ({} of {}).\n\n",
                success_rate * 100.0,
                fixed_count,
                actionable_count
            ));
        }

        let fmt_lower = format.trim().to_ascii_lowercase();
        let summary_json = serde_json::json!({
            "actionable_findings": actionable_count,
            "verified_fixed": fixed_count,
            "remediation_failed": failed_fix_count,
            "unconfirmed": unconfirmed_count,
            "already_resolved": already_resolved_count,
            "explicitly_safe": safe_count,
            "unknown": unknown_count,
            "tests_passed": tests_passed,
            "remediation_clean": remediation_clean
        });

        if let Some(ref sarif_path) = sarif_out {
            let sarif_str = render_sarif(&audit_records, &rules, &scan_path)?;
            fs::write(sarif_path, sarif_str)?;
            println!("\n==> [Report Generator] 📄 SARIF 2.1.0 written to {}", sarif_path.display());
        }
        if let Some(ref j_path) = json_out {
            let json_str = render_json(&audit_records, summary_json.clone())?;
            fs::write(j_path, json_str)?;
            println!("==> [Report Generator] 📄 JSON written to {}", j_path.display());
        }

        match fmt_lower.as_str() {
            "sarif" => {
                let out_path =
                    sarif_out.clone().unwrap_or_else(|| PathBuf::from("bounty_report.sarif"));
                if sarif_out.is_none() {
                    let sarif_str = render_sarif(&audit_records, &rules, &scan_path)?;
                    fs::write(&out_path, sarif_str)?;
                    println!("\n==> [Report Generator] 📄 {} generated.", out_path.display());
                }
            }
            "json" => {
                let out_path =
                    json_out.clone().unwrap_or_else(|| PathBuf::from("bounty_report.json"));
                if json_out.is_none() {
                    let json_str = render_json(&audit_records, summary_json)?;
                    fs::write(&out_path, json_str)?;
                    println!("\n==> [Report Generator] 📄 {} generated.", out_path.display());
                }
            }
            _ => {
                fs::write("bounty_report.md", &report_md)?;
                println!("\n==> [Report Generator] 📄 bounty_report.md generated.");
            }
        }
        println!("    Actionable findings : {}", actionable_count);
        println!("    Sink removed (unverified): {}", fixed_count);
        println!("    Remediation failed  : {}", failed_fix_count);
        println!("    Unconfirmed         : {}", unconfirmed_count);
        println!("    Already resolved    : {}", already_resolved_count);
        if remediation_clean {
            println!("    [✅ REMEDIATION INTEGRITY] PASS");
        } else {
            println!("    [❌ REMEDIATION INTEGRITY] FAIL");
        }
    }
    Ok(())
}
