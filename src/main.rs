use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{
        StatusCode,
        header::{HOST, TRANSFER_ENCODING},
    },
    response::Response,
    routing::post,
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use std::time::Instant;

type UpstreamClient = Client<HttpConnector, Body>;

/// Explicit routing table, keyed by tool name. `echo` exists on both
/// wire-capture-server and fast-server; wire-capture-server wins the
/// collision, which makes fast-server's own `echo` unreachable through
/// the gateway (reachable only by calling fast-server directly).
fn upstream_for(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "echo" => Some("http://127.0.0.1:8000/mcp"),
        "add" | "server_info" => Some("http://127.0.0.1:8001/mcp"),
        _ => None,
    }
}

async fn handle_mcp(
    State(client): State<UpstreamClient>,
    req: Request,
) -> Result<Response, StatusCode> {
    let (parts, body) = req.into_parts();

    println!("received {} {}", parts.method, parts.uri);

    let upstream_uri = parts
        .headers
        .get("mcp-name")
        .and_then(|value| value.to_str().ok())
        .and_then(upstream_for)
        .ok_or(StatusCode::BAD_REQUEST)?;

    let upstream_req = parts
        .headers
        .iter()
        .filter(|(name, _)| *name != HOST)
        .fold(
            axum::http::Request::builder()
                .method(parts.method.clone())
                .uri(upstream_uri),
            |builder, (name, value)| builder.header(name, value),
        )
        .body(body)
        .expect("upstream request is always well-formed");

    let start = Instant::now();
    let upstream_resp = client
        .request(upstream_req)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;

    let status = upstream_resp.status();
    let headers = upstream_resp.headers().clone();

    println!(
        "forwarded {} {} -> {} in {:?}",
        parts.method,
        upstream_uri,
        status,
        start.elapsed()
    );

    let response = headers
        .iter()
        .filter(|(name, _)| *name != TRANSFER_ENCODING)
        .fold(
            Response::builder().status(status),
            |builder, (name, value)| builder.header(name, value),
        )
        .body(Body::new(upstream_resp.into_body()))
        .expect("upstream response is always well-formed");
    Ok(response)
}

#[tokio::main]
async fn main() {
    let client: UpstreamClient = Client::builder(TokioExecutor::new()).build_http();
    let app = Router::new()
        .route("/mcp", post(handle_mcp))
        .with_state(client);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080")
        .await
        .expect("failed to bind 127.0.0.1:8080");

    println!("Caipora gateway listening on http://127.0.0.1:8080/mcp");
    axum::serve(listener, app).await.expect("server error");
}
