use crate::motor_cortex::{MotorAction, MotorCommand};
use crate::policy::ExecutionSandbox;
use anyhow::{anyhow, Result};

/// Parse the most recent `[CONTRACT_FIRST_FORCED] search_code:<path>:<query>`
/// line from evidence. Returns `None` when no such line exists or when
/// either component is empty after trimming.
pub fn forced_search_from_evidence(evidence: &str) -> Option<(String, String)> {
    evidence.lines().rev().find_map(|line| {
        let stripped = line
            .trim_start()
            .strip_prefix(crate::evidence_markers::tag::CONTRACT_FIRST_FORCED)?
            .strip_prefix(" search_code:")?;
        let (path, query) = stripped.split_once(':')?;
        let path = path.trim();
        let query = query.trim();
        if path.is_empty() || query.is_empty() {
            return None;
        }
        Some((path.to_string(), query.to_string()))
    })
}

/// Enforce that a `SearchCode` action matches the currently-forced
/// `search_code` strategy in evidence.
///
/// Skipped when:
/// * no forced `search_code` line exists in evidence,
/// * the forced target is already satisfied by a `[SEARCH_CODE_OK]`
///   block in evidence (so the cortex can move on to other work), or
/// * the action is not a `SearchCode`.
///
/// Returns `ACTION_GATE_STRATEGY_MISMATCH` on path or query divergence.
fn forced_search_paths_match(actual: &str, expected: &str) -> bool {
    let a = actual.trim();
    let e = expected.trim();
    if a == e {
        return true;
    }
    if a.split('/').any(|c| c == "..") || e.split('/').any(|c| c == "..") {
        return false;
    }
    let norm = |p: &str| -> String {
        let mut s = p.trim_start_matches("./").trim_end_matches('/').to_string();
        if let Ok(cwd) = std::env::current_dir() {
            let cwd_s = cwd.to_string_lossy().trim_end_matches('/').to_string();
            if s == cwd_s {
                return ".".to_string();
            }
            if let Some(rest) = s.strip_prefix(&format!("{}/", cwd_s)) {
                s = rest.to_string();
            }
        }
        let s = s.trim_start_matches("./").trim_end_matches('/');
        if s.is_empty() {
            ".".to_string()
        } else {
            s.to_string()
        }
    };
    norm(a) == norm(e)
}

/// Enforce that a ReadFile/ReadFileChunk matches the currently-forced
/// `read_file:<path>` strategy. Only the most recent [CONTRACT_FIRST_FORCED]
/// line counts. Released once the read is satisfied or after 3 forcings
/// (recovery stops re-forcing at the same point). Writes and commands are
/// never blocked here.
pub fn check_forced_read(evidence: &str, action: &MotorAction) -> Result<()> {
    let path = match action {
        MotorAction::ReadFile { path } | MotorAction::ReadFileChunk { path, .. } => path,
        _ => return Ok(()),
    };
    let Some(last) = evidence
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with(crate::evidence_markers::tag::CONTRACT_FIRST_FORCED))
    else {
        return Ok(());
    };
    let last = last.trim();
    let Some(expected) = last
        .strip_prefix(crate::evidence_markers::tag::CONTRACT_FIRST_FORCED)
        .and_then(|r| r.strip_prefix(" read_file:"))
    else {
        return Ok(());
    };
    let expected = expected.trim();
    if expected.is_empty() {
        return Ok(());
    }
    let satisfied = crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
        evidence,
        1.0,
        &[crate::completion_engine::CompletionCondition::ReadPathAcquired {
            path: expected.to_string(),
        }],
    );
    if satisfied
        || crate::evidence_paths::is_module_dir_in_evidence(evidence, expected)
        || evidence.lines().filter(|l| l.trim() == last).count() >= 3
    {
        return Ok(());
    }
    if !forced_search_paths_match(path, expected) {
        return Err(anyhow!(
            "ACTION_GATE_STRATEGY_MISMATCH: forced strategy requires read_file:{}; got read of {}",
            expected,
            path
        ));
    }
    Ok(())
}

