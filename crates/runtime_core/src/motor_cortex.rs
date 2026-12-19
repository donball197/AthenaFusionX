use crate::agent_protocol::AgentAction;
use crate::intent_contract::IntentContract;
use crate::policy::Capability;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MotorAction {
    ExecuteCommand { command: String },
    WriteFile { path: String, content: String },
    ReadFile { path: String },
    ReadFunction { path: String, function_name: String },
    ReadFileChunk { path: String, start_line: usize, max_lines: usize },
    SearchCode { path: String, query: String },
    SearchMemory { query: String },
    ScrapeUrl { url: String, prompt: String },
    ReplaceLines { path: String, start_line: usize, end_line: usize, replacement: String },
    RunTests { test_target: String },
    AtomicPatch { patches: Vec<crate::agent_protocol::FilePatch> },
    DiffPatch { path: String, search: String, replace: String },
    PatchFunction { path: String, function_name: String, new_body: String },
    PatchFile { path: String, target: String, replacement: String },
    SynthesizeReport { output_path: String, source_files: Vec<String> },
    PolyglotAstPatch { path: String, pattern_name: String, patch_snippet: String },
    Halt { reasoning: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotorCommand {
    pub intent_id: String,
    pub parent_action_id: Option<String>,
    pub action: MotorAction,
    pub required_capability: Capability,
    pub rationale: String,
}

pub struct MotorCortex;

impl MotorCortex {
    fn translate_action(action: AgentAction) -> Result<MotorAction, String> {
        let motor_action = match action {
            AgentAction::ExecuteCommand { command, .. } =>
                MotorAction::ExecuteCommand { command },
            AgentAction::WriteFile { path, content, .. } =>
                MotorAction::WriteFile { path, content },
            AgentAction::ReadFile { path, .. } =>
                MotorAction::ReadFile { path },
            AgentAction::ReadFunction { path, function_name, .. } =>
                MotorAction::ReadFunction { path, function_name },
            AgentAction::ReadFileChunk { path, start_line, max_lines, .. } =>
                MotorAction::ReadFileChunk { path, start_line, max_lines },
            AgentAction::SearchCode { path, query, .. } =>
                MotorAction::SearchCode { path, query },
            AgentAction::SearchMemory { query, .. } =>
                MotorAction::SearchMemory { query },
            AgentAction::ScrapeUrl { url, prompt, .. } =>
                MotorAction::ScrapeUrl { url, prompt },
            AgentAction::ReplaceLines {
                path, start_line, end_line, replacement, ..
            } => MotorAction::ReplaceLines {
                path, start_line, end_line, replacement
            },
            AgentAction::RunTests { test_target, .. } =>
                MotorAction::RunTests { test_target },
            AgentAction::AtomicPatch { patches, .. } =>
                MotorAction::AtomicPatch { patches },
            AgentAction::DiffPatch { path, search, replace, .. } =>
                MotorAction::DiffPatch { path, search, replace },
            AgentAction::PatchFunction {
                path, function_name, new_body, ..
            } => MotorAction::PatchFunction {
                path, function_name, new_body
            },
            AgentAction::PatchFile { path, target, replacement, .. } =>
                MotorAction::PatchFile { path, target, replacement },
            AgentAction::SynthesizeReport { output_path, source_files, .. } =>
                MotorAction::SynthesizeReport { output_path, source_files },
            AgentAction::Halt { reasoning, .. } =>
                MotorAction::Halt { reasoning },
            _ => {
                return Err(
                    "AgentAction has no supported MotorAction translation".to_string()
                );
            }
        };

        Ok(motor_action)
    }

    pub fn translate(
        intent: &IntentContract,
        parent_action_id: Option<String>,
        action: AgentAction,
        capability: Capability,
        rationale: String,
    ) -> Result<MotorCommand, String> {
        let motor_action = Self::translate_action(action)?;

        Ok(MotorCommand {
            intent_id: intent.id.to_string(),
            parent_action_id,
            action: motor_action,
            required_capability: capability,
            rationale,
        })
    }
}

#[cfg(test)]
mod action_translation_tests {
    use super::*;

    fn parse_action(json: &str) -> AgentAction {
        serde_json::from_str(json).expect("test AgentAction JSON must deserialize")
    }

    #[test]
    fn intentional_halt_remains_halt() {
        let action = parse_action(
            r#"{"type":"halt","reasoning":"intentional stop"}"#
        );

        let translated = MotorCortex::translate_action(action).unwrap();

        assert!(matches!(
            translated,
            MotorAction::Halt { reasoning } if reasoning == "intentional stop"
        ));
    }

    #[test]
    fn patch_file_maps_to_patch_file() {
        let action = parse_action(
            r#"{"type":"patch_file","path":"src/lib.rs","target":"old","replacement":"new"}"#
        );

        let translated = MotorCortex::translate_action(action).unwrap();

        assert!(matches!(
            translated,
            MotorAction::PatchFile { path, target, replacement }
                if path == "src/lib.rs"
                    && target == "old"
                    && replacement == "new"
        ));
    }

    #[test]
    fn vmo_create_is_rejected_instead_of_becoming_halt() {
        let action = parse_action(
            r#"{"type":"vmo_create","size":4096}"#
        );

        assert!(MotorCortex::translate_action(action).is_err());
    }

    #[test]
    fn spawn_subagent_is_rejected_instead_of_becoming_halt() {
        let action = parse_action(
            r#"{"type":"spawn_subagent","instruction":"test"}"#
        );

        assert!(MotorCortex::translate_action(action).is_err());
    }
}
