use futures_util::StreamExt;
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::connect_async;

#[derive(Debug, Clone, Default)]
pub struct VitalsSnapshot {
    pub daemon_online: bool,
    pub cpu_load: f32,
    pub ram_gb: f32,
    pub total_ram_gb: f32,
    pub temperature: f32,
    pub resonance: f32,
    pub active_vmos: usize,
    pub cluster_nodes: usize,
}

#[derive(Debug, Clone)]
pub enum DaemonEvent {
    Vitals(VitalsSnapshot),
    StreamChunk(String),
    LogLine { tag: String, message: String },
    DispatchResult { ok: bool, message: String },
}

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub api_url: String,
    pub token: String,
}

impl DaemonConfig {
    pub fn discover(api_url_override: Option<String>) -> Self {
        let api_url = api_url_override
            .or_else(|| std::env::var("NEXUS_API_URL").ok())
            .unwrap_or_else(|| "http://127.0.0.1:3000".to_string())
            .trim_end_matches('/')
            .to_string();

        let token = std::fs::read_to_string(".nexus_ui_token")
            .ok()
            .or_else(|| std::env::var("NEXUS_UI_TOKEN").ok())
            .unwrap_or_default()
            .trim()
            .to_string();

        Self { api_url, token }
    }

    pub fn ws_url(&self) -> String {
        let ws_base = if let Some(rest) = self.api_url.strip_prefix("https://") {
            format!("wss://{}", rest)
        } else if let Some(rest) = self.api_url.strip_prefix("http://") {
            format!("ws://{}", rest)
        } else {
            format!("ws://{}", self.api_url)
        };
        format!("{}/ws/telemetry?token={}", ws_base, self.token)
    }
}

pub fn spawn_daemon_bridge(cfg: DaemonConfig, tx: UnboundedSender<DaemonEvent>) {
    let ws_cfg = cfg.clone();
    let ws_tx = tx.clone();
    tokio::spawn(async move {
        loop {
            let ws_url = ws_cfg.ws_url();
            match connect_async(&ws_url).await {
                Ok((mut stream, _)) => {
                    let _ = ws_tx.send(DaemonEvent::LogLine {
                        tag: "UPLINK".into(),
                        message: "Telemetry WebSocket connected.".into(),
                    });
                    while let Some(item) = stream.next().await {
                        match item {
                            Ok(tokio_tungstenite::tungstenite::Message::Text(text)) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                    handle_ws_json(&v, &ws_tx);
                                }
                            }
                            Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_) => break,
                            _ => {}
                        }
                    }
                }
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });

    tokio::spawn(async move {
        let client = Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_else(|_| Client::new());
        let mut snap = VitalsSnapshot::default();
        loop {
            let health_ok = client
                .get(format!("{}/health", cfg.api_url))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            snap.daemon_online = health_ok;

            if health_ok && !cfg.token.is_empty() {
                if let Ok(resp) = client
                    .get(format!("{}/api/vitals", cfg.api_url))
                    .header("Authorization", format!("Bearer {}", cfg.token))
                    .send()
                    .await
                {
                    if let Ok(v) = resp.json::<Value>().await {
                        snap.cpu_load = v["cpu_load"].as_f64().unwrap_or(snap.cpu_load as f64) as f32;
                        snap.ram_gb = v["ram_gb"].as_f64().unwrap_or(snap.ram_gb as f64) as f32;
                        snap.total_ram_gb =
                            v["total_ram_gb"].as_f64().unwrap_or(snap.total_ram_gb as f64) as f32;
                        snap.temperature =
                            v["temperature"].as_f64().unwrap_or(snap.temperature as f64) as f32;
                    }
                }
                if let Ok(resp) = client
                    .get(format!("{}/api/cluster/nodes", cfg.api_url))
                    .header("Authorization", format!("Bearer {}", cfg.token))
                    .send()
                    .await
                {
                    if let Ok(v) = resp.json::<Value>().await {
                        snap.cluster_nodes =
                            v["nodes"].as_array().map(|a| a.len()).unwrap_or(snap.cluster_nodes);
                    }
                }
            }

            if tx.send(DaemonEvent::Vitals(snap.clone())).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}

fn handle_ws_json(v: &Value, tx: &UnboundedSender<DaemonEvent>) {
    let msg_type = v["type"].as_str().unwrap_or("");
    match msg_type {
        "VITALS" => {
            let snap = VitalsSnapshot {
                daemon_online: true,
                cpu_load: v["cpu_load"].as_f64().unwrap_or(0.0) as f32,
                ram_gb: v["ram_gb"].as_f64().unwrap_or(0.0) as f32,
                total_ram_gb: v["total_ram_gb"].as_f64().unwrap_or(0.0) as f32,
                temperature: v["temperature"].as_f64().unwrap_or(0.0) as f32,
                resonance: v["resonance"].as_f64().unwrap_or(0.0) as f32,
                active_vmos: v["active_vmos"].as_u64().unwrap_or(0) as usize,
                cluster_nodes: 0,
            };
            let _ = tx.send(DaemonEvent::Vitals(snap));
        }
        "NEURAL_STREAM" => {
            if let Some(chunk) = v["payload"].as_str() {
                let _ = tx.send(DaemonEvent::StreamChunk(chunk.to_string()));
            }
        }
        "NEURAL_THOUGHT" => {
            if let Some(msg) = v["payload"].as_str() {
                let _ = tx.send(DaemonEvent::LogLine {
                    tag: "THOUGHT".into(),
                    message: msg.to_string(),
                });
            }
        }
        "TASK_STATUS" => {
            if let Some(msg) = v["payload"].as_str() {
                let _ = tx.send(DaemonEvent::LogLine {
                    tag: "SYS".into(),
                    message: msg.to_string(),
                });
            }
        }
        "LOG_EVENT" => {
            if let Some(msg) = v["payload"].as_str() {
                let _ = tx.send(DaemonEvent::LogLine {
                    tag: "EVENT".into(),
                    message: msg.to_string(),
                });
            }
        }
        _ => {}
    }
}

pub fn dispatch_directive(cfg: DaemonConfig, directive: String, tx: UnboundedSender<DaemonEvent>) {
    tokio::spawn(async move {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| Client::new());
        let res = client
            .post(format!("{}/api/task", cfg.api_url))
            .header("Authorization", format!("Bearer {}", cfg.token))
            .json(&serde_json::json!({ "directive": directive }))
            .send()
            .await;

        let event = match res {
            Ok(resp) if resp.status().is_success() => DaemonEvent::DispatchResult {
                ok: true,
                message: "Directive queued to Executive Cortex.".into(),
            },
            Ok(resp) => DaemonEvent::DispatchResult {
                ok: false,
                message: format!("Daemon rejected task ({}).", resp.status()),
            },
            Err(e) => DaemonEvent::DispatchResult {
                ok: false,
                message: format!("Daemon unreachable: {}", e),
            },
        };
        let _ = tx.send(event);
    });
}

pub fn dispatch_self_audit(cfg: DaemonConfig, tx: UnboundedSender<DaemonEvent>) {
    tokio::spawn(async move {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        let res = client
            .post(format!("{}/api/self-audit", cfg.api_url))
            .header("Authorization", format!("Bearer {}", cfg.token))
            .json(&serde_json::json!({ "write_report": true }))
            .send()
            .await;

        match res {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(v) = resp.json::<Value>().await {
                    let ep = &v["episode_stats"];
                    let msg = format!(
                        "episodes={} completed={} stalled={} vetoed={} stubs={} report={}",
                        ep["total"].as_u64().unwrap_or(0),
                        ep["completed"].as_u64().unwrap_or(0),
                        ep["stalled"].as_u64().unwrap_or(0),
                        ep["vetoed"].as_u64().unwrap_or(0),
                        v["semantic_defects"].as_array().map(|a| a.len()).unwrap_or(0),
                        v["report_path"].as_str().unwrap_or("none")
                    );
                    let _ = tx.send(DaemonEvent::LogLine {
                        tag: "AUDIT".into(),
                        message: msg,
                    });
                    if let Some(clusters) = v["failure_clusters"].as_object() {
                        let summary: Vec<String> = clusters
                            .iter()
                            .map(|(k, val)| format!("{}={}", k, val))
                            .collect();
                        if !summary.is_empty() {
                            let _ = tx.send(DaemonEvent::LogLine {
                                tag: "AUDIT".into(),
                                message: format!("clusters: {}", summary.join(" ")),
                            });
                        }
                    }
                    let _ = tx.send(DaemonEvent::DispatchResult {
                        ok: true,
                        message: "Self-audit completed.".into(),
                    });
                } else {
                    let _ = tx.send(DaemonEvent::DispatchResult {
                        ok: false,
                        message: "Invalid self-audit JSON response.".into(),
                    });
                }
            }
            Ok(resp) => {
                let _ = tx.send(DaemonEvent::DispatchResult {
                    ok: false,
                    message: format!("Self-audit rejected ({}).", resp.status()),
                });
            }
            Err(e) => {
                let _ = tx.send(DaemonEvent::DispatchResult {
                    ok: false,
                    message: format!("Daemon unreachable: {}", e),
                });
            }
        }
    });
}