pub fn check_forced_search(evidence: &str, action: &MotorAction) -> Result<()> {
    let Some((expected_path, expected_query)) = forced_search_from_evidence(evidence) else {
        return Ok(());
    };
    let target = format!("{}:{}", expected_path, expected_query);
    if crate::evidence_markers::search_checked_satisfied(evidence, &target) {
        return Ok(());
    }
    // Recovery stops re-forcing after 3 lines; release the gate too, so an
    // unsatisfiable forced search cannot block every other search.
    let forced_line = format!(
        "{} search_code:{}:{}",
        crate::evidence_markers::tag::CONTRACT_FIRST_FORCED,
        expected_path,
        expected_query
    );
    if evidence.lines().filter(|l| l.trim() == forced_line).count() >= 3 {
        return Ok(());
    }
    if let MotorAction::SearchCode { path, query } = action {
        if !forced_search_paths_match(path, &expected_path)
            || !query.trim().eq_ignore_ascii_case(expected_query.trim())
        {
            return Err(anyhow!(
                "ACTION_GATE_STRATEGY_MISMATCH: forced strategy requires search_code:{}:{}; got search_code:{}:{}",
                expected_path,
                expected_query,
                path,
                query
            ));
        }
    }
    Ok(())
}

pub struct ActionGate {
    sandbox: ExecutionSandbox,
}

impl ActionGate {
    pub fn new() -> Self {
        Self { sandbox: ExecutionSandbox::strict_lockdown() }
    }

    pub fn with_capabilities(caps: Vec<crate::policy::Capability>) -> Self {
        Self { sandbox: ExecutionSandbox { active_capabilities: caps } }
    }

    fn required_capability_for(action: &MotorAction) -> crate::policy::Capability {
        match action {
            MotorAction::ExecuteCommand { .. } | MotorAction::RunTests { .. } => {
                crate::policy::Capability::ExecuteSystemCall
            }
            MotorAction::WriteFile { .. }
            | MotorAction::ReplaceLines { .. }
            | MotorAction::AtomicPatch { .. }
            | MotorAction::DiffPatch { .. }
            | MotorAction::PatchFunction { .. }
            | MotorAction::PatchFile { .. }
            | MotorAction::SynthesizeReport { .. }
            | MotorAction::PolyglotAstPatch { .. } => crate::policy::Capability::WriteSubstrate,
            MotorAction::ReadFile { .. }
            | MotorAction::ReadFunction { .. }
            | MotorAction::ReadFileChunk { .. }
            | MotorAction::SearchCode { .. }
            | MotorAction::SearchMemory { .. }
            | MotorAction::ScrapeUrl { .. } => crate::policy::Capability::ReadSubstrate,
            MotorAction::Halt { .. } => crate::policy::Capability::HaltCognition,
        }
    }

    fn validate_execute_command_action(&self, cmd_str: &str) -> Result<()> {
        let cmd_lower = cmd_str.to_lowercase();
        if cmd_lower.contains("rm -rf /")
            || cmd_lower.contains("rm -rf ~")
            || cmd_lower.contains("mkfs")
        {
            return Err(anyhow!(
                "ACTION_GATE_SECURITY_VIOLATION: Destructive command blocked: '{}'",
                cmd_str
            ));
        }
        if command_inspects_secrets(&cmd_lower) {
            return Err(anyhow!(
                "ACTION_GATE_SECURITY_VIOLATION: Secret inspection command blocked: '{}'",
                cmd_str
            ));
        }
        self.sandbox
            .validate_intent("execute_command")
            .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
    }

