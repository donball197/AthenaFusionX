use anyhow::Result;
use nexus_substrate::episode::EpisodeContext;
use reqwest::Client;
use std::fs;
use std::io::Write;
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

use crate::action_gate::ActionGate;
use crate::agent_protocol::AgentAction;
use crate::anti_loop::{score_search_relevance, should_raise_belief};
use crate::cognition::epistemic_session::EpistemicSession;
use crate::cognition_graph::{EdgeRelation, NodeKind};
use crate::contract_status::{ContractEvaluator, ContractStatus};
use crate::cortical::capability::capability_for;
use crate::cortical::compiler_reconciler::CompilerVerificationOutcome;
use crate::cortical::critic_filter::AntiLoopOutcome;
use crate::cortical::prompt_builder::build_enhanced_mission;
use crate::cortical::python_conformance::{python_conformance_defects, python_syntax_error};
use crate::cortical::terminal_gate::TerminalGate;
use crate::distributed_scheduler::DistributedScheduler;
use crate::epistemic_engine::EpistemicEngine;
use crate::executor::RoboticExecutor;
use crate::intent_contract::IntentContract;
use crate::memory_cortex::MemoryCortex;
use crate::motor_cortex::MotorCortex;
use crate::policy::Capability;
use crate::shared_state::VmoState;
use crate::world_model::WorldModel;

mod critic;
mod evaluate;
mod evaluate_calibration;
mod evaluate_halt;
mod execute;
mod ignite;
mod parse_recovery;
mod phase_transition;
mod preflight;
mod recovery_gates;
pub(crate) mod strategize;
mod write_gate;

