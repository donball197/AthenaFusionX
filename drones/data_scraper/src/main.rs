use axum::{
    extract::{Json, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

const CHUNK_CHARS: usize = 8_000;
const CHUNK_OVERLAP: usize = 500;

const EXTRACTION_SYSTEM_PROMPT: &str =
    "You are a strict data extraction tool. Return only the requested data in a clean format.";

#[derive(Deserialize)]
pub struct ScrapeRequest {
    pub url: String,
}

#[derive(Deserialize)]
pub struct ExtractRequest {
    pub url: String,
    pub prompt: String,
}

#[derive(Serialize)]
pub struct ScrapeResponse {
    pub content: String,
}

#[derive(Serialize)]
pub struct ErrorResponse {
    pub error: String,
}

fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(ErrorResponse { error: message.into() })).into_response()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

fn authorize(headers: &HeaderMap, expected: Option<&str>) -> bool {
    let Some(token) = expected.filter(|t| !t.is_empty()) else {
        return true;
    };
    let Some(raw) = headers.get(header::AUTHORIZATION) else {
        return false;
    };
    let Ok(s) = raw.to_str() else {
        return false;
    };
    match s.strip_prefix("Bearer ") {
        Some(t) => ct_eq(t.trim().as_bytes(), token.as_bytes()),
        None => false,
    }
}

fn is_blocked_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || is_cgnat
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if s[0..5] == [0; 5] && s[5] == 0xffff {
                let a = (s[6] >> 8) as u8;
                let b = s[6] as u8;
                let c = (s[7] >> 8) as u8;
                let d = s[7] as u8;
                return is_blocked_v4(Ipv4Addr::new(a, b, c, d));
            }
            let is_ula = (s[0] & 0xfe00) == 0xfc00;
            let is_ll = (s[0] & 0xffc0) == 0xfe80;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ula
                || is_ll
        }
    }
}

fn validate_public_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim())
        .map_err(|e| format!("Invalid URL: {}", e))?;
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("Only http and https URLs are allowed".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL credentials are not allowed".into());
    }
    let Some(host_raw) = url.host_str() else {
        return Err("URL must include a host".into());
    };
    let host = host_raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return Err("Local and internal hosts are blocked".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Private or loopback IP blocked".into());
        }
    }
    Ok(url)
}

async fn fetch_public_url(
    raw: &str,
) -> Result<String, (StatusCode, String)> {
    let url = validate_public_url(raw)
        .map_err(|msg| (StatusCode::FORBIDDEN, msg))?;
    if let (Some(host), Some(port)) = (
        url.host_str(),
        url.port_or_known_default(),
    ) {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<IpAddr>().is_err() {
            if let Ok(addrs) = tokio::net::lookup_host((bare, port)).await {
                for addr in addrs {
                    if is_blocked_ip(addr.ip()) {
                        return Err((
                            StatusCode::FORBIDDEN,
                            "Resolved IP is private or loopback".into(),
                        ));
                    }
                }
            }
        }
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("HTTP client init failed: {}", e),
            )
        })?;
    let resp = client.get(url).send().await.map_err(|e| {
        (StatusCode::BAD_GATEWAY, format!("Failed to fetch URL: {}", e))
    })?;
    if resp.status().is_redirection() {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Redirects are disabled for scraped URLs".into(),
        ));
    }
    let ok_resp = resp.error_for_status().map_err(|e| {
        (StatusCode::BAD_GATEWAY, format!("Failed to fetch URL: {}", e))
    })?;
    ok_resp.text().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            format!("Failed to decode response body: {}", e),
        )
    })
}

fn is_loopback_bind(addr: &str) -> bool {
    if let Ok(sock) = addr.parse::<std::net::SocketAddr>() {
        return sock.ip().is_loopback();
    }
    addr.to_ascii_lowercase().starts_with("localhost:")
}

