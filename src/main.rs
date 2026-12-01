use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    response::Response,
    routing::post,
    serve::ListenerExt,
};
use caipora::upstream::{Upstream, UpstreamError, upstreams};
use std::{sync::Arc, time::Instant};

async fn handle_mcp(State(state): State<AppState>, req: Request) -> Result<Response, StatusCode> {
    let method = req.method().clone();
    println!("received {method} {}", req.uri());

    let mcp_name = req
        .headers()
        .get("mcp-name")
        .and_then(|value| value.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let upstream = state
        .upstreams
        .iter()
        .find(|upstream| upstream.name() == mcp_name)
        .ok_or(StatusCode::BAD_REQUEST)?;

    let start = Instant::now();
    let response = upstream.forward(req).await.map_err(|err| match err {
        UpstreamError::LimitReached => {
            println!(
                "rejected {} ({}): concurrency limit reached",
                upstream.name(),
                upstream.uri()
            );
            StatusCode::SERVICE_UNAVAILABLE
        }
        UpstreamError::Connect(e) => {
            println!("connect to {} failed: {e}", upstream.uri());
            StatusCode::BAD_GATEWAY
        }
        UpstreamError::Handshake(e) => {
            println!("handshake with {} failed: {e}", upstream.uri());
            StatusCode::BAD_GATEWAY
        }
        UpstreamError::Request(e) => {
            println!("request to {} failed: {e}", upstream.uri());
            StatusCode::BAD_GATEWAY
        }
    })?;

    println!(
        "forwarded {} {} -> {} in {:?}",
        method,
        upstream.uri(),
        response.status(),
        start.elapsed()
    );

    Ok(response)
}

#[derive(Clone)]
struct AppState {
    upstreams: Arc<[Upstream]>,
}

#[tokio::main]
async fn main() {
    let state = AppState {
        upstreams: upstreams().into(),
    };
    let app = Router::new()
        .route("/mcp", post(handle_mcp))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080")
        .await
        .expect("failed to bind 127.0.0.1:8080")
        .tap_io(|stream| {
            if let Err(e) = stream.set_nodelay(true) {
                println!("set_nodelay on client connection failed: {e}");
            }
        });

    println!("Caipora gateway listening on http://127.0.0.1:8080/mcp");
    axum::serve(listener, app).await.expect("server error");
}