    fn validate_scrape_url_action(&self, url: &str, prompt: &str) -> Result<()> {
        let lower = url.to_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(anyhow!(
                "ACTION_GATE_SECURITY_VIOLATION: Scrape URL must use http:// or https://: '{}'",
                url
            ));
        }
        let after_scheme = if lower.starts_with("https://") { &url[8..] } else { &url[7..] };
        let host_only = after_scheme.split(['/', '?', '#']).next().unwrap_or(after_scheme);
        if host_only.trim().is_empty() {
            return Err(anyhow!("ACTION_GATE_SECURITY_VIOLATION: Scrape URL has no host."));
        }
        if crate::secrets_guard::host_is_private(host_only) {
            return Err(anyhow!(
                "ACTION_GATE_SECURITY_VIOLATION: Scrape URL targets a private host: '{}'. \
                 NOTE: string-only check; does NOT resolve DNS or follow redirects. \
                 A public host that 302s to a private address is still allowed through.",
                host_only
            ));
        }
        if prompt.trim().is_empty() {
            return Err(anyhow!(
                "ACTION_GATE_SECURITY_VIOLATION: Scrape extraction prompt cannot be empty."
            ));
        }
        self.sandbox
            .validate_intent("scrape_url")
            .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
    }

    fn validate_mutation_action(&self, action: &MotorAction) -> Result<()> {
        match action {
            MotorAction::PolyglotAstPatch { path, .. } => {
                if path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal denied in AST patch."
                    ));
                }
                self.sandbox
                    .validate_intent("patch_function")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::PatchFile { path, .. } => {
                if path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal detected: '{}'",
                        path
                    ));
                }
                self.sandbox
                    .validate_intent("patch_file")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::WriteFile { path, content } => {
                if path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal detected: '{}'",
                        path
                    ));
                }
                if content.contains("GEMINI_API_KEY=") || content.contains("NVIDIA_API_KEY=") {
                    return Err(anyhow!("ACTION_GATE_SECURITY_VIOLATION: Plaintext API key leak blocked in WriteFile."));
                }
                self.sandbox
                    .validate_intent("write_file")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::ReplaceLines { path, .. } => {
                if path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal detected: '{}'",
                        path
                    ));
                }
                self.sandbox
                    .validate_intent("replace_lines")
                    .map_err(|e| anyhow::anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::AtomicPatch { patches } => {
                for patch in patches {
                    let raw_path = std::path::Path::new(&patch.path);
                    if raw_path.components().any(|c| c.as_os_str() == "..") {
                        return Err(anyhow::anyhow!("ACTION_GATE_SECURITY_VIOLATION: Path traversal denied via .. in AtomicPatch"));
                    }
                }
                self.sandbox
                    .validate_intent("write_file")
                    .map_err(|e| anyhow::anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::DiffPatch { path, .. } => {
                if path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal detected: '{}'",
                        path
                    ));
                }
                self.sandbox
                    .validate_intent("diff_patch")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::PatchFunction { path, .. } => {
                if path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal detected: '{}'",
                        path
                    ));
                }
                self.sandbox
                    .validate_intent("patch_function")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::SynthesizeReport { output_path, .. } => {
                if output_path.contains("..") {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: Path traversal detected: '{}'",
                        output_path
                    ));
                }
                self.sandbox
                    .validate_intent("write_file")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::ExecuteCommand { .. }
            | MotorAction::RunTests { .. }
            | MotorAction::ReadFile { .. }
            | MotorAction::ReadFunction { .. }
            | MotorAction::ReadFileChunk { .. }
            | MotorAction::SearchCode { .. }
            | MotorAction::SearchMemory { .. }
            | MotorAction::ScrapeUrl { .. }
            | MotorAction::Halt { .. } => Err(anyhow!(
                "ACTION_GATE_POLICY_FAULT: non-mutation action routed to validate_mutation_action"
            )),
        }
    }

    pub fn approve(&self, command: &MotorCommand) -> Result<()> {
        let action_capability = Self::required_capability_for(&command.action);
        if command.required_capability != action_capability {
            return Err(anyhow!(
                "ACTION_GATE_CAPABILITY_MISMATCH: action requires {:?}, command declares {:?}",
                action_capability,
                command.required_capability
            ));
        }

        match &command.action {
            MotorAction::ExecuteCommand { command: cmd_str } => {
                self.validate_execute_command_action(cmd_str)
            }
            MotorAction::ReadFile { path } => {
                if crate::secrets_guard::is_secret_path(path) {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: secret material read blocked: '{}'",
                        path
                    ));
                }
                self.sandbox
                    .validate_intent("read_file")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::ReadFunction { .. } => self
                .sandbox
                .validate_intent("read_function")
                .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e)),
            MotorAction::ReadFileChunk { path, .. } => {
                if crate::secrets_guard::is_secret_path(path) {
                    return Err(anyhow!(
                        "ACTION_GATE_SECURITY_VIOLATION: secret material read blocked: '{}'",
                        path
                    ));
                }
                self.sandbox
                    .validate_intent("read_file_chunk")
                    .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e))
            }
            MotorAction::SearchCode { .. } => self
                .sandbox
                .validate_intent("search_code")
                .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e)),
            MotorAction::RunTests { .. } => self
                .sandbox
                .validate_intent("run_tests")
                .map_err(|e| anyhow::anyhow!("ACTION_GATE_POLICY_FAULT: {}", e)),
            MotorAction::SearchMemory { .. } => self
                .sandbox
                .validate_intent("search_memory")
                .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e)),
            MotorAction::ScrapeUrl { url, prompt } => self.validate_scrape_url_action(url, prompt),
            MotorAction::Halt { .. } => self
                .sandbox
                .validate_intent("halt")
                .map_err(|e| anyhow!("ACTION_GATE_POLICY_FAULT: {}", e)),
            MotorAction::WriteFile { .. }
            | MotorAction::ReplaceLines { .. }
            | MotorAction::AtomicPatch { .. }
            | MotorAction::DiffPatch { .. }
            | MotorAction::PatchFunction { .. }
            | MotorAction::PatchFile { .. }
            | MotorAction::SynthesizeReport { .. }
            | MotorAction::PolyglotAstPatch { .. } => {
                self.validate_mutation_action(&command.action)
            }
        }
    }

    /// Approve a motor command, additionally enforcing that a forced
    /// `search_code` strategy is followed exactly.
    ///
    /// Delegates to `approve` for every check other than the forced-search
    /// match, so non-search actions and non-forced searches behave
    /// identically to the plain `approve` path.
    ///
    /// Rejection travels through the same `Result<()>` channel as every
    /// other `approve` failure. Both current call sites
    /// (`sovereign_core::execute_action` and
    /// `CorticalLoop::execute_actions`) handle `Err` by logging,
    /// adding an observation node, and continuing — no new termination
    /// behavior is introduced.
    pub fn approve_with_forced_search(&self, command: &MotorCommand, evidence: &str) -> Result<()> {
        check_forced_search(evidence, &command.action)?;
        check_forced_read(evidence, &command.action)?;
        self.approve(command)
    }
}