/// Recalled experience describes past runs, not current files.
fn context_without_recall(chunks: &[String]) -> String {
    chunks
        .iter()
        .filter(|c| !c.starts_with("\n[RECALLED EXPERIENCE"))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod recall_filter_tests {
    #[test]
    fn recall_filter() {
        let chunks = vec![
            "workspace".to_string(),
            "\n[RECALLED EXPERIENCE — ADVISORY ONLY]\n{\"retries\": 5}\n".to_string(),
            "\n[ANCESTOR NODE EVIDENCE]\nok".to_string(),
        ];
        let out = super::context_without_recall(&chunks);
        assert!(!out.contains("retries"));
        assert!(out.contains("workspace") && out.contains("ANCESTOR"));
    }
}

#[cfg(test)]
mod incident_regressions;

#[derive(Debug)]
pub enum CortexOutcome {
    CompletionProposed { belief: f32, evidence: String },
    TurnsExhausted { best_belief: f32, evidence: String },
}

struct CriticInput {
    actions: Vec<AgentAction>,
    proposal: String,
    belief: f32,
}

struct EvaluationInput {
    evidence: String,
    executed_action: String,
    belief: f32,
    is_halt_action: bool,
    mutation_path: Option<String>,
    typed_evidence: Vec<crate::evidence_adapter::TypedEvidenceRecord>,
}

enum CortexState {
    Strategize,
    Critique {
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
    },
    Execute {
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
    },
    Evaluate {
        evidence: String,
        executed_action: String,
        belief: f32,
        is_halt_action: bool,
        mutation_path: Option<String>,
        typed_evidence: Vec<crate::evidence_adapter::TypedEvidenceRecord>,
    },
    Complete {
        belief: f32,
        evidence: String,
    },
    Fail {
        belief: f32,
    },
}

pub struct CorticalLoop {
    client: Client,
    api_key: String,
    world_model: Arc<WorldModel>,
    memory: Arc<MemoryCortex>,
    vmo_state: Arc<Mutex<VmoState>>,
    dist: Arc<DistributedScheduler>,
    tx: broadcast::Sender<String>,
    action_gate: ActionGate,
    /// Episode context for memory provenance and automatic recall
    /// scoping. Defaults to all-None ("episode unknown"), which
    /// makes automatic recall return zero results. Set by the
    /// caller (task_manager.rs) before ignite.
    episode: EpisodeContext,
}

impl CorticalLoop {
    /// Revert the active mutation set without losing remediation state when
    /// any individual checkout fails. A failed revert means the source may
    /// still be broken, so the compile-remediation episode must remain active.
    pub(crate) fn rollback_active_mutations(session: &mut EpistemicSession) -> bool {
        let mut all_succeeded = true;

        for path in &session.active_mutation_paths {
            let res = match session.mutation_snapshots.get(path) {
                Some(Ok(snap)) => {
                    let report = snap.restore_and_verify_no_journal();
                    if report.verified {
                        Ok(())
                    } else {
                        Err(report.detail)
                    }
                }
                Some(Err(e)) => Err(format!("no snapshot: {e}")),
                None => Err("no snapshot recorded".to_string()),
            };
            let ok = res.is_ok();
            if !ok {
                all_succeeded = false;
            }
            let label = if ok { "revert:active_ok" } else { "revert:active_failed" };
            let detail = match &res {
                Ok(()) => format!("reverted {path}"),
                Err(e) => format!("revert failed for {path}: {e}"),
            };
            if let crate::journal::PersistState::Failed(err) =
                crate::journal::try_append_global_state(crate::journal::audit_event_record(
                    "cortical_loop",
                    label,
                    "rollback_active_mutations",
                    path,
                    0.0,
                    &detail,
                ))
            {
                session
                    .local_evidence
                    .push_str(&format!("[JOURNAL_PERSIST_FAILED] {}: {}\n", label, err));
            }
        }

        if all_succeeded {
            session.compile_remediation.reset();
            session.active_mutation_paths.clear();
            session.mutation_snapshots.clear();
        } else {
            session.local_evidence.push_str(
                "[COMPILE_REVERT_FAILED] One or more active-mutation reverts failed. \
                 Source may still be broken; compile remediation remains active.\n",
            );
        }

        all_succeeded
    }

    pub fn new(
        api_key: String,
        world_model: Arc<WorldModel>,
        memory: Arc<MemoryCortex>,
        vmo_state: Arc<Mutex<VmoState>>,
        dist: Arc<DistributedScheduler>,
        tx: broadcast::Sender<String>,
    ) -> Self {
        Self {
            client: Client::new(),
            api_key,
            world_model,
            memory,
            vmo_state,
            dist,
            tx,
            action_gate: ActionGate::with_capabilities(vec![
                Capability::ReadSubstrate,
                Capability::WriteSubstrate,
                Capability::HaltCognition,
                Capability::ExecuteSystemCall,
            ]),
            episode: EpisodeContext::default(),
        }
    }

    /// Set the episode context for this loop. Automatic recall first
    /// tries `RecallScope::CurrentMission` (same plan_id), then falls
    /// back to `RecallScope::ExplicitCrossEpisode` to leverage prior
    /// mission experience. The session_id is minted inside
    /// ignite_with_evidence and recorded on every memory this loop
    /// writes.
    pub fn set_episode(&mut self, episode: EpisodeContext) {
        self.episode = episode;
    }

    pub(crate) fn log(&self, msg: String) {
        let _ = self.tx.send(
            serde_json::json!({"type": "NEURAL_STREAM", "payload": format!("{}\n", msg)})
                .to_string(),
        );
    }

    fn dump_debug(&self, turn: u32, phase: &str, payload: &str) {
        let dir = ".nexus_debug";
        let _ = fs::create_dir_all(dir);
        let filepath = format!("{}/turn_{}_{}.txt", dir, turn, phase);
        if let Ok(mut file) = fs::File::create(&filepath) {
            let _ = file.write_all(payload.as_bytes());
        }
    }

    async fn resolve_workspace_paths() -> String {
        match tokio::process::Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version=1"])
            .output()
            .await
        {
            Ok(output) if output.status.success() => {
                match serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    Ok(meta) => {
                        let workspace_root = meta
                            .get("workspace_root")
                            .and_then(|v| v.as_str())
                            .unwrap_or("<unresolved>");
                        let target_dir = meta
                            .get("target_directory")
                            .and_then(|v| v.as_str())
                            .unwrap_or("<unresolved>");
                        format!("WORKSPACE FACTS: workspace_root={workspace_root} | target_dir={target_dir}.")
                    }
                    Err(e) => format!("WORKSPACE FACTS: cargo metadata parse failed ({e})."),
                }
            }
            Ok(output) => {
                format!("WORKSPACE FACTS: cargo metadata exited non-zero ({}).", output.status)
            }
            Err(e) => format!("WORKSPACE FACTS: cargo metadata failed to run ({e})."),
        }
    }

    /// True when accumulated physical evidence already satisfies the
    /// deterministic contract and no semantic verification is required.
    /// Belief is probed at 1.0 so a decayed MinBeliefScore cannot circularly
    /// block the check.
    fn evidence_satisfies_contract(session: &EpistemicSession) -> bool {
        TerminalGate::is_evidence_halt_ready(session)
    }

    fn log_turns_exhausted(&self, session: &EpistemicSession, belief: f32) {
        let g = TerminalGate::evaluate(session, belief);
        self.log(format!(
            "\x1b[1;35m>> [CORTEX DIAG] TurnsExhausted: contract_satisfied={} compile_resolved={} semantic_required={} belief={:.2} evidence_bytes={}\x1b[0m",
            g.contract_satisfied,
            g.compile_remediation_resolved,
            crate::completion_engine::requires_semantic_verification(&session.contract.objective),
            belief,
            session.local_evidence.len()
        ));
    }

    /// The write phase may be entered only when a declared artifact is
    /// outstanding, reconnaissance is complete, and the mission is not
    /// read-only. The `!contract.read_only` term is currently redundant
    /// with artifact suppression in `infer_contract`, but keeping it
    /// explicit makes the invariant self-documenting: a read-only
    /// mission never enters the write phase, regardless of how artifact
    /// extraction behaves in the future.
    pub(crate) fn write_phase_ready(
        contract: &crate::completion_engine::SubgoalContract,
        unwritten_targets: &[String],
        recon_ready: bool,
    ) -> bool {
        if unwritten_targets.is_empty() || !recon_ready {
            return false;
        }
        if !contract.read_only {
            return true;
        }
        // FOREVER FIX: under read_only, only non-.rs report artifacts can
        // enter the write phase. A .rs write under read_only is a contract
        // violation and must not reach execute.rs. A .md/.txt/.json report
        // is the audit deliverable and must.
        unwritten_targets.iter().all(|p| !p.trim().ends_with(".rs"))
    }
}