async fn scrape(
    State(auth_token): State<Option<String>>,
    headers: HeaderMap,
    Json(payload): Json<ScrapeRequest>,
) -> impl IntoResponse {
    if !authorize(&headers, auth_token.as_deref()) {
        return error_response(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    match fetch_public_url(&payload.url).await {
        Ok(content) => Json(ScrapeResponse { content }).into_response(),
        Err((s, m)) => error_response(s, m),
    }
}

fn chunk_text(text: &str) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }

    let chars: Vec<char> = text.chars().collect();

    if chars.len() <= CHUNK_CHARS {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;

    while start < chars.len() {
        let end = (start + CHUNK_CHARS).min(chars.len());

        let chunk: String = chars[start..end].iter().collect();
        chunks.push(chunk);

        if end == chars.len() {
            break;
        }

        let next_start = end.saturating_sub(CHUNK_OVERLAP);

        if next_start <= start {
            break;
        }

        start = next_start;
    }

    chunks
}

async fn extract(
    State(auth_token): State<Option<String>>,
    headers: HeaderMap,
    Json(payload): Json<ExtractRequest>,
) -> impl IntoResponse {
    if !authorize(&headers, auth_token.as_deref()) {
        return error_response(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let html = match fetch_public_url(&payload.url).await {
        Ok(text) => text,
        Err((s, m)) => return error_response(s, m),
    };

    let model = match std::env::var("NEXUS_LIGHT_MODEL") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "NEXUS_LIGHT_MODEL is not configured",
            );
        }
    };

    let resolved = nexus_model_hub::routing::resolve_provider(&model);
    if resolved.api_key.trim().is_empty()
        && resolved.provider_name != "nexus"
    {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "API key not configured for provider '{}'",
                resolved.provider_name
            ),
        );
    }
    let llm_client = reqwest::Client::new();

    let chunks = chunk_text(&html);
    let total_chunks = chunks.len();

    println!(
        ">> [EXTRACT] source={} chars={} chunks={} chunk_limit={} overlap={}",
        payload.url,
        html.chars().count(),
        total_chunks,
        CHUNK_CHARS,
        CHUNK_OVERLAP
    );

    let mut results = Vec::with_capacity(total_chunks);

    for (index, chunk) in chunks.iter().enumerate() {
        let chunk_number = index + 1;

        println!(
            ">> [EXTRACT] Processing chunk {}/{} ({} chars)",
            chunk_number,
            total_chunks,
            chunk.chars().count()
        );

        let user_prompt = format!(
            "Extract data from this HTML based on the following prompt:\n\
             {}\n\n\
             Document chunk {}/{}.\n\
             HTML:\n{}",
            payload.prompt, chunk_number, total_chunks, chunk
        );

        let content = match nexus_model_hub::universal_provider::UniversalProvider::generate(
            &llm_client,
            &resolved.api_key,
            &model,
            Some(EXTRACTION_SYSTEM_PROMPT),
            &user_prompt,
            0.1,
            1024,
        )
        .await
        {
            Ok(res) if !res.trim().is_empty() => res.trim().to_string(),

            Ok(_) => {
                return error_response(
                    StatusCode::BAD_GATEWAY,
                    format!(
                        "LLM extraction returned empty content for chunk {}/{}",
                        chunk_number, total_chunks
                    ),
                );
            }

            Err(e) => {
                return error_response(
                    StatusCode::BAD_GATEWAY,
                    format!(
                        "LLM extraction failed on chunk {}/{}: {}",
                        chunk_number, total_chunks, e
                    ),
                );
            }
        };

        results.push(format!(
            "=== EXTRACTION CHUNK {}/{} ===\n{}",
            chunk_number, total_chunks, content
        ));
    }

    // Normalize chunk-level extraction results before aggregation.
    //
    // A chunk may contain useful partial fields plus NO_RELEVANT_DATA
    // placeholders when the target crosses a chunk boundary.  Those
    // placeholders must not leak into the final response.
    //
    // IMPORTANT:
    // - This changes aggregation only.
    // - Chunking, overlap, prompts, fetching, and inference are untouched.
    // - Real extracted values are preserved.
    let mut normalized_results = Vec::with_capacity(results.len());

    for result in results {
        let normalized = result
            .lines()
            .filter(|line| {
                let trimmed = line.trim();

                if trimmed.is_empty() {
                    return false;
                }

                let upper = trimmed.to_ascii_uppercase();

                // Remove complete no-data markers.
                if upper == "NO_RELEVANT_DATA"
                    || upper == "- NO_RELEVANT_DATA"
                    || upper == "NO RELEVANT DATA"
                    || upper == "- NO RELEVANT DATA"
                {
                    return false;
                }

                // Remove field-level placeholders such as:
                // Value: NO_RELEVANT_DATA
                // Deployment: NO_RELEVANT_DATA
                // Link: NO_RELEVANT_DATA
                if upper.ends_with(": NO_RELEVANT_DATA")
                    || upper.ends_with(": NO RELEVANT DATA")
                    || upper.ends_with(": - NO_RELEVANT_DATA")
                    || upper.ends_with(": - NO RELEVANT DATA")
                {
                    return false;
                }

                true
            })
            .collect::<Vec<_>>()
            .join("\n");

        let normalized = normalized.trim();

        if !normalized.is_empty() {
            normalized_results.push(normalized.to_string());
        }
    }

    // Deduplicate identical normalized chunk responses while preserving order.
    let mut unique_results = Vec::with_capacity(normalized_results.len());

    for result in normalized_results {
        if !unique_results.contains(&result) {
            unique_results.push(result);
        }
    }

    let combined = if unique_results.is_empty() {
        "No matching data found in the supplied document.".to_string()
    } else {
        unique_results.join("\n\n")
    };

    println!(
        ">> [EXTRACT] Completed successfully: {}/{} chunks; {} useful results",
        total_chunks,
        total_chunks,
        unique_results.len()
    );

    Json(ScrapeResponse { content: combined }).into_response()
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let bind_addr = std::env::var("NEXUS_SCRAPER_BIND")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1:5000".to_string());
    let auth_token = std::env::var("NEXUS_SCRAPER_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if !is_loopback_bind(&bind_addr) && auth_token.is_none() {
        eprintln!(
            "NEXUS_SCRAPER_AUTH_TOKEN required for non-loopback bind {}",
            bind_addr
        );
        std::process::exit(1);
    }

    let app = Router::new()
        .route("/scrape", post(scrape))
        .route("/extract", post(extract))
        .with_state(auth_token);

    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("Failed to bind scraper listener");

    println!(">> [DRONE] Smart Scraper ignited on {}", bind_addr);

    axum::serve(listener, app).await.expect("Smart Scraper failed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_ssrf_schemes_and_private_hosts() {
        assert!(validate_public_url("http://127.0.0.1:3000").is_err());
        assert!(validate_public_url("http://169.254.169.254/").is_err());
        assert!(validate_public_url("http://10.0.0.1/").is_err());
        assert!(validate_public_url("http://100.64.0.1/").is_err());
        assert!(validate_public_url("http://[::1]:5000/").is_err());
        assert!(validate_public_url("http://localhost:8080/").is_err());
        assert!(validate_public_url("file:///etc/passwd").is_err());
        assert!(validate_public_url("https://u:p@example.com").is_err());
        assert!(validate_public_url("https://example.com/ok").is_ok());
    }

    #[test]
    fn loopback_bind_and_bearer_auth_work() {
        assert!(is_loopback_bind("127.0.0.1:5000"));
        assert!(!is_loopback_bind("0.0.0.0:5000"));
        let mut hdrs = HeaderMap::new();
        assert!(authorize(&hdrs, None));
        assert!(!authorize(&hdrs, Some("tok")));
        hdrs.insert(
            header::AUTHORIZATION,
            "Bearer tok".parse().unwrap(),
        );
        assert!(authorize(&hdrs, Some("tok")));
        assert!(!authorize(&hdrs, Some("other")));
    }
}