impl Default for ActionGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Commands that read process environment or dotenv files. A denylist is a
/// speed bump, not a boundary: the executor should also spawn children with a
/// scrubbed environment.
fn command_inspects_secrets(cmd_lower: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "printenv",
        "os.environ",
        "os.getenv",
        "getenv(",
        "process.env",
        "environ",
        "export -p",
        "declare -x",
        "declare -p",
        "env |",
        "cat .env",
    ];
    if NEEDLES.iter().any(|n| cmd_lower.contains(n)) {
        return true;
    }
    let toks: Vec<&str> = cmd_lower
        .split(|c: char| c.is_whitespace() || c == '\'' || c == '"' || c == ';' || c == '&')
        .filter(|t| !t.is_empty())
        .collect();
    for (i, t) in toks.iter().enumerate() {
        let leaf = t.rsplit('/').next().unwrap_or(t);
        if leaf.starts_with(".env") {
            return true;
        }
        if *t == "env" {
            match toks.get(i + 1) {
                None => return true,
                Some(n) if n.starts_with('|') || n.starts_with('>') => return true,
                _ => {}
            }
        }
    }
    false
}

#[cfg(test)]
mod forced_search_gate_tests {
    use super::{check_forced_search, forced_search_from_evidence};
    use crate::motor_cortex::MotorAction;

    fn search(path: &str, query: &str) -> MotorAction {
        MotorAction::SearchCode { path: path.to_string(), query: query.to_string() }
    }

    #[test]
    fn matching_path_and_query_are_accepted() {
        let evidence = "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n";
        let action = search("Cargo.toml", "workspace");
        assert!(check_forced_search(evidence, &action).is_ok());
    }

    #[test]
    fn path_mismatch_is_rejected() {
        let evidence = "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n";
        let action = search("vendor/external_repo", "workspace");
        let err = check_forced_search(evidence, &action).unwrap_err();
        assert!(err.to_string().contains("ACTION_GATE_STRATEGY_MISMATCH"));
    }

