use axum::{routing::get, Router};
fn resolve_bind() -> String {
    std::env::var("NEXUS_HEALTH_BIND")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1:7000".to_string())
}

#[tokio::main]
async fn main() {
    let app = Router::new().route("/health", get(health_check));
    let addr = resolve_bind();
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("Failed to bind health_api listener");
    println!("Listening on {}", addr);
    axum::serve(listener, app).await.expect("health_api server failed");
}

async fn health_check() -> &'static str {
    "{\"status\": \"ok\"}"
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::util::ServiceExt;

    #[tokio::test]
    async fn test_health_endpoint() {
        let app = Router::new().route("/health", get(health_check));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .expect("Failed to initialize health_api bind address"),
            )
            .await
            .expect("Failed to initialize health_api bind address");
        assert_eq!(response.status(), axum::http::StatusCode::OK);
    }
}
