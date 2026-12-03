use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    response::Response,
    routing::post,
    serve::ListenerExt,
};
use caipora::{
    router::RouteTable,
    upstream::{AdmissionGate, LimitParseError, Upstream, UpstreamError, UpstreamUri},
};
use std::{process::ExitCode, time::Instant};

fn build_routes() -> Result<RouteTable, LimitParseError> {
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

    Ok(RouteTable::from_routes([
        ("echo", wire_capture),
        ("add", fast.clone()),
        ("server_info", fast),
        ("sleep", unstable),
    ])
    .expect("hardcoded route names are unique"))
}

async fn handle_mcp(
    State(routes): State<RouteTable>,
    req: Request,
) -> Result<Response, StatusCode> {
    let method = req.method().clone();
    println!("received {method} {}", req.uri());

    let mcp_header = req
        .headers()
        .get("mcp-name")
        .cloned()
        .ok_or(StatusCode::BAD_REQUEST)?;
    let mcp_name = mcp_header.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
    let upstream = routes.resolve(mcp_name).ok_or(StatusCode::BAD_REQUEST)?;

    let start = Instant::now();
    let response = upstream.forward(req).await.map_err(|err| {
        println!("upstream {mcp_name} ({}) failed: {err}", upstream.uri());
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
        upstream.uri(),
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

    let app = Router::new()
        .route("/mcp", post(handle_mcp))
        .with_state(routes);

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