    #[test]
    fn query_mismatch_is_rejected() {
        let evidence = "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n";
        let action = search("Cargo.toml", "HAND.toml");
        let err = check_forced_search(evidence, &action).unwrap_err();
        assert!(err.to_string().contains("ACTION_GATE_STRATEGY_MISMATCH"));
    }

    #[test]
    fn satisfied_target_does_not_block_a_different_search() {
        let evidence = concat!(
            "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n",
            "[SEARCH_CODE_OK] Path: /root/AthenaFusionX/Cargo.toml | Query: 'workspace'\nMATCHES:\n1:[workspace]\n",
        );
        let action = search("src", "todo!");
        assert!(check_forced_search(evidence, &action).is_ok());
    }

    #[test]
    fn no_forced_line_leaves_action_unchanged() {
        let action = search("vendor/external_repo", "anything");
        assert!(check_forced_search("ordinary evidence\n", &action).is_ok());
    }

    #[test]
    fn non_search_action_with_forced_line_is_unaffected() {
        let evidence = "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n";
        let action = MotorAction::ReadFile { path: "Cargo.toml".to_string() };
        assert!(check_forced_search(evidence, &action).is_ok());
    }

    #[test]
    fn extraction_reads_most_recent_forced_line() {
        let evidence = concat!(
            "[CONTRACT_FIRST_FORCED] search_code:old/path:oldterm\n",
            "some other evidence\n",
            "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n",
            "more evidence\n",
        );
        assert_eq!(
            forced_search_from_evidence(evidence),
            Some(("Cargo.toml".to_string(), "workspace".to_string()))
        );
    }

    #[test]
    fn extraction_handles_dot_root_form() {
        let evidence = "[CONTRACT_FIRST_FORCED] search_code:.:todo!\n";
        assert_eq!(
            forced_search_from_evidence(evidence),
            Some((".".to_string(), "todo!".to_string()))
        );
    }

    #[test]
    fn extraction_returns_none_without_forced_line() {
        assert_eq!(forced_search_from_evidence("ordinary evidence\n"), None);
    }

    #[test]
    fn abs_cwd_path_and_trailing_slash_are_accepted() {
        let cwd = std::env::current_dir().unwrap();
        let abs = cwd.join("Cargo.toml").to_string_lossy().to_string();
        let evidence = "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n";
        assert!(check_forced_search(evidence, &search(&abs, "workspace")).is_ok());

        let slash_ev = "[CONTRACT_FIRST_FORCED] search_code:bins/:main\n";
        assert!(check_forced_search(slash_ev, &search("bins", "main")).is_ok());
    }
}

#[cfg(test)]
mod p9_forced_cap_tests {
    use super::*;

    fn search(path: &str, query: &str) -> MotorAction {
        MotorAction::SearchCode { path: path.into(), query: query.into() }
    }
    const L: &str = "[CONTRACT_FIRST_FORCED] search_code:Cargo.toml:workspace\n";

    #[test]
    fn forced_search_still_enforced_below_cap() {
        let ev = L.repeat(2);
        assert!(check_forced_search(&ev, &search("other", "x")).is_err());
    }

    #[test]
    fn forced_search_released_after_three_forcings() {
        let ev = L.repeat(3);
        assert!(check_forced_search(&ev, &search("other", "x")).is_ok());
    }
}

#[cfg(test)]
mod forced_read_gate_tests {
    use super::*;

    fn read(p: &str) -> MotorAction {
        MotorAction::ReadFile { path: p.into() }
    }
    const L: &str = "[CONTRACT_FIRST_FORCED] read_file:a.rs\n";

    #[test]
    fn mismatched_read_is_rejected() {
        assert!(check_forced_read(L, &read("b.rs")).is_err());
    }

    #[test]
    fn matching_read_is_accepted() {
        assert!(check_forced_read(L, &read("a.rs")).is_ok());
    }

    #[test]
    fn satisfied_read_releases_gate() {
        let ev = format!("{L}[READ_OK] a.rs\nFULL FILE CONTENT:\nx\n");
        assert!(check_forced_read(&ev, &read("b.rs")).is_ok());
    }

    #[test]
    fn gate_released_after_three_forcings() {
        assert!(check_forced_read(&L.repeat(3), &read("b.rs")).is_ok());
    }

