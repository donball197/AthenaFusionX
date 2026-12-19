use afx_bridge::{BridgeClient, BridgeConfig};
use axum::{
    body::Body,
    extract::{Json, State},
    http::{Request, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Router,
};
use base64::Engine;
use nexus_runtime_core::agent_protocol::AgentAction;
use nexus_runtime_core::wasm_forge::WasmForge;
use nexus_runtime_core::wasm_runtime::WasmRuntime;
use nexus_substrate::kernel::safe_kernel::SafeKernel;
use nexus_substrate::kernel::safe_vmo::SafeVmo;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore};

// --- State Management ---
struct NodeState {
    vmo_registry: Mutex<HashMap<u32, SafeVmo>>,
    auth_token: String,
    bridge_checks: Semaphore,
}

#[derive(Deserialize)]
struct VmoCreateReq {
    size: usize,
}
#[derive(Serialize)]
struct VmoCreateRes {
    handle: u32,
}
#[derive(Deserialize)]
struct VmoWriteReq {
    handle: u32,
    offset: usize,
    data: Vec<u8>,
}
#[derive(Deserialize)]
struct VmoReadReq {
    handle: u32,
    offset: usize,
    size: usize,
}
#[derive(Deserialize)]
struct ForgeReq {
    code: String,
}
#[derive(Serialize)]
struct ForgeRes {
    ok: bool,
    b64: Option<String>,
    error: Option<String>,
}
#[derive(Deserialize)]
struct ExecuteReq {
    wasm_b64: String,
    func_name: String,
    input: f32,
}
#[derive(Serialize)]
struct ExecuteRes {
    ok: bool,
    result: Option<f32>,
    error: Option<String>,
}
#[derive(Deserialize)]
struct VmoEntropyReq {
    handle: u32,
}
#[derive(Serialize)]
struct VmoEntropyRes {
    entropy: f32,
}

#[derive(Serialize)]
struct BridgeCapabilitiesRes {
    value: u64,
    platform_id: String,
}

#[derive(Serialize)]
struct BridgeStatusRes {
    connected: bool,
    ping: bool,
    capabilities: Option<BridgeCapabilitiesRes>,
}

#[derive(Serialize)]
struct BridgeProtocolRes {
    magic: String,
    version: u16,
    platform: &'static str,
    platform_id: String,
}

#[derive(Serialize)]
struct BridgeInventoryCapabilitiesRes {
    value: u64,
    advertised_operations: &'static [&'static str],
}

#[derive(Serialize)]
struct BridgeInventoryRes {
    connected: bool,
    client_authenticated: bool,
    ping: bool,
    protocol: Option<BridgeProtocolRes>,
    capabilities: Option<BridgeInventoryCapabilitiesRes>,
    execution_enabled: bool,
}

fn bridge_inventory_payload(
    result: Result<afx_bridge::Capabilities, ()>,
) -> (StatusCode, BridgeInventoryRes) {
    match result {
        Ok(capabilities) => (
            StatusCode::OK,
            BridgeInventoryRes {
                connected: true,
                client_authenticated: true,
                ping: true,
                protocol: Some(BridgeProtocolRes {
                    magic: String::from_utf8_lossy(&afx_bridge::MAGIC).into_owned(),
                    version: afx_bridge::PROTOCOL_VERSION,
                    platform: "android",
                    platform_id: format!("0x{:08X}", capabilities.platform_id),
                }),
                capabilities: Some(BridgeInventoryCapabilitiesRes {
                    value: capabilities.value,
                    advertised_operations: &["PING", "CAPS"],
                }),
                execution_enabled: false,
            },
        ),
        Err(()) => (
            StatusCode::SERVICE_UNAVAILABLE,
            BridgeInventoryRes {
                connected: false,
                client_authenticated: false,
                ping: false,
                protocol: None,
                capabilities: None,
                execution_enabled: false,
            },
        ),
    }
}

fn bridge_status_payload(
    result: Result<afx_bridge::Capabilities, ()>,
) -> (StatusCode, BridgeStatusRes) {
    match result {
        Ok(capabilities) => (
            StatusCode::OK,
            BridgeStatusRes {
                connected: true,
                ping: true,
                capabilities: Some(BridgeCapabilitiesRes {
                    value: capabilities.value,
                    platform_id: format!("0x{:08X}", capabilities.platform_id),
                }),
            },
        ),
        Err(()) => (
            StatusCode::SERVICE_UNAVAILABLE,
            BridgeStatusRes {
                connected: false,
                ping: false,
                capabilities: None,
            },
        ),
    }
}

