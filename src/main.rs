use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Request, State},
    http::{
        header::{HOST, TRANSFER_ENCODING},
        StatusCode,
    },
    response::Response,
    routing::post,
    Router,
};
use http_body_util::{BodyExt, Full};
use hyper_util::{
    client::legacy::{connect::HttpConnector, Client},
    rt::TokioExecutor,
};
use std::time::Instant;

const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
const UPSTREAM_URI: &str = "http://127.0.0.1:8000/mcp";

type UpstreamClient = Client<HttpConnector, Full<Bytes>>;

async fn handle_mcp(
    State(client): State<UpstreamClient>,
    req: Request,
) -> Result<Response, StatusCode> {
    let (parts, body) = req.into_parts();
    let body_bytes = to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;

    println!(
        "received {} bytes for {} {}",
        body_bytes.len(),
        parts.method,
        parts.uri
    );

    let upstream_req = parts
        .headers
        .iter()
        .filter(|(name, _)| *name != HOST)
        .fold(
            axum::http::Request::builder()
                .method(parts.method.clone())
                .uri(UPSTREAM_URI),
            |builder, (name, value)| builder.header(name, value),
        )
        .body(Full::new(body_bytes))
        .expect("upstream request is always well-formed");

    let start = Instant::now();
    let upstream_resp = client
        .request(upstream_req)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;

    let status = upstream_resp.status();
    let headers = upstream_resp.headers().clone();

    let response_bytes = upstream_resp
        .into_body()
        .collect()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?
        .to_bytes();

    println!(
        "forwarded {} {} -> {} ({} bytes) in {:?}",
        parts.method,
        UPSTREAM_URI,
        status,
        response_bytes.len(),
        start.elapsed()
    );

    let response = headers
        .iter()
        .filter(|(name, _)| *name != TRANSFER_ENCODING)
        .fold(Response::builder().status(status), |builder, (name, value)| {
            builder.header(name, value)
        })
        .body(Body::from(response_bytes))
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
