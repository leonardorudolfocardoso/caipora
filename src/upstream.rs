mod admission;

use admission::{AdmissionGate, AdmissionPermit};
use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::header::{HOST, TRANSFER_ENCODING},
    response::Response,
};
use http_body::{Body as HttpBody, Frame};
use hyper::Version;
use hyper_util::rt::TokioIo;
use std::{
    pin::Pin,
    task::{Context, Poll},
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

/// Wraps the upstream response body together with the per-request resources
/// that must outlive [`Upstream::forward`]: the connection guard (`_guard`)
/// and the admission permit (`_permit`). Fields drop in declaration order, so
/// the body drops first, the upstream connection task is aborted next, and the
/// concurrency permit is released last — whether the response finished
/// normally or the client disconnected mid-stream.
struct UpstreamBody<B> {
    inner: B,
    _guard: ConnGuard,
    _permit: AdmissionPermit,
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

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

#[derive(Debug)]
pub enum UpstreamError {
    LimitReached,
    Connect(std::io::Error),
    Handshake(hyper::Error),
    Request(hyper::Error),
}

#[derive(Clone, Debug)]
pub struct Upstream {
    name: &'static str,
    uri: &'static str,
    gate: AdmissionGate,
}

impl Upstream {
    pub fn name(&self) -> &str {
        self.name
    }

    pub fn uri(&self) -> &str {
        self.uri
    }

    /// Admits and forwards an HTTP request to this upstream over a dedicated
    /// HTTP/1 connection, tying both the upstream connection and the
    /// concurrency permit to the returned response body's lifetime.
    ///
    /// # Errors
    ///
    /// Returns [`UpstreamError::LimitReached`] if the upstream's concurrency
    /// limit is full, or a transport variant if connecting, handshaking, or
    /// sending the request fails.
    pub async fn forward(&self, req: Request) -> Result<Response, UpstreamError> {
        let permit = self
            .gate
            .try_admit()
            .map_err(|_| UpstreamError::LimitReached)?;

        let uri: axum::http::Uri = self.uri.parse().expect("upstream URI is valid");
        let host = uri.host().expect("upstream URI has a host");
        let port = uri.port_u16().unwrap_or(80);

        let (mut parts, body) = req.into_parts();
        parts.uri = uri.clone();
        parts.version = Version::HTTP_11;
        parts.headers.remove(HOST);
        parts.extensions.clear();

        let upstream_req = Request::from_parts(parts, body);

        let stream = TcpStream::connect((host, port))
            .await
            .map_err(UpstreamError::Connect)?;

        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(UpstreamError::Handshake)?;

        // Lives as a local for now, covering disconnect while we wait below for
        // the response; moved into the response body further down, covering
        // disconnect during response streaming instead.
        let guard = ConnGuard(tokio::spawn(async move {
            let _ = conn.await;
        }));

        let upstream_resp = sender
            .send_request(upstream_req)
            .await
            .map_err(UpstreamError::Request)?;

        let (mut parts, body) = upstream_resp.into_parts();
        parts.headers.remove(TRANSFER_ENCODING);
        let response_body = UpstreamBody {
            inner: body,
            _guard: guard,
            _permit: permit,
        };

        let response = Response::from_parts(parts, Body::new(response_body));

        Ok(response)
    }
}

pub fn upstreams() -> Vec<Upstream> {
    let wire_capture_gate = AdmissionGate::from_env("CAIPORA_LIMIT_WIRE_CAPTURE");
    let fast_gate = AdmissionGate::from_env("CAIPORA_LIMIT_FAST");
    let unstable_gate = AdmissionGate::from_env("CAIPORA_LIMIT_UNSTABLE");

    println!(
        "concurrency limits: wire-capture={wire_capture_gate}, fast={fast_gate}, unstable={unstable_gate}"
    );

    vec![
        Upstream {
            name: "echo",
            uri: "http://127.0.0.1:8000/mcp",
            gate: wire_capture_gate,
        },
        Upstream {
            name: "add",
            uri: "http://127.0.0.1:8001/mcp",
            gate: fast_gate.clone(),
        },
        Upstream {
            name: "server_info",
            uri: "http://127.0.0.1:8001/mcp",
            gate: fast_gate,
        },
        Upstream {
            name: "sleep",
            uri: "http://127.0.0.1:8002/mcp",
            gate: unstable_gate,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;

    #[tokio::test]
    async fn forward_rejects_when_shared_gate_is_full() {
        let shared = AdmissionGate::bounded(NonZeroUsize::MIN);
        let add = Upstream {
            name: "add",
            uri: "http://127.0.0.1:8001/mcp",
            gate: shared.clone(),
        };
        let server_info = Upstream {
            name: "server_info",
            uri: "http://127.0.0.1:8001/mcp",
            gate: shared,
        };

        assert_eq!(add.name(), "add");
        assert_eq!(add.uri(), "http://127.0.0.1:8001/mcp");

        let _permit = add.gate.try_admit().unwrap();
        // Both tools target fast-server and share the same gate; rejection
        // happens before any network connection is attempted.
        let err = server_info
            .forward(Request::new(Body::empty()))
            .await
            .unwrap_err();
        assert!(matches!(err, UpstreamError::LimitReached));
    }

    #[tokio::test]
    async fn dropping_upstream_body_releases_permit_and_aborts_conn_guard() {
        let gate = AdmissionGate::bounded(NonZeroUsize::MIN);
        let permit = gate.try_admit().unwrap();

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let guard = ConnGuard(tokio::spawn(async move {
            let _tx = tx;
            std::future::pending::<()>().await;
        }));

        let body = UpstreamBody {
            inner: Body::empty(),
            _guard: guard,
            _permit: permit,
        };

        assert!(gate.try_admit().is_err());

        drop(body);

        assert!(gate.try_admit().is_ok());
        assert!(rx.await.is_err());
    }

    #[tokio::test]
    async fn upstream_body_forwards_end_stream_and_size_hint() {
        let gate = AdmissionGate::Unbounded;

        let empty = UpstreamBody {
            inner: Body::empty(),
            _guard: ConnGuard(tokio::spawn(async {})),
            _permit: gate.try_admit().unwrap(),
        };
        assert!(empty.is_end_stream());
        assert_eq!(empty.size_hint().exact(), Some(0));

        let payload = UpstreamBody {
            inner: Body::from("hello"),
            _guard: ConnGuard(tokio::spawn(async {})),
            _permit: gate.try_admit().unwrap(),
        };
        assert!(!payload.is_end_stream());
        assert_eq!(payload.size_hint().exact(), Some(5));
    }
}