pub fn dispatch_adopt_examine(
    cfg: DaemonConfig,
    repo: String,
    focus: String,
    tx: UnboundedSender<DaemonEvent>,
) {
    tokio::spawn(async move {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| Client::new());
        let res = client
            .post(format!("{}/api/adopt/examine", cfg.api_url))
            .header("Authorization", format!("Bearer {}", cfg.token))
            .json(&serde_json::json!({
                "repo": repo,
                "focus": focus,
                "write_report": true,
                "dispatch": false
            }))
            .send()
            .await;

        match res {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(v) = resp.json::<Value>().await {
                    let msg = format!(
                        "repo={} files={} rs={} py={} symbols={} report={}",
                        v["repo_name"].as_str().unwrap_or("?"),
                        v["files_scanned"].as_u64().unwrap_or(0),
                        v["rust_files"].as_u64().unwrap_or(0),
                        v["python_files"].as_u64().unwrap_or(0),
                        v["top_symbols"].as_array().map(|a| a.len()).unwrap_or(0),
                        v["report_path"].as_str().unwrap_or("none")
                    );
                    let _ = tx.send(DaemonEvent::LogLine {
                        tag: "ADOPT".into(),
                        message: msg,
                    });
                    if let Some(dir) = v["recommended_directive"].as_str() {
                        let _ = tx.send(DaemonEvent::LogLine {
                            tag: "ADOPT".into(),
                            message: format!("directive: {}", dir),
                        });
                    }
                    let _ = tx.send(DaemonEvent::DispatchResult {
                        ok: true,
                        message: "External repo analysis ready.".into(),
                    });
                } else {
                    let _ = tx.send(DaemonEvent::DispatchResult {
                        ok: false,
                        message: "Invalid adopt JSON response.".into(),
                    });
                }
            }
            Ok(resp) => {
                let err_txt = resp.text().await.unwrap_or_default();
                let _ = tx.send(DaemonEvent::DispatchResult {
                    ok: false,
                    message: format!("Adopt failed: {}", err_txt),
                });
            }
            Err(e) => {
                let _ = tx.send(DaemonEvent::DispatchResult {
                    ok: false,
                    message: format!("Daemon unreachable: {}", e),
                });
            }
        }
    });
}