/// Classification of a single `PatchFunction` action against the on-disk
/// source.
///
/// Pure: no logging, no session mutation, no file writes.
///
/// This is the canonical definition of what "mutation vs idempotent" means
/// for a `PatchFunction`. The inline classification block inside the Critic
/// path performs the same computation; the intent is that any future refactor
/// routes through this function so the semantics live in one place.
///
pub(crate) use crate::cortical::patch_classification::{classify_patch_action, PatchClass};

#[cfg(test)]
#[path = "cortical/loop_tests.rs"]
mod tests;

/// Keep physical-evidence blocks (marker line AND the body that follows it);
/// drop critic/halt/recon chatter. Capped to bound prompt size.
fn inherit_physical_evidence(evidence: &str) -> (String, InheritStats) {
    let parsed: Vec<crate::evidence_ledger::EvidenceRecord> =
        crate::evidence_ledger::parse_records(evidence)
            .into_iter()
            .filter(|r| r.is_lineage_keep())
            .collect();

    const PER_BLOCK_CAP: usize = 160_000;
    const AGGREGATE_CAP: usize = 1_000_000;

    let mut parsed = parsed;
    drop_superseded_reads(&mut parsed);

    // Deduplicate identical (header, body) blocks, keeping the latest occurrence
    // so repeated reads of the same chunk do not consume double context budget.
    let mut seen_blocks: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut keep_idx = vec![false; parsed.len()];
    for (idx, rec) in parsed.iter().enumerate().rev() {
        let sig = rec.to_text();
        if seen_blocks.insert(sig) {
            keep_idx[idx] = true;
        }
    }
    let records: Vec<crate::evidence_ledger::EvidenceRecord> = parsed
        .into_iter()
        .enumerate()
        .filter_map(|(idx, r)| if keep_idx[idx] { Some(r) } else { None })
        .collect();

    let mut result = String::new();
    let mut stats = InheritStats { total_blocks: records.len(), ..Default::default() };

    for rec in &records {
        let header = &rec.header;
        if result.len() + header.len() + 300 > AGGREGATE_CAP {
            result.push_str(header);
            result.push('\n');
            result.push_str(
                "[INHERITED_EVIDENCE_BODY_OMITTED]\n\
                 Body omitted (aggregate inheritance cap reached). \
                 Re-read the file directly if its content is required.\n",
            );
            stats.dropped += 1;
            continue;
        }
        result.push_str(header);
        result.push('\n');
        let mut used = 0usize;
        let mut truncated = false;
        for line in &rec.body {
            if used + line.len() + 1 > PER_BLOCK_CAP {
                truncated = true;
                break;
            }
            result.push_str(line);
            result.push('\n');
            used += line.len() + 1;
        }
        if truncated {
            result.push_str(
                "[INHERITED_EVIDENCE_BODY_CAPPED]\n\
                 Body exceeded the per-file inheritance cap. \
                 Re-read the file directly if its full content is required.\n",
            );
            stats.truncated += 1;
        }
    }

    stats.total_chars = result.len();
    (result, stats)
}