// --- Middleware: Sovereign Guard ---
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn auth_guard(
    State(state): State<Arc<NodeState>>,
    req: Request<Body>,
    next: axum::middleware::Next,
) -> impl IntoResponse {
    let hdr = req.headers().get("Authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let tok = hdr.map(|h| h.strip_prefix("Bearer ").unwrap_or(h).trim());
    if matches!(
        tok,
        Some(t) if !t.is_empty()
            && constant_time_eq(t.as_bytes(), state.auth_token.as_bytes())
    ) {
        next.run(req).await
    } else {
        (StatusCode::UNAUTHORIZED, "Unauthorized").into_response()
    }
}

// --- Handlers ---
async fn create_vmo(
    State(state): State<Arc<NodeState>>,
    Json(req): Json<VmoCreateReq>,
) -> impl IntoResponse {
    match SafeKernel::create_vmo(req.size) {
        Ok(handle) => {
            if let Ok(vmo) = SafeVmo::new(req.size) {
                state.vmo_registry.lock().await.insert(handle, vmo);
                (StatusCode::OK, Json(VmoCreateRes { handle })).into_response()
            } else {
                (StatusCode::INTERNAL_SERVER_ERROR, "VMO Wrapper failure").into_response()
            }
        }
        Err(e) => (StatusCode::BAD_REQUEST, format!("Kernel Error: {:?}", e)).into_response(),
    }
}

async fn write_vmo(
    State(state): State<Arc<NodeState>>,
    Json(req): Json<VmoWriteReq>,
) -> impl IntoResponse {
    let registry = state.vmo_registry.lock().await;
    if let Some(vmo) = registry.get(&req.handle) {
        match vmo.write(req.offset, &req.data) {
            Ok(_) => StatusCode::OK.into_response(),
            Err(e) => (StatusCode::BAD_REQUEST, format!("Write Error: {:?}", e)).into_response(),
        }
    } else {
        (StatusCode::NOT_FOUND, "VMO handle not found").into_response()
    }
}

async fn read_vmo(
    State(state): State<Arc<NodeState>>,
    Json(req): Json<VmoReadReq>,
) -> impl IntoResponse {
    let registry = state.vmo_registry.lock().await;
    if let Some(vmo) = registry.get(&req.handle) {
        let mut buf = vec![0u8; req.size];
        match vmo.read_into(req.offset, &mut buf) {
            Ok(_) => Json(buf).into_response(),
            Err(e) => (StatusCode::BAD_REQUEST, format!("Read Error: {:?}", e)).into_response(),
        }
    } else {
        (StatusCode::NOT_FOUND, "VMO handle not found").into_response()
    }
}

async fn calculate_entropy(
    State(state): State<Arc<NodeState>>,
    Json(req): Json<VmoEntropyReq>,
) -> impl IntoResponse {
    if req.handle == 0 {
        return (StatusCode::OK, Json(VmoEntropyRes { entropy: 0.0 })).into_response();
    }
    let registry = state.vmo_registry.lock().await;
    if registry.contains_key(&req.handle) {
        let entropy = nexus_substrate::kernel::calculate_entropy(req.handle);
        (StatusCode::OK, Json(VmoEntropyRes { entropy })).into_response()
    } else {
        (StatusCode::NOT_FOUND, "VMO handle not found").into_response()
    }
}

async fn synthesize_wasm(Json(req): Json<ForgeReq>) -> impl IntoResponse {
    match WasmForge::synthesize_cell(&req.code).await {
        Ok(b64) => Json(ForgeRes { ok: true, b64: Some(b64), error: None }).into_response(),
        Err(e) => {
            Json(ForgeRes { ok: false, b64: None, error: Some(e.to_string()) }).into_response()
        }
    }
}

async fn execute_wasm(Json(req): Json<ExecuteReq>) -> impl IntoResponse {
    let bytes = match base64::engine::general_purpose::STANDARD.decode(&req.wasm_b64) {
        Ok(b) => b,
        Err(e) => {
            return Json(ExecuteRes { ok: false, result: None, error: Some(e.to_string()) })
                .into_response()
        }
    };
    match WasmRuntime::run_bytes(&bytes, &req.func_name, req.input) {
        Ok(res) => Json(ExecuteRes { ok: true, result: Some(res), error: None }).into_response(),
        Err(e) => {
            Json(ExecuteRes { ok: false, result: None, error: Some(e.to_string()) }).into_response()
        }
    }
}

fn translate_physical_action(
    action: nexus_runtime_core::agent_protocol::AgentAction,
) -> Result<nexus_runtime_core::motor_cortex::MotorAction, String> {
    use nexus_runtime_core::agent_protocol::AgentAction;
    use nexus_runtime_core::motor_cortex::MotorAction;

    let motor_action = match action {
        AgentAction::ExecuteCommand { command, .. } =>
            MotorAction::ExecuteCommand { command },
        AgentAction::WriteFile { path, content, .. } =>
            MotorAction::WriteFile { path, content },
        AgentAction::ReadFile { path, .. } =>
            MotorAction::ReadFile { path },
        AgentAction::ReadFileChunk {
            path, start_line, max_lines, ..
        } => MotorAction::ReadFileChunk {
            path, start_line, max_lines
        },
        AgentAction::SearchCode { path, query, .. } =>
            MotorAction::SearchCode { path, query },
        AgentAction::DiffPatch { path, search, replace, .. } =>
            MotorAction::DiffPatch { path, search, replace },
        AgentAction::PatchFunction {
            path, function_name, new_body, ..
        } => MotorAction::PatchFunction {
            path, function_name, new_body
        },
        AgentAction::SearchMemory { query, .. } =>
            MotorAction::SearchMemory { query },
        AgentAction::Halt { reasoning, .. } =>
            MotorAction::Halt { reasoning },
        _ => {
            return Err(
                "AgentAction is not supported by the physical HTTP endpoint".to_string()
            );
        }
    };

    Ok(motor_action)
}

#[cfg(test)]
mod physical_action_translation_tests {
    use super::*;
    use nexus_runtime_core::motor_cortex::MotorAction;

    fn parse_action(json: &str) -> AgentAction {
        serde_json::from_str(json).expect("test AgentAction JSON must deserialize")
    }

    #[test]
    fn intentional_halt_remains_halt() {
        let action = parse_action(
            r#"{"type":"halt","reasoning":"intentional stop"}"#
        );

        assert!(matches!(
            translate_physical_action(action),
            Ok(MotorAction::Halt { reasoning })
                if reasoning == "intentional stop"
        ));
    }

    #[test]
    fn vmo_create_is_rejected_by_physical_endpoint() {
        let action = parse_action(
            r#"{"type":"vmo_create","size":4096}"#
        );

        assert!(translate_physical_action(action).is_err());
    }

    #[test]
    fn spawn_subagent_is_rejected_by_physical_endpoint() {
        let action = parse_action(
            r#"{"type":"spawn_subagent","instruction":"test"}"#
        );

        assert!(translate_physical_action(action).is_err());
    }
    #[test]
    fn unsupported_physical_action_returns_422_before_executor_setup() {
        use axum::response::IntoResponse;

        let runtime = tokio::runtime::Runtime::new()
            .expect("test runtime must initialize");

        runtime.block_on(async {
            let action = parse_action(
                r#"{"type":"vmo_create","size":4096}"#
            );

            let response = execute_physical(axum::Json(action))
                .await
                .into_response();

            assert_eq!(
                response.status(),
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "unsupported physical action must return HTTP 422"
            );

            let body = axum::body::to_bytes(
                response.into_body(),
                usize::MAX,
            )
            .await
            .expect("response body must be readable");

            let body = String::from_utf8(body.to_vec())
                .expect("response body must be UTF-8");

            assert!(
                body.contains("ACTION_TRANSLATION_REJECTED"),
                "response must expose the translation rejection: {}",
                body
            );
        });
    }
}

// ⚡ PHASE 3: The magic endpoint that receives LLM actions from the Duet and executes them locally on the Node's filesystem.
async fn execute_physical(Json(action): Json<AgentAction>) -> impl IntoResponse {
    let motor_action = match translate_physical_action(action) {
        Ok(action) => action,
        Err(error) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("ACTION_TRANSLATION_REJECTED: {}", error),
            )
                .into_response();
        }
    };

    // ⚡ FIX: ToolExecutor was deleted during the Executor Unification pass.
    // As `nexus_node` acts as a remote satellite without a true Memory Palace
    // or VmoState right now, we spin up a localized RoboticExecutor instance.
    let mut executor = nexus_runtime_core::executor::RoboticExecutor::new(
        String::new(), // Edge nodes don't need the API key
    );

    // Mock up the substrate dependencies for the edge node
    let palace = match nexus_substrate::memory::MemoryPalace::new(
        ":memory:",
    )
    .await
    {
        Ok(p) => Arc::new(p),
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("MEMORY_INIT_FAILED: {}", e),
            )
                .into_response();
        }
    };
    let memory = Arc::new(
        nexus_runtime_core::memory_cortex::MemoryCortex::new(palace),
    );
    let vmo_state = Arc::new(Mutex::new(nexus_runtime_core::shared_state::VmoState::default()));
    let dist = Arc::new(nexus_runtime_core::distributed_scheduler::DistributedScheduler::new(
        Arc::new(nexus_runtime_core::cluster::ClusterMesh::new()),
    ));

    use nexus_runtime_core::motor_cortex::MotorAction;
    use nexus_runtime_core::policy::Capability;

    let required_capability = match &motor_action {
        MotorAction::ExecuteCommand { .. } | MotorAction::RunTests { .. } => {
            Capability::ExecuteSystemCall
        }
        MotorAction::WriteFile { .. }
        | MotorAction::ReplaceLines { .. }
        | MotorAction::AtomicPatch { .. }
        | MotorAction::DiffPatch { .. }
        | MotorAction::PatchFunction { .. }
        | MotorAction::PatchFile { .. }
        | MotorAction::SynthesizeReport { .. }
        | MotorAction::PolyglotAstPatch { .. } => Capability::WriteSubstrate,
        MotorAction::ReadFile { .. }
        | MotorAction::ReadFunction { .. }
        | MotorAction::ReadFileChunk { .. }
        | MotorAction::SearchCode { .. }
        | MotorAction::SearchMemory { .. }
        | MotorAction::ScrapeUrl { .. } => Capability::ReadSubstrate,
        MotorAction::Halt { .. } => Capability::HaltCognition,
    };

    let motor_cmd = nexus_runtime_core::motor_cortex::MotorCommand {
        intent_id: uuid::Uuid::new_v4().to_string(),
        parent_action_id: None,
        action: motor_action,
        required_capability,
        rationale: "HTTP_PHYSICAL_ACTION".to_string(),
    };

    let gate = nexus_runtime_core::action_gate::ActionGate::new();
    if let Err(error) = gate.approve(&motor_cmd) {
        return (
            StatusCode::FORBIDDEN,
            format!("ACTION_REJECTED: {}", error),
        )
            .into_response();
    }

    match executor.execute_motor_command(motor_cmd, memory, vmo_state, dist).await {
        Ok(obs) => (StatusCode::OK, obs).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, format!("ACTION_FAILED: {}", e)).into_response()
        }
    }
}

