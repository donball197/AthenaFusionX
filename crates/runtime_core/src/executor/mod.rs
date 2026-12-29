mod command_ops;
mod mutation_ops;
mod path_safety;
mod recon_ops;
mod write_sanitize;

use crate::distributed_scheduler::DistributedScheduler;
use crate::memory_cortex::MemoryCortex;
use crate::motor_cortex::{MotorAction, MotorCommand};
use crate::shared_state::VmoState;
use anyhow::{anyhow, Result};
use nexus_substrate::episode::EpisodeContext;
use std::sync::Arc;
use tokio::sync::Mutex;

pub use path_safety::{detect_shell_write_target, sanitize};
pub(crate) use path_safety::is_authorized_external_path_str;
pub(crate) use write_sanitize::write_target_is_fresh;

#[derive(Debug, PartialEq, Clone)]
pub enum FsmState {
    Idle,
    Executing,
    Complete,
    Fault,
}

pub struct RoboticExecutor {
    pub current_state: FsmState,
    pub api_key: String,
    pub action_cache: Arc<tokio::sync::Mutex<crate::memory_cortex::ActionCache>>,
    /// Episode provenance attached to every memory write this
    /// executor performs. Defaults to all-None ("episode
    /// unknown"), which the automatic-recall gate treats as
    /// foreign. Set by the caller before execution begins.
    pub episode: EpisodeContext,
}

impl RoboticExecutor {
    pub fn new(api_key: String) -> Self {
        Self {
            current_state: FsmState::Idle,
            api_key,
            action_cache: Arc::new(tokio::sync::Mutex::new(
                crate::memory_cortex::ActionCache::new(),
            )),
            episode: EpisodeContext::default(),
        }
    }

    pub async fn execute_motor_command(
        &mut self,
        command: MotorCommand,
        memory: Arc<MemoryCortex>,
        vmo_state: Arc<Mutex<VmoState>>,
        dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        self.execute_single_action(command.action, memory, vmo_state, dist).await
    }

    async fn execute_single_action(
        &mut self,
        action: MotorAction,
        memory: Arc<MemoryCortex>,
        _vmo_state: Arc<Mutex<VmoState>>,
        _dist: Arc<DistributedScheduler>,
    ) -> Result<String> {
        match action {
            MotorAction::ExecuteCommand { command } => self.execute_command(command).await,
            MotorAction::WriteFile { path, content } => {
                self.execute_write_file(path, content, memory, _dist).await
            }
            MotorAction::ReadFile { path } => self.execute_read_file(path, memory).await,
            MotorAction::ReadFunction { path, function_name } => {
                self.execute_read_function(path, function_name, memory).await
            }
            MotorAction::ReadFileChunk { path, start_line, max_lines } => {
                self.execute_read_file_chunk(path, start_line, max_lines).await
            }
            MotorAction::SearchCode { path, query } => self.execute_search_code(path, query).await,
            MotorAction::ReplaceLines { path, start_line, end_line, replacement } => {
                self.execute_replace_lines(path, start_line, end_line, replacement).await
            }
            MotorAction::RunTests { test_target } => self.execute_run_tests(test_target).await,
            MotorAction::AtomicPatch { patches } => {
                self.execute_atomic_patch(patches, memory, _dist).await
            }
            MotorAction::DiffPatch { path, search, replace } => {
                self.execute_diff_patch(path, search, replace, memory, _dist).await
            }
            MotorAction::PatchFunction { path, function_name, new_body } => {
                self.execute_patch_function(path, function_name, new_body, memory, _dist).await
            }
            MotorAction::SearchMemory { query } => self.execute_search_memory(query, memory).await,
            MotorAction::ScrapeUrl { url, prompt } => {
                self.execute_scrape_url(url, prompt, memory).await
            }
            MotorAction::PatchFile { path, target, replacement } => {
                self.execute_patch_file(path, target, replacement, memory, _dist).await
            }
            MotorAction::SynthesizeReport { output_path, source_files } => {
                self.execute_synthesize_report(output_path, source_files, _dist).await
            }
            MotorAction::Halt { reasoning } => {
                Ok(format!("[HALT] {}", crate::evidence_markers::defang_markers(&reasoning)))
            }
            MotorAction::PolyglotAstPatch { .. } => {
                Err(anyhow!("PolyglotAstPatch is defined but not yet implemented in the executor"))
            }
        }
    }
}

