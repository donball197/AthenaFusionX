//! Mirror sidecar delegation: shared bridge construction.

/// Create a `MirrorBridge` connected to the local mirror-agent sidecar
/// at `127.0.0.1:8081`, configured with the current working directory
/// as the workspace root.
pub(super) fn create_bridge() -> anyhow::Result<crate::mirror_bridge::MirrorBridge> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    crate::mirror_bridge::MirrorBridge::new("http://127.0.0.1:8081")
        .with_workspace_root(cwd)
}

/// Attempt a simple Mirror delegation write.
///
/// Returns `Ok(())` on success. Returns `Err(message)` on bridge-creation
/// failure or delegation failure. Does NOT modify session evidence or log --
/// callers handle those.
pub(super) async fn try_delegate(
    target: &str,
    mission: &str,
    evidence: &str,
) -> Result<(), String> {
    let bridge = create_bridge().map_err(|e| e.to_string())?;
    bridge
        .delegate_write(target, mission, evidence)
        .await
        .map_err(|e| e.to_string())
}