async fn bridge_status(State(state): State<Arc<NodeState>>) -> impl IntoResponse {
    let _permit = match state.bridge_checks.try_acquire() {
        Ok(permit) => permit,
        Err(_) => {
            let (status, payload) = bridge_status_payload(Err(()));
            return (status, Json(payload)).into_response();
        }
    };

    let result = tokio::task::spawn_blocking(|| {
        let mut client = BridgeClient::connect(&BridgeConfig::default())?;
        client.ping()?;
        client.capabilities()
    })
    .await;

    let bridge_result = match result {
        Ok(Ok(capabilities)) => Ok(capabilities),
        Ok(Err(_)) | Err(_) => Err(()),
    };

    let (status, payload) = bridge_status_payload(bridge_result);
    (status, Json(payload)).into_response()
}

async fn bridge_inventory(State(state): State<Arc<NodeState>>) -> impl IntoResponse {
    let _permit = match state.bridge_checks.try_acquire() {
        Ok(permit) => permit,
        Err(_) => {
            let (status, payload) = bridge_inventory_payload(Err(()));
            return (status, Json(payload)).into_response();
        }
    };

    let result = tokio::task::spawn_blocking(|| {
        let mut client = BridgeClient::connect(&BridgeConfig::default())?;
        client.ping()?;
        client.capabilities()
    })
    .await;

    let bridge_result = match result {
        Ok(Ok(capabilities)) => Ok(capabilities),
        Ok(Err(_)) | Err(_) => Err(()),
    };

    let (status, payload) = bridge_inventory_payload(bridge_result);
    (status, Json(payload)).into_response()
}