/// Remove reads that a later mutation of the same path made stale.
/// WRITE_NOOP is not a mutation, so those reads stay.
fn drop_superseded_reads(records: &mut Vec<crate::evidence_ledger::EvidenceRecord>) {
    let headers: Vec<String> = records.iter().map(|r| r.header.trim_start().to_string()).collect();
    let mutates = |h: &str, path: &str| {
        crate::evidence_markers::starts_with_any(h, &crate::evidence_markers::MUTATION_TAGS)
            && crate::evidence_markers::parse_write_ok_path(h)
                .map(|mp| crate::evidence_paths::paths_equivalent(mp, path))
                .unwrap_or_else(|| h.contains(path))
    };
    let mut next = 0;
    records.retain(|_| {
        let header = &headers[next];
        next += 1;
        crate::evidence_markers::parse_read_path(header)
            .is_none_or(|path| !headers[next..].iter().any(|h| mutates(h, path)))
    });
}

#[derive(Clone, Copy)]
struct LineageConsumerFlags {
    has_write_deliverable: bool,
    write_or_patch_consumer: bool,
    pure_synthesis_node: bool,
    report_synthesis_node: bool,
}

fn extract_claimed_targets(
    local_mission: &str,
    conditions: &[crate::completion_engine::CompletionCondition],
) -> (Vec<String>, Vec<String>) {
    use crate::completion_engine::CompletionCondition as CC;
    let mut claimed_paths = Vec::new();
    let mut claimed_cmds = Vec::new();
    for cond in conditions {
        match cond {
            CC::ReadPathAcquired { path }
            | CC::ReadFullPathAcquired { path }
            | CC::WritePathAcquired { path }
            | CC::PatchPathAcquired { path, .. }
            | CC::ReadFunctionMarkerAcquired { path, .. } => claimed_paths.push(path.clone()),
            CC::CommandExecutionVerified { command }
            | CC::MathematicalExecutionVerified { command } => {
                claimed_cmds.push(crate::cmd_match::normalize_cmd(command));
            }
            CC::SearchTermAcquired { term } | CC::SearchCheckedAcquired { target: term } => {
                let path_part = term.split(':').next().unwrap_or(term).trim();
                if !path_part.is_empty() {
                    claimed_paths.push(path_part.to_string());
                }
            }
            _ => {}
        }
    }
    for tok in local_mission.split_whitespace() {
        let cleaned =
            tok.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':'));
        if !cleaned.is_empty() && (cleaned.contains('/') || cleaned.contains('.')) {
            claimed_paths.push(cleaned.to_string());
        }
    }
    (claimed_paths, claimed_cmds)
}

fn lineage_block_overlaps(
    header: &str,
    local_lower: &str,
    claimed_paths: &[String],
    claimed_cmds: &[String],
    flags: LineageConsumerFlags,
) -> bool {
    let h = header.trim_start();
    if let Some(rest) = h.strip_prefix(crate::evidence_markers::tag::CMD_OK) {
        let cmd = rest.trim().strip_prefix("Command:").unwrap_or(rest).trim();
        let stripped_cd = crate::cmd_match::strip_workspace_cd_prefix(cmd);
        let norm = crate::cmd_match::normalize_cmd(stripped_cd);
        if norm.is_empty() {
            return false;
        }
        if claimed_cmds.iter().any(|c| *c == norm || c.contains(&norm) || norm.contains(c)) {
            return true;
        }
        let first_tok = norm.split_whitespace().next().unwrap_or("");
        if !first_tok.is_empty() && local_lower.contains(first_tok) {
            return true;
        }
        return flags.pure_synthesis_node
            || (flags.has_write_deliverable && claimed_cmds.is_empty());
    }
    if let Some(rest) = h.strip_prefix(crate::evidence_markers::tag::SEARCH_CODE_OK) {
        if flags.pure_synthesis_node {
            return true;
        }
        let search_path = rest
            .split("| Query:")
            .next()
            .and_then(|p| p.trim().strip_prefix("Path:"))
            .map(str::trim)
            .unwrap_or("");
        if search_path.is_empty() {
            return false;
        }
        return claimed_paths.iter().any(|cp| {
            crate::evidence_paths::paths_equivalent(search_path, cp)
                || crate::evidence_paths::normalize_path(search_path)
                    == crate::evidence_paths::normalize_path(cp)
        }) || local_lower.contains(&search_path.to_ascii_lowercase());
    }

    let block_path = if let Some(p) = crate::evidence_markers::parse_read_path(h) {
        p
    } else if let Some(p) = crate::evidence_markers::parse_write_ok_path(h) {
        p
    } else if let Some(r) = h.strip_prefix(crate::evidence_markers::tag::WRITE_NOOP) {
        r.trim()
            .strip_suffix("-- content identical to existing file")
            .map(str::trim_end)
            .unwrap_or(r.trim())
    } else {
        h.split(']')
            .nth(1)
            .unwrap_or("")
            .split_whitespace()
            .find(|t| t.contains('/') || t.contains('.'))
            .unwrap_or("")
    };

    if block_path.is_empty() {
        return false;
    }
    let basename_matches = std::path::Path::new(block_path)
        .file_name()
        .and_then(|f| f.to_str())
        .map(|fname| {
            let fname_lower = fname.to_ascii_lowercase();
            claimed_paths.iter().any(|cp| !cp.contains('/') && cp.eq_ignore_ascii_case(fname))
                || local_lower.contains(&fname_lower)
        })
        .unwrap_or(false);
    let is_read_evidence =
        crate::evidence_markers::starts_with_any(h, &crate::evidence_markers::READ_TAGS);
    claimed_paths.iter().any(|cp| {
        crate::evidence_paths::paths_equivalent(block_path, cp)
            || crate::evidence_paths::normalize_path(block_path)
                == crate::evidence_paths::normalize_path(cp)
    }) || local_lower.contains(&block_path.to_ascii_lowercase())
        || basename_matches
        || ((flags.report_synthesis_node || flags.write_or_patch_consumer) && is_read_evidence)
}

