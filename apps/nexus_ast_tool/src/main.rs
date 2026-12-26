mod audit;

use anyhow::Result;
use clap::{Parser, Subcommand};
use nexus_ast_tool::polyglot::PolyglotScanner;
use std::fs;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "nexus_ast_tool",
    version = "0.1.0",
    about = "Nexus Singularity Polyglot AST Engine"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    Scan {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    Audit {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        ai_triage: bool,
        #[arg(long)]
        auto_heal: bool,
        #[arg(long)]
        sandbox_verify: bool,
        #[arg(long)]
        poc_verify: bool,
        #[arg(long)]
        generate_report: bool,
        #[arg(long, default_value = "markdown", help = "Report format: markdown | sarif | json")]
        format: String,
        #[arg(long, help = "Optional path to write SARIF 2.1.0 report")]
        sarif_out: Option<PathBuf>,
        #[arg(long, help = "Optional path to write JSON report")]
        json_out: Option<PathBuf>,
        #[arg(long)]
        branch_fix: bool,
        #[arg(long)]
        run_tests: bool,
        #[arg(
            long,
            help = "Hold verified patches for human promotion instead of auto-promoting (needs --auto-heal --sandbox-verify)"
        )]
        hold: bool,
        #[arg(long, default_value = ".nexus/holds")]
        hold_dir: PathBuf,
    },
    Refactor {
        #[arg(short, long, alias = "path")]
        file: PathBuf,
        #[arg(short, long)]
        symbol: String,
        #[arg(long, default_value = "Auto")]
        strategy: String,
        #[arg(long, default_value = "")]
        payload: String,
        #[arg(long)]
        instruction: Option<String>,
    },
    Study {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,

        #[arg(
            long,
            default_value = "nexus_study_report",
            help = "Directory for the generated study report"
        )]
        output: PathBuf,
    },
    Approve {
        #[arg(long)]
        candidate_id: String,

        #[arg(long)]
        report_identity: String,

        #[arg(long, help = "Required explicit human authorization token")]
        confirm: String,

        #[arg(
            long,
            default_value = ".nexus/evolution/approvals",
            help = "Directory where the approval artifact is persisted"
        )]
        output: PathBuf,
    },
    Tui {
        #[arg(long, default_value = ".nexus/holds")]
        dir: PathBuf,
    },
    Review {
        #[arg(long, help = "Show one hold; omit to list all")]
        hold: Option<String>,
        #[arg(long, default_value = ".nexus/holds")]
        dir: PathBuf,
    },
    Promote {
        #[arg(long)]
        hold: String,
        #[arg(long, default_value = ".nexus/holds")]
        dir: PathBuf,
    },
    Optimize {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,

        #[arg(
            long,
            default_value = "/tmp/nexus_evolution_reports",
            help = "Directory where the immutable optimization report is persisted"
        )]
        output: PathBuf,
    },

    DryRun {
        #[arg(long, help = "Persisted optimization_report.json from the report-only phase")]
        report: PathBuf,

        #[arg(long, help = "Human Approval #1 artifact authorizing this exact report/candidate")]
        approval: PathBuf,

        #[arg(
            long,
            default_value = "/tmp/nexus_evolution_dry_run",
            help = "External directory used for the isolated dry-run workspace and report"
        )]
        output: PathBuf,
    },
}

fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let cli = Cli::parse();

    match cli.command {
        Commands::Scan { path } => {
            let symbols = PolyglotScanner::scan_path(&path);
            println!("==> [Polyglot Scanner] Discovered {} symbols total.", symbols.len());
        }
        Commands::Audit {
            path,
            repo,
            ai_triage,
            auto_heal,
            sandbox_verify,
            poc_verify,
            generate_report,
            format,
            sarif_out,
            json_out,
            branch_fix,
            run_tests,
            hold,
            hold_dir,
        } => {
            audit::run_audit(audit::AuditConfig {
                path,
                repo,
                ai_triage,
                auto_heal,
                sandbox_verify,
                poc_verify,
                generate_report,
                format,
                sarif_out,
                json_out,
                branch_fix,
                run_tests,
                hold,
                hold_dir,
            })?;
        }
        Commands::Refactor { file, symbol, strategy, payload, instruction } => {
            let agent = nexus_ast_tool::agent::RefactorAgent::new();

            if let Some(inst) = instruction {
                agent.execute_instruction(&file, &symbol, &inst, &strategy)?;
            } else if !payload.is_empty() {
                agent.apply_refactoring(&file, &symbol, &strategy, &payload)?;
            } else {
                return Err(anyhow::anyhow!("Refactor requires either --instruction or --payload"));
            }
        }
        Commands::Study { path, output } => {
            nexus_ast_tool::study::run_study(&path, &output)?;
        }
        Commands::Approve { candidate_id, report_identity, confirm, output } => {
            let approval = nexus_ast_tool::evolution::HumanApproval::authorize(
                &candidate_id,
                &report_identity,
                &confirm,
            )?;

            fs::create_dir_all(&output)?;

            let safe_name =
                format!("{}.json", approval.approval_id.replace([':', '|', '=', '/', ' '], "_"));

            let approval_path = output.join(safe_name);
            let serialized = serde_json::to_string_pretty(&approval)?;

            fs::write(&approval_path, serialized)?;

            println!("==> [Human Approval #1] EXPLICITLY AUTHORIZED");
            println!("    Candidate: {}", approval.candidate_id);
            println!("    Report: {}", approval.report_identity);
            println!("    Approval: {}", approval.approval_id);
            println!("    Artifact: {}", approval_path.display());
            println!("    Dry run authorized: YES");
            println!("    Dry run executed: NO");
            println!("    Promotion performed: NO");
        }

        Commands::Tui { dir } => {
            nexus_ast_tool::tui::run(Some(dir))?;
        }
        Commands::Review { hold, dir } => match hold {
            Some(id) => nexus_ast_tool::hold::show(&dir, &id)?,
            None => nexus_ast_tool::hold::list(&dir)?,
        },
        Commands::Promote { hold, dir } => {
            let (ok, conflicts) = nexus_ast_tool::hold::promote(&dir, &hold)?;
            println!("==> [Promote] {} file(s) promoted, {} conflict(s)", ok, conflicts);
            if conflicts > 0 {
                std::process::exit(3);
            }
        }
        Commands::Optimize { path, output } => {
            nexus_ast_tool::supervisor::Supervisor::self_optimize(&path, &output)?;
        }

        Commands::DryRun { report, approval, output } => {
            nexus_ast_tool::supervisor::Supervisor::isolated_dry_run(&report, &approval, &output)?;
        }
    }
    Ok(())
}