fn start_bridge_diagnostic() {
    let enabled = std::env::var("AFX_BRIDGE_CHECK")
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false);

    if !enabled {
        tracing::debug!("AthenaBridge diagnostic disabled");
        return;
    }

    let _task = tokio::spawn(async {
        let result = tokio::task::spawn_blocking(|| {
            let mut client = BridgeClient::connect(&BridgeConfig::default())?;
            client.ping()?;
            client.capabilities()?;
            Ok::<(), afx_bridge::BridgeError>(())
        })
        .await;

        match result {
            Ok(Ok(())) => {
                tracing::info!("AthenaBridge diagnostic: authenticated PING and CAPS passed");
            }
            Ok(Err(_)) => {
                tracing::warn!("AthenaBridge diagnostic failed; node HTTP service remains available");
            }
            Err(_) => {
                tracing::warn!("AthenaBridge diagnostic task failed; node HTTP service remains available");
            }
        }
    });
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();
    let auth_token = match std::env::var("NEXUS_NODE_AUTH_TOKEN") {
        Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => {
            tracing::error!("NEXUS_NODE_AUTH_TOKEN must be set");
            std::process::exit(1);
        }
    };
    let bind_addr = std::env::var("NEXUS_NODE_BIND")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1:8080".to_string());
    let state = Arc::new(NodeState {
        vmo_registry: Mutex::new(HashMap::new()),
        auth_token,
        bridge_checks: Semaphore::new(2),
    });

    let app = Router::new()
        .route("/api/vmo/create", post(create_vmo))
        .route("/api/vmo/write", post(write_vmo))
        .route("/api/vmo/read", post(read_vmo))
        .route("/api/vmo/entropy", post(calculate_entropy))
        .route("/api/action/physical", post(execute_physical))
        .route("/api/forge/synthesize", post(synthesize_wasm))
        .route("/api/forge/execute", post(execute_wasm))
        .route("/api/bridge/status", get(bridge_status))
        .route("/api/bridge/inventory", get(bridge_inventory))
        .route("/", get(|| async { "Sovereign Muscle Node Online" }))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth_guard,
        ))
        .with_state(state);

    let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("Bind {} failed: {}", bind_addr, e);
            std::process::exit(1);
        }
    };
    tracing::info!(">> [NODE] Muscle active on {}", bind_addr);
    start_bridge_diagnostic();
    if let Err(e) = axum::serve(listener, app).await {
        tracing::error!("Server error: {}", e);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod bridge_status_tests {
    use super::*;

    #[test]
    fn bridge_status_success_contains_capabilities() {
        let capabilities = afx_bridge::Capabilities {
            value: 42,
            platform_id: 0x414E4452,
        };

        let (status, payload) = bridge_status_payload(Ok(capabilities));

        assert_eq!(status, StatusCode::OK);
        assert!(payload.connected);
        assert!(payload.ping);

        let result = payload.capabilities.expect("capabilities expected");
        assert_eq!(result.value, 42);
        assert_eq!(result.platform_id, "0x414E4452");
    }

    #[test]
    fn bridge_status_failure_is_unavailable_without_details() {
        let (status, payload) = bridge_status_payload(Err(()));

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!payload.connected);
        assert!(!payload.ping);
        assert!(payload.capabilities.is_none());
    }
}