pub(crate) fn filter_claim_bound_lineage(
    inherited: &str,
    mission: &str,
    conditions: &[crate::completion_engine::CompletionCondition],
) -> (String, usize, usize) {
    use crate::completion_engine::CompletionCondition as CC;
    if inherited.trim().is_empty() {
        return (String::new(), 0, 0);
    }

    let local_mission = mission
        .find("\nROOT DIRECTIVE CONTEXT:")
        .or_else(|| mission.find("\nLINEAGE CONTEXT:"))
        .map(|i| &mission[..i])
        .unwrap_or(mission);
    let local_lower = local_mission.to_ascii_lowercase();

    let (claimed_paths, claimed_cmds) = extract_claimed_targets(local_mission, conditions);
    let records: Vec<crate::evidence_ledger::EvidenceRecord> =
        crate::evidence_ledger::parse_records(inherited)
            .into_iter()
            .filter(|r| r.is_lineage_keep())
            .collect();

    let has_write_deliverable = conditions
        .iter()
        .any(|c| matches!(c, CC::WritePathAcquired { .. } | CC::WriteMarkerAcquired));
    let has_patch_deliverable = conditions
        .iter()
        .any(|c| matches!(c, CC::PatchPathAcquired { .. } | CC::PatchMarkerAcquired));
    let pure_synthesis_node = has_write_deliverable
        && !conditions.iter().any(|c| {
            matches!(
                c,
                CC::ReadPathAcquired { .. }
                    | CC::ReadFullPathAcquired { .. }
                    | CC::ReadFunctionMarkerAcquired { .. }
                    | CC::CommandExecutionVerified { .. }
                    | CC::MathematicalExecutionVerified { .. }
                    | CC::SearchTermAcquired { .. }
                    | CC::SearchCheckedAcquired { .. }
            )
        });
    let flags = LineageConsumerFlags {
        has_write_deliverable,
        write_or_patch_consumer: has_write_deliverable || has_patch_deliverable,
        pure_synthesis_node,
        report_synthesis_node: has_write_deliverable
            && (pure_synthesis_node
                || local_lower.contains("synthesize")
                || local_lower.contains("audit")
                || local_lower.contains("report")),
    };

    let mut out = String::new();
    let mut kept = 0usize;
    let mut pruned = 0usize;
    for rec in records {
        if lineage_block_overlaps(&rec.header, &local_lower, &claimed_paths, &claimed_cmds, flags) {
            kept += 1;
            rec.render(&mut out);
        } else {
            pruned += 1;
        }
    }
    (out, kept, pruned)
}

#[derive(Debug, Default)]
pub(crate) struct InheritStats {
    pub total_blocks: usize,
    pub truncated: usize,
    pub dropped: usize,
    pub total_chars: usize,
}

#[cfg(test)]
mod claim_bound_lineage_tests {
    use super::filter_claim_bound_lineage;
    use crate::completion_engine::CompletionCondition as CC;

