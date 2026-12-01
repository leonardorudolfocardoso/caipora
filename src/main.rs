use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Request, State},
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
    sync::Arc,
    task::{Context, Poll},
    time::Instant,
};
use tokio::{
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore},
};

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

/// Wraps the upstream response body together with the per-request resources
/// that must outlive `handle_mcp`: the connection guard (`_guard`) and the
/// admitted upstream slot (`_slot`). Fields drop in declaration order, so the
/// body drops first, the upstream connection task is aborted next, and the
/// upstream slot is released last — whether the response finished normally
/// or the client disconnected mid-stream.
struct UpstreamBody<B> {
    inner: B,
    _guard: ConnGuard,
    _slot: UpstreamSlot,
}

impl<B> HttpBody for UpstreamBody<B>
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

/// Represents an admitted in-flight request slot on an upstream.
/// Dropping it releases the underlying concurrency permit, if bounded.
#[derive(Debug)]
struct UpstreamSlot {
    _permit: Option<OwnedSemaphorePermit>,
}

#[derive(Debug, PartialEq, Eq)]
struct ConcurrencyLimitReached;

#[derive(Clone)]
struct Upstream {
    name: &'static str,
    uri: &'static str,
    limit: Option<Arc<Semaphore>>,
}

impl Upstream {
    fn try_admit(&self) -> Result<UpstreamSlot, ConcurrencyLimitReached> {
        let permit = self
            .limit
            .as_ref()
            .map(|sem| {
                sem.clone()
                    .try_acquire_owned()
                    .map_err(|_| ConcurrencyLimitReached)
            })
            .transpose()?;
        Ok(UpstreamSlot { _permit: permit })
    }
}

fn parse_limit_value(var_name: &str, raw: &str) -> Result<usize, String> {
    let value: usize = raw
        .parse()
        .map_err(|e| format!("{var_name}={raw:?} is not a valid positive integer: {e}"))?;
    if value == 0 {
        return Err(format!("{var_name} must be at least 1, got 0"));
    }
    Ok(value)
}

fn parse_limit(var_name: &str) -> Option<Arc<Semaphore>> {
    match std::env::var(var_name) {
        Ok(raw) => {
            let permits = parse_limit_value(var_name, &raw)
                .unwrap_or_else(|msg| panic!("invalid concurrency limit: {msg}"));
            Some(Arc::new(Semaphore::new(permits)))
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            panic!("invalid concurrency limit: {var_name} is not valid UTF-8")
        }
    }
}

fn format_limit(limit: &Option<Arc<Semaphore>>) -> String {
    match limit {
        Some(sem) => sem.available_permits().to_string(),
        None => "unbounded".to_string(),
    }
}

fn upstreams() -> Vec<Upstream> {
    let wire_capture_limit = parse_limit("CAIPORA_LIMIT_WIRE_CAPTURE");
    let fast_limit = parse_limit("CAIPORA_LIMIT_FAST");
    let unstable_limit = parse_limit("CAIPORA_LIMIT_UNSTABLE");

    println!(
        "concurrency limits: wire-capture={}, fast={}, unstable={}",
        format_limit(&wire_capture_limit),
        format_limit(&fast_limit),
        format_limit(&unstable_limit),
    );

    vec![
        Upstream {
            name: "echo",
            uri: "http://127.0.0.1:8000/mcp",
            limit: wire_capture_limit,
        },
        Upstream {
            name: "add",
            uri: "http://127.0.0.1:8001/mcp",
            limit: fast_limit.clone(),
        },
        Upstream {
            name: "server_info",
            uri: "http://127.0.0.1:8001/mcp",
            limit: fast_limit,
        },
        Upstream {
            name: "sleep",
            uri: "http://127.0.0.1:8002/mcp",
            limit: unstable_limit,
        },
    ]
}

async fn handle_mcp(State(state): State<AppState>, req: Request) -> Result<Response, StatusCode> {
    let (parts, body) = req.into_parts();

    println!("received {} {}", parts.method, parts.uri);

    let mcp_name = parts
        .headers
        .get("mcp-name")
        .and_then(|value| value.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let upstream = state
        .upstreams
        .iter()
        .find(|upstream| upstream.name == mcp_name)
        .ok_or(StatusCode::BAD_REQUEST)?;

    let slot = upstream.try_admit().map_err(|_| {
        println!(
            "rejected {} ({}): concurrency limit reached",
            upstream.name, upstream.uri
        );
        StatusCode::SERVICE_UNAVAILABLE
    })?;

    let upstream_req = parts
        .headers
        .iter()
        .filter(|(name, _)| *name != HOST)
        .fold(
            axum::http::Request::builder()
                .method(parts.method.clone())
                .uri(upstream.uri),
            |builder, (name, value)| builder.header(name, value),
        )
        .body(body)
        .expect("upstream request is always well-formed");

    let uri: axum::http::Uri = upstream.uri.parse().expect("upstream URI is valid");
    let host = uri.host().expect("upstream URI has a host");
    let port = uri.port_u16().unwrap_or(80);

    let stream = TcpStream::connect((host, port)).await.map_err(|e| {
        println!("connect to {} failed: {e}", upstream.uri);
        StatusCode::BAD_GATEWAY
    })?;

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| {
            println!("handshake with {} failed: {e}", upstream.uri);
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
        println!("request to {} failed: {e}", upstream.uri);
        StatusCode::BAD_GATEWAY
    })?;

    let status = upstream_resp.status();
    let headers = upstream_resp.headers().clone();

    println!(
        "forwarded {} {} -> {} in {:?}",
        parts.method,
        upstream.uri,
        status,
        start.elapsed()
    );

    let response_body = UpstreamBody {
        inner: upstream_resp.into_body(),
        _guard: guard,
        _slot: slot,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_limit_value_accepts_positive_integers() {
        assert_eq!(parse_limit_value("CAIPORA_LIMIT_FAST", "1"), Ok(1));
        assert_eq!(parse_limit_value("CAIPORA_LIMIT_FAST", "128"), Ok(128));
    }

    #[test]
    fn parse_limit_value_rejects_zero_and_non_numeric() {
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "0").is_err());
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "-4").is_err());
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "16s").is_err());
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "").is_err());
    }

    #[test]
    fn unbounded_upstream_admits_without_limit() {
        let upstream = Upstream {
            name: "sleep",
            uri: "http://127.0.0.1:8002/mcp",
            limit: None,
        };
        let first = upstream.try_admit();
        let second = upstream.try_admit();
        assert!(first.is_ok());
        assert!(second.is_ok());
    }

    #[test]
    fn bounded_upstream_rejects_when_full_and_recovers_on_drop() {
        let shared = Some(Arc::new(Semaphore::new(1)));
        let add = Upstream {
            name: "add",
            uri: "http://127.0.0.1:8001/mcp",
            limit: shared.clone(),
        };
        let server_info = Upstream {
            name: "server_info",
            uri: "http://127.0.0.1:8001/mcp",
            limit: shared,
        };

        let slot = add.try_admit().unwrap();
        // Both tools target fast-server and share the same semaphore.
        assert_eq!(
            server_info.try_admit().unwrap_err(),
            ConcurrencyLimitReached
        );

        drop(slot);
        assert!(server_info.try_admit().is_ok());
    }
}