#[cfg(test)]
mod bridge_status_limit_tests {
    use tokio::sync::Semaphore;

    #[test]
    fn bridge_status_allows_two_concurrent_checks_only() {
        let semaphore = Semaphore::new(2);

        let first = semaphore.try_acquire().expect("first permit");
        let second = semaphore.try_acquire().expect("second permit");

        assert!(semaphore.try_acquire().is_err());

        drop(first);
        assert!(semaphore.try_acquire().is_ok());

        drop(second);
    }
}


#[cfg(test)]
mod bridge_inventory_tests {
    use super::*;

    #[test]
    fn inventory_success_reports_only_verified_operations() {
        let capabilities = afx_bridge::Capabilities {
            value: 42,
            platform_id: afx_bridge::ANDROID_PLATFORM_ID,
        };

        let (status, payload) = bridge_inventory_payload(Ok(capabilities));

        assert_eq!(status, StatusCode::OK);
        assert!(payload.connected);
        assert!(payload.client_authenticated);
        assert!(payload.ping);
        assert!(!payload.execution_enabled);

        let protocol = payload.protocol.expect("protocol expected");
        assert_eq!(protocol.magic, "AFX1");
        assert_eq!(protocol.version, 1);
        assert_eq!(protocol.platform, "android");
        assert_eq!(protocol.platform_id, "0x414E4452");

        let caps = payload.capabilities.expect("capabilities expected");
        assert_eq!(caps.value, 42);
        assert_eq!(caps.advertised_operations, &["PING", "CAPS"]);
    }

    #[test]
    fn inventory_failure_reports_no_verified_connection() {
        let (status, payload) = bridge_inventory_payload(Err(()));

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!payload.connected);
        assert!(!payload.client_authenticated);
        assert!(!payload.ping);
        assert!(payload.protocol.is_none());
        assert!(payload.capabilities.is_none());
        assert!(!payload.execution_enabled);
    }
}