    #[test]
    fn writes_and_commands_are_never_blocked() {
        let w = MotorAction::WriteFile { path: "z.rs".into(), content: String::new() };
        let c = MotorAction::ExecuteCommand { command: "ls".into() };
        assert!(check_forced_read(L, &w).is_ok());
        assert!(check_forced_read(L, &c).is_ok());
    }

    #[test]
    fn latest_forced_line_being_a_search_does_not_gate_reads() {
        let ev = format!("{L}[CONTRACT_FIRST_FORCED] search_code:.:todo\n");
        assert!(check_forced_read(&ev, &read("b.rs")).is_ok());
    }
}

#[cfg(test)]
mod authorization_boundary_regression_tests {
    use super::*;
    use crate::motor_cortex::{MotorAction, MotorCommand};
    use crate::policy::Capability;

    fn command(action: MotorAction, capability: Capability) -> MotorCommand {
        MotorCommand {
            intent_id: "authorization-test".to_string(),
            parent_action_id: None,
            action,
            required_capability: capability,
            rationale: "authorization regression test".to_string(),
        }
    }

    #[test]
    fn strict_lockdown_allows_read() {
        let gate = ActionGate::new();
        let cmd = command(
            MotorAction::ReadFile { path: "README.md".to_string() },
            Capability::ReadSubstrate,
        );
        assert!(gate.approve(&cmd).is_ok());
    }

    #[test]
    fn strict_lockdown_allows_halt() {
        let gate = ActionGate::new();
        let cmd =
            command(MotorAction::Halt { reasoning: "stop".to_string() }, Capability::HaltCognition);
        assert!(gate.approve(&cmd).is_ok());
    }

    #[test]
    fn strict_lockdown_rejects_write() {
        let gate = ActionGate::new();
        let cmd = command(
            MotorAction::WriteFile { path: "test.txt".to_string(), content: "test".to_string() },
            Capability::WriteSubstrate,
        );
        assert!(gate.approve(&cmd).is_err());
    }

    #[test]
    fn strict_lockdown_rejects_command_execution() {
        let gate = ActionGate::new();
        let cmd = command(
            MotorAction::ExecuteCommand { command: "true".to_string() },
            Capability::ExecuteSystemCall,
        );
        assert!(gate.approve(&cmd).is_err());
    }

    #[test]
    fn mismatched_declared_capability_is_rejected() {
        let gate = ActionGate::with_capabilities(vec![
            Capability::ReadSubstrate,
            Capability::WriteSubstrate,
            Capability::ExecuteSystemCall,
            Capability::HaltCognition,
        ]);
        let cmd = command(
            MotorAction::ReadFile { path: "README.md".to_string() },
            Capability::ExecuteSystemCall,
        );
        assert!(gate.approve(&cmd).is_err());
    }

    #[test]
    fn patch_file_has_a_valid_write_taxonomy() {
        let gate = ActionGate::with_capabilities(vec![Capability::WriteSubstrate]);
        let cmd = command(
            MotorAction::PatchFile {
                path: "test.txt".to_string(),
                target: "old".to_string(),
                replacement: "new".to_string(),
            },
            Capability::WriteSubstrate,
        );
        assert!(gate.approve(&cmd).is_ok());
    }

    #[test]
    fn patch_file_and_replace_lines_reject_traversal() {
        let gate = ActionGate::with_capabilities(vec![Capability::WriteSubstrate]);
        let patch_cmd = command(
            MotorAction::PatchFile {
                path: "../escape.txt".to_string(),
                target: "old".to_string(),
                replacement: "new".to_string(),
            },
            Capability::WriteSubstrate,
        );
        assert!(gate.approve(&patch_cmd).is_err());

        let replace_cmd = command(
            MotorAction::ReplaceLines {
                path: "../escape.txt".to_string(),
                start_line: 1,
                end_line: 1,
                replacement: "new".to_string(),
            },
            Capability::WriteSubstrate,
        );
        assert!(gate.approve(&replace_cmd).is_err());
    }
}