    #[test]
    fn write_deliverable_with_read_req_retains_predecessor_cmd_evidence() {
        let inherited = "[CMD_OK] Command: uname -m && git --version\nStatus: exit status: 0\naarch64\ngit version 2.47.3\n[READ_OK] Cargo.toml\n[workspace]\n";
        let mission = "OBJECTIVE: Write verified acquisition results to /root/athena-research/ACQUISITION_MANIFEST.md.\nROOT DIRECTIVE CONTEXT:\nRecord toolchain and repo verification.\n";
        let conds = vec![
            CC::ReadPathAcquired { path: "Cargo.toml".into() },
            CC::WritePathAcquired { path: "/root/athena-research/ACQUISITION_MANIFEST.md".into() },
        ];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("uname -m && git --version"));
        assert!(out.contains("Cargo.toml"));
    }

    #[test]
    fn prunes_unrelated_paths_and_commands_while_keeping_overlapping_claims() {
        let inherited = "[READ_OK] src/unrelated.rs
fn noop() {}
[READ_OK] src/target.rs
fn real() {}
[CMD_OK] Command: cargo test
Status: exit status: 0
[CMD_OK] Command: git status
Status: exit status: 0
";
        let mission = "OBJECTIVE: Inspect src/target.rs and run git status
ROOT DIRECTIVE CONTEXT:
Read src/unrelated.rs and run cargo test";
        let conds = vec![
            CC::ReadPathAcquired { path: "src/target.rs".into() },
            CC::CommandExecutionVerified { command: "git status".into() },
        ];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 2);
        assert!(out.contains("src/target.rs"));
        assert!(out.contains("git status"));
        assert!(!out.contains("src/unrelated.rs"));
        assert!(!out.contains("cargo test"));
    }

    #[test]
    fn pure_synthesis_node_retains_predecessor_read_and_cd_cmd_evidence() {
        let inherited = "[READ_OK] crates/runtime_core/src/podman.rs\nfn execute() {}\n[CMD_OK] Command: cd /root/AthenaFusionX && cargo tree --duplicates\nStatus: exit status: 0\n";
        let mission =
            "Write a concise report to build_hygiene_report.md summarizing the inspection outputs.";
        let conds = vec![CC::WritePathAcquired { path: "build_hygiene_report.md".into() }];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("podman.rs"));
        assert!(out.contains("cargo tree --duplicates"));
    }

    #[test]
    fn report_synthesis_node_retains_optional_ancestor_reads_alongside_core_reads() {
        let inherited = "[READ_OK] crates/runtime_core/src/completion_engine.rs\nfn a() {}\n[READ_OK] crates/runtime_core/src/epistemic_engine.rs\nfn b() {}\n";
        let mission = "OBJECTIVE: Synthesize gathered evidence into the report mission_01_completion_audit.md.\nROOT DIRECTIVE CONTEXT:\naudit\n";
        let conds = vec![
            CC::ReadPathAcquired { path: "crates/runtime_core/src/completion_engine.rs".into() },
            CC::WritePathAcquired { path: "mission_01_completion_audit.md".into() },
        ];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("epistemic_engine.rs"));
    }

    #[test]
    fn write_deliverable_node_retains_predecessor_source_reads() {
        let inherited = concat!(
            "[READ_OK] pkg/vision.py\nclass Encoder: pass\n",
            "[READ_OK] pkg/tests/test_vision.py\ndef test_ok(): pass\n",
        );
        let mission = "OBJECTIVE: Create pkg/tests/test_vision_unit.py covering Encoder.\nROOT DIRECTIVE CONTEXT:\nRead pkg/vision.py";
        let conds = vec![CC::WritePathAcquired { path: "pkg/tests/test_vision_unit.py".into() }];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("pkg/vision.py"));
        assert!(out.contains("test_vision.py"));
    }
}

#[cfg(test)]
mod inherit_evidence_tests {
    use super::inherit_physical_evidence;

    #[test]
    fn keeps_read_body_and_drops_chatter() {
        let ev = "[READ_OK] a.rs\nFULL FILE CONTENT:\nfn main() {}\n[dependencies]\n[CRITIC_VETO] no\nchatter\n[CMD_OK] Command: ls\nSTDOUT:\nx";
        let out = inherit_physical_evidence(ev).0;
        assert!(out.contains("fn main() {}"));
        assert!(out.contains("[dependencies]"));
        assert!(out.contains("STDOUT:"));
        assert!(!out.contains("CRITIC_VETO"));
        assert!(!out.contains("chatter"));
    }

