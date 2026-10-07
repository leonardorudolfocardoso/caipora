use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    http::{
        StatusCode,
        header::{HOST, TRANSFER_ENCODING},
    },
    response::Response,
    routing::post,
    serve::ListenerExt,
};
use http_body::{Body as HttpBody, Frame};
use hyper_util::rt::TokioIo;
use std::{
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
};
use tokio::net::TcpStream;

/// Aborts the background task actually driving the upstream connection when
/// dropped - whether that's because the exchange finished normally, or
/// because the original client disconnected and nobody needs this anymore.
/// `.abort()` on an already-finished task is a harmless no-op either way.
struct ConnGuard(tokio::task::JoinHandle<()>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Wraps the upstream response body together with the guard that keeps its
/// connection alive, so the connection is torn down exactly when nothing is
/// polling this body anymore - whether that's normal completion or the
/// original client disconnecting mid-stream.
struct CancelOnDrop<B> {
    inner: B,
    _guard: ConnGuard,
}

impl<B> HttpBody for CancelOnDrop<B>
where
    B: HttpBody<Data = Bytes> + Unpin,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_frame(cx)
    }
}

/// Explicit routing table, keyed by tool name. `echo` exists on both
/// wire-capture-server and fast-server; wire-capture-server wins the
/// collision, which makes fast-server's own `echo` unreachable through
/// the gateway (reachable only by calling fast-server directly).
fn upstream_for(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "echo" => Some("http://127.0.0.1:8000/mcp"),
        "add" | "server_info" => Some("http://127.0.0.1:8001/mcp"),
        "sleep" => Some("http://127.0.0.1:8002/mcp"),
        _ => None,
    }
}

async fn handle_mcp(req: Request) -> Result<Response, StatusCode> {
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

    let uri: axum::http::Uri = upstream_uri.parse().expect("upstream URI is valid");
    let host = uri.host().expect("upstream URI has a host");
    let port = uri.port_u16().unwrap_or(80);

    let stream = TcpStream::connect((host, port)).await.map_err(|e| {
        println!("connect to {upstream_uri} failed: {e}");
        StatusCode::BAD_GATEWAY
    })?;

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| {
            println!("handshake with {upstream_uri} failed: {e}");
            StatusCode::BAD_GATEWAY
        })?;

    // Lives as a local for now, covering disconnect while we wait below for
    // the response; moved into the response body further down, covering
    // disconnect during response streaming instead.
    let guard = ConnGuard(tokio::spawn(async move {
        let _ = conn.await;
    }));

    let start = Instant::now();
    let upstream_resp = sender.send_request(upstream_req).await.map_err(|e| {
        println!("request to {upstream_uri} failed: {e}");
        StatusCode::BAD_GATEWAY
    })?;

    let status = upstream_resp.status();
    let headers = upstream_resp.headers().clone();

    println!(
        "forwarded {} {} -> {} in {:?}",
        parts.method,
        upstream_uri,
        status,
        start.elapsed()
    );

    let response_body = CancelOnDrop {
        inner: upstream_resp.into_body(),
        _guard: guard,
    };

    let response = headers
        .iter()
        .filter(|(name, _)| *name != TRANSFER_ENCODING)
        .fold(
            Response::builder().status(status),
            |builder, (name, value)| builder.header(name, value),
        )
        .body(Body::new(response_body))
        .expect("upstream response is always well-formed");
    Ok(response)
}

#[tokio::main]
async fn main() {
    let app = Router::new().route("/mcp", post(handle_mcp));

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