#[cfg(test)]
mod secret_cmd_tests {
    use super::command_inspects_secrets as f;
    #[test]
    fn blocks_env_dumps() {
        assert!(f("python3 -c \"import os; print(dict(os.environ))\""));
        assert!(f("printenv"));
        assert!(f("env"));
        assert!(f("cat /root/athenafusionx/.env"));
        assert!(f("export -p"));
    }
    #[test]
    fn allows_normal_commands() {
        assert!(!f("python3 tmp/stress/a8/count.py"));
        assert!(!f("cargo build -j 3"));
        assert!(!f("rustc --test tmp/stress/a2/lib.rs -o tmp/stress/a2/test_fib"));
    }
}
pub fn check_expected_failure_write(
    conditions: &[crate::completion_engine::CompletionCondition],
    target: &str,
) -> Result<()> {
    use crate::completion_engine::CompletionCondition as C;
    if !conditions.iter().any(|c| matches!(c, C::ExpectedFailureEvidenced)) {
        return Ok(());
    }
    let has_path = conditions
        .iter()
        .any(|c| matches!(c, C::WritePathAcquired { .. } | C::PatchPathAcquired { .. }));
    if !has_path {
        return Ok(());
    }
    let ok = conditions.iter().any(|c| match c {
        C::WritePathAcquired { path } | C::PatchPathAcquired { path, .. } => {
            forced_search_paths_match(target, path)
        }
        _ => false,
    });
    if ok {
        Ok(())
    } else {
        Err(anyhow!("ACTION_GATE_FIXTURE_PROTECTED: {} is not a deliverable", target))
    }
}

pub fn check_expected_failure_action(
    conditions: &[crate::completion_engine::CompletionCondition],
    action: &MotorAction,
) -> Result<()> {
    match action {
        MotorAction::WriteFile { path, .. }
        | MotorAction::ReplaceLines { path, .. }
        | MotorAction::DiffPatch { path, .. }
        | MotorAction::PatchFunction { path, .. }
        | MotorAction::PatchFile { path, .. }
        | MotorAction::PolyglotAstPatch { path, .. }
        | MotorAction::SynthesizeReport { output_path: path, .. } => {
            check_expected_failure_write(conditions, path)
        }
        MotorAction::AtomicPatch { patches } => {
            for patch in patches {
                check_expected_failure_write(conditions, &patch.path)?;
            }
            Ok(())
        }
        MotorAction::ExecuteCommand { command } => {
            if let Some(t) = crate::executor::detect_shell_write_target(command) {
                check_expected_failure_write(conditions, &t)?;
            }
            Ok(())
        }
        MotorAction::RunTests { .. }
        | MotorAction::ReadFile { .. }
        | MotorAction::ReadFunction { .. }
        | MotorAction::ReadFileChunk { .. }
        | MotorAction::SearchCode { .. }
        | MotorAction::SearchMemory { .. }
        | MotorAction::ScrapeUrl { .. }
        | MotorAction::Halt { .. } => Ok(()),
    }
}

#[cfg(test)]
mod expected_failure_write_tests {
    use super::{check_expected_failure_action, check_expected_failure_write};
    use crate::completion_engine::CompletionCondition as C;
    use crate::motor_cortex::MotorAction;

    #[test]
    fn protects_fixture_allows_report() {
        let c = [
            C::WritePathAcquired { path: "tmp/a6/error_report.md".into() },
            C::ExpectedFailureEvidenced,
        ];
        assert!(check_expected_failure_write(&c, "tmp/a6/broken.rs").is_err());
        assert!(check_expected_failure_write(&c, "./tmp/a6/error_report.md").is_ok());
    }

    #[test]
    fn blocks_patch_and_write_variants() {
        let c = [
            C::WritePathAcquired { path: "tmp/a6/error_report.md".into() },
            C::ExpectedFailureEvidenced,
        ];
        let diff = MotorAction::DiffPatch {
            path: "tmp/a6/broken.rs".into(),
            search: "a".into(),
            replace: "b".into(),
        };
        assert!(check_expected_failure_action(&c, &diff).is_err());
    }

    #[test]
    fn ordinary_nodes_unaffected() {
        let c = [C::WritePathAcquired { path: "a.rs".into() }];
        assert!(check_expected_failure_write(&c, "b.rs").is_ok());
    }
}