    #[test]
    fn lineage_hash_matches_filtered_payload_verified_by_consumer() {
        use sha2::{Digest, Sha256};

        let ancestor = "[READ_OK] src/main.rs\nFULL FILE CONTENT:\nfn main() {}\n[CRITIC_VETO] discarded chatter\nchatter";
        let filtered = inherit_physical_evidence(ancestor.trim()).0;
        let payload = filtered.trim();

        // Reproduce the former producer behavior: hashing the unfiltered
        // ancestor evidence must not validate the filtered envelope.
        let old_digest = format!("{:x}", Sha256::digest(ancestor.trim().as_bytes()));
        let old_envelope = format!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{}\n[DAG LINEAGE COMPLETE sha256:{}]",
            old_digest, payload, old_digest
        );
        assert!(
            !crate::outcome_verifier::verify_lineage_provenance(&old_envelope),
            "unfiltered ancestor hash must not validate a filtered payload"
        );

        // The corrected producer hashes the exact payload placed in the
        // envelope, matching the verifier's extraction and trim behavior.
        let digest = format!("{:x}", Sha256::digest(payload.as_bytes()));
        let envelope = format!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{}\n[DAG LINEAGE COMPLETE sha256:{}]",
            digest, payload, digest
        );

        assert!(
            crate::outcome_verifier::verify_lineage_provenance(&envelope),
            "filtered payload and declared SHA-256 must agree"
        );
    }

    #[test]
    fn keeps_patch_markers_from_inherited_evidence() {
        // Regression: the old KEEP list contained "[PATCH_OK]" (never
        // emitted by the executor) and omitted the real patch markers,
        // so [PATCH_FUNCTION_OK], [PATCH_IDEMPOTENT_OK], and
        // [DIFF_PATCH_OK] were silently dropped from inherited lineage.
        // A downstream node with a PATCH_FUNCTION_OK: criterion then
        // failed closed on evidence its ancestor had physically produced.
        let ev = concat!(
            "[PATCH_FUNCTION_OK] src/math.rs:add\n",
            "Updated function 'add' in src/math.rs\n",
            "[DIFF_PATCH_OK] Applied changes to src/lib.rs\n",
            "[PATCH_IDEMPOTENT_OK] src/other.rs:noop\n",
            "PatchFunction already satisfied; source unchanged.\n",
            "[WRITE_NOOP] out.md -- content identical to existing file\n",
            "[CRITIC_VETO] filtered out\n",
        );
        let out = inherit_physical_evidence(ev).0;
        assert!(out.contains("[PATCH_FUNCTION_OK] src/math.rs:add"));
        assert!(out.contains("[DIFF_PATCH_OK] Applied changes to src/lib.rs"));
        assert!(out.contains("[PATCH_IDEMPOTENT_OK] src/other.rs:noop"));
        assert!(out.contains("[WRITE_NOOP] out.md"));
        assert!(!out.contains("[CRITIC_VETO]"));
    }

    #[test]
    fn all_blocks_present_under_per_block_cap() {
        // Regression for the 2026-11-13 synthesis-node failure: four
        // files, each ~2K, total well under any cap. Every header MUST
        // appear. The pre-fix code capped the aggregate at 120K, silently
        // dropping the fourth file from synthesis nodes' lineage and making
        // every halt proposal citing it rejected by the pre-gate.
        let mut ev = String::new();
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            ev.push_str(&format!("[READ_OK] {}\nFULL FILE CONTENT:\n", name));
            ev.push_str(&"x\n".repeat(1000));
        }
        let (out, stats) = inherit_physical_evidence(&ev);
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            assert!(
                out.contains(&format!("[READ_OK] {}", name)),
                "block for {} was dropped from inheritance: stats={:?}",
                name,
                stats
            );
        }
        assert_eq!(stats.dropped, 0);
    }

    #[test]
    fn large_block_truncated_but_visible() {
        // A block over PER_BLOCK_CAP must retain its header plus a visible
        // truncation marker. Prior behavior silently dropped content past
        // the aggregate cap, so downstream synthesis could cite a file it
        // had no evidence for.
        let mut ev = String::from("[READ_OK] big.rs\nFULL FILE CONTENT:\n");
        ev.push_str(&"y\n".repeat(90_000));
        let (out, stats) = inherit_physical_evidence(&ev);
        assert!(out.contains("[READ_OK] big.rs"), "header must be present");
        assert!(
            out.contains("[INHERITED_EVIDENCE_BODY_CAPPED]"),
            "truncation marker must be present"
        );
        assert_eq!(stats.truncated, 1);
        assert_eq!(stats.dropped, 0);
    }

    #[test]
    fn inherit_physical_evidence_retains_cmd_ok_stdout_past_cmd_hash() {
        let ev = "\
[CMD_OK] Command: wc -l crates/terminal_core/src/*.rs
Status: exit status: 0
[CMD_HASH] a71d5ac82613f54470accdec9c7a56d14403f7e472e86cc8c7ca79c1dc0bc79c
STDOUT:
    87 crates/terminal_core/src/color.rs
  3272 total
[EVENT] done
";
        let (out, stats) = inherit_physical_evidence(ev);
        assert_eq!(stats.total_blocks, 1);
        assert!(out.contains("STDOUT:"), "STDOUT header was dropped: {out}");
        assert!(out.contains("87 crates/terminal_core/src/color.rs"), "STDOUT body dropped: {out}");
        assert!(out.contains("3272 total"), "STDOUT tail dropped: {out}");
    }
}

