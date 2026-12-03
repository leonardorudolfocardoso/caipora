use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    response::Response,
    routing::post,
    serve::ListenerExt,
};
use caipora::upstream::{AdmissionGate, LimitParseError, Upstream, UpstreamError, UpstreamUri};
use std::{process::ExitCode, sync::Arc, time::Instant};

#[derive(Clone)]
struct Route {
    name: &'static str,
    upstream: Upstream,
}

#[derive(Clone)]
struct AppState {
    routes: Arc<[Route]>,
}

fn build_routes() -> Result<Vec<Route>, LimitParseError> {
    let wire_capture_gate = AdmissionGate::from_env("CAIPORA_LIMIT_WIRE_CAPTURE")?;
    let fast_gate = AdmissionGate::from_env("CAIPORA_LIMIT_FAST")?;
    let unstable_gate = AdmissionGate::from_env("CAIPORA_LIMIT_UNSTABLE")?;

    println!(
        "concurrency limits: wire-capture={wire_capture_gate}, fast={fast_gate}, unstable={unstable_gate}"
    );

    let wire_capture = Upstream::new(
        UpstreamUri::parse("http://127.0.0.1:8000/mcp")
            .expect("hardcoded wire-capture upstream URI is valid"),
        wire_capture_gate,
    );
    let fast = Upstream::new(
        UpstreamUri::parse("http://127.0.0.1:8001/mcp")
            .expect("hardcoded fast upstream URI is valid"),
        fast_gate,
    );
    let unstable = Upstream::new(
        UpstreamUri::parse("http://127.0.0.1:8002/mcp")
            .expect("hardcoded unstable upstream URI is valid"),
        unstable_gate,
    );

    Ok(vec![
        Route {
            name: "echo",
            upstream: wire_capture,
        },
        Route {
            name: "add",
            upstream: fast.clone(),
        },
        Route {
            name: "server_info",
            upstream: fast,
        },
        Route {
            name: "sleep",
            upstream: unstable,
        },
    ])
}

async fn handle_mcp(State(state): State<AppState>, req: Request) -> Result<Response, StatusCode> {
    let method = req.method().clone();
    println!("received {method} {}", req.uri());

    let mcp_name = req
        .headers()
        .get("mcp-name")
        .and_then(|value| value.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let route = state
        .routes
        .iter()
        .find(|route| route.name == mcp_name)
        .ok_or(StatusCode::BAD_REQUEST)?;

    let start = Instant::now();
    let response = route.upstream.forward(req).await.map_err(|err| {
        println!(
            "upstream {} ({}) failed: {err}",
            route.name,
            route.upstream.uri()
        );
        match err {
            UpstreamError::LimitReached => StatusCode::SERVICE_UNAVAILABLE,
            UpstreamError::Connect(_) | UpstreamError::Handshake(_) | UpstreamError::Request(_) => {
                StatusCode::BAD_GATEWAY
            }
        }
    })?;

    println!(
        "forwarded {} {} -> {} in {:?}",
        method,
        route.upstream.uri(),
        response.status(),
        start.elapsed()
    );

    Ok(response)
}

#[tokio::main]
async fn main() -> ExitCode {
    let routes = match build_routes() {
        Ok(routes) => routes,
        Err(err) => {
            eprintln!("invalid concurrency limit: {err}");
            return ExitCode::FAILURE;
        }
    };

    let state = AppState {
        routes: routes.into(),
    };
    let app = Router::new()
        .route("/mcp", post(handle_mcp))
        .with_state(state);

    let listener = match tokio::net::TcpListener::bind("127.0.0.1:8080").await {
        Ok(listener) => listener.tap_io(|stream| {
            if let Err(e) = stream.set_nodelay(true) {
                println!("set_nodelay on client connection failed: {e}");
            }
        }),
        Err(err) => {
            eprintln!("failed to bind 127.0.0.1:8080: {err}");
            return ExitCode::FAILURE;
        }
    };

    println!("Caipora gateway listening on http://127.0.0.1:8080/mcp");
    if let Err(err) = axum::serve(listener, app).await {
        eprintln!("server error: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