/// True only if the latest read of `path` has no mutation of `path` after it.
fn read_is_fresh(evidence: &str, path: &str) -> bool {
    let mut latest_read_end = None;
    let mut pos = 0usize;
    for line in evidence.split_inclusive('\n') {
        if let Some(read_path) = crate::evidence_markers::parse_read_path(line.trim_start()) {
            if crate::evidence_paths::paths_equivalent(read_path, path) {
                latest_read_end = Some(pos + line.len());
            }
        }
        pos += line.len();
    }
    let Some(end) = latest_read_end else { return false };
    let tail = crate::cortical::util::strip_read_bodies_for_markers(&evidence[end..]);
    !tail.lines().map(str::trim_start).any(|l| {
        crate::evidence_markers::starts_with_any(l, &crate::evidence_markers::MUTATION_TAGS)
            && crate::evidence_markers::parse_write_ok_path(l)
                .map(|mp| crate::evidence_paths::paths_equivalent(mp, path))
                .unwrap_or_else(|| l.contains(path))
    })
}

#[cfg(test)]
mod superseded_read_tests {
    use super::inherit_physical_evidence;

    #[test]
    fn pre_write_read_is_not_inherited() {
        let ev = "[READ_OK] t/a.ts\nFULL FILE CONTENT:\nold\n\
                  [READ_OK] t/b.py\nFULL FILE CONTENT:\nkeep\n\
                  [WRITE_OK] t/a.ts\n\
                  [WRITE_NOOP] t/b.py -- content identical to existing file\n";
        let (out, _) = inherit_physical_evidence(ev);
        assert!(!out.contains("old"), "{out}");
        assert!(out.contains("keep"), "{out}");
        assert!(out.contains("[WRITE_OK] t/a.ts"), "{out}");
    }

    #[test]
    fn read_after_patch_survives() {
        let ev = "[READ_OK] t/c.toml\nbefore\n\
                  [DIFF_PATCH_OK] Applied changes to t/c.toml\n\
                  [READ_OK] t/c.toml\nafter\n";
        let (out, _) = inherit_physical_evidence(ev);
        assert!(!out.contains("before"), "{out}");
        assert!(out.contains("after"), "{out}");
    }
}

#[cfg(test)]
mod rollback_snapshot_tests {
    use super::CorticalLoop;
    use crate::cognition::epistemic_session::EpistemicSession;
    use crate::revert::MutationSnapshot;
    use std::path::PathBuf;

    // Untracked scratch dir inside the repo, removed on drop.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!(".rollback-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn preexisting_untracked_file_is_restored() {
        let dir = Scratch::new();
        let file = dir.0.join("victim.txt");
        std::fs::write(&file, "original\n").unwrap();

        let mut session = EpistemicSession::new("test");
        session.active_mutation_paths.push("victim.txt".to_string());
        session
            .mutation_snapshots
            .insert("victim.txt".to_string(), MutationSnapshot::capture_in(&dir.0, "victim.txt"));
        std::fs::write(&file, "broken\n").unwrap();

        assert!(CorticalLoop::rollback_active_mutations(&mut session));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original\n");
        assert!(session.active_mutation_paths.is_empty());
        assert!(session.mutation_snapshots.is_empty());
    }

    #[test]
    fn missing_snapshot_leaves_file_and_reports_failure() {
        let dir = Scratch::new();
        let file = dir.0.join("victim.txt");
        std::fs::write(&file, "keep me\n").unwrap();
        let path = file.to_string_lossy().to_string();

        let mut session = EpistemicSession::new("test");
        session.active_mutation_paths.push(path);

        assert!(!CorticalLoop::rollback_active_mutations(&mut session));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep me\n");
        assert_eq!(session.active_mutation_paths.len(), 1);
    }
}
