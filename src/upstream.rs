mod admission;

pub use admission::{AdmissionGate, LimitParseError};

use admission::AdmissionPermit;
use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{
        HeaderValue, Version,
        header::{HOST, InvalidHeaderValue, TRANSFER_ENCODING},
        uri::{InvalidUri, PathAndQuery, Scheme, Uri},
    },
    response::Response,
};
use http_body::{Body as HttpBody, Frame};
use hyper_util::rt::TokioIo;
use std::{
    error::Error,
    fmt,
    pin::Pin,
    str::FromStr,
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
pub enum UpstreamUriError {
    InvalidUri(InvalidUri),
    MissingScheme,
    UnsupportedScheme(String),
    MissingHost,
    InvalidHostHeader(InvalidHeaderValue),
}

impl fmt::Display for UpstreamUriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUri(err) => write!(f, "invalid upstream URI: {err}"),
            Self::MissingScheme => f.write_str("upstream URI is missing a scheme"),
            Self::UnsupportedScheme(scheme) => {
                write!(
                    f,
                    "unsupported upstream URI scheme {scheme:?}; expected \"http\""
                )
            }
            Self::MissingHost => f.write_str("upstream URI is missing a host"),
            Self::InvalidHostHeader(err) => write!(f, "invalid upstream Host header: {err}"),
        }
    }
}

impl Error for UpstreamUriError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidUri(err) => Some(err),
            Self::InvalidHostHeader(err) => Some(err),
            Self::MissingScheme | Self::UnsupportedScheme(_) | Self::MissingHost => None,
        }
    }
}

const DEFAULT_HTTP_PORT: u16 = 80;

/// Validated `http://` upstream endpoint parsed once at construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamUri {
    uri: Uri,
    origin_uri: Uri,
    host_header: HeaderValue,
    port: u16,
}

impl UpstreamUri {
    /// Parses and validates an `http://` upstream URI with a non-empty host.
    ///
    /// When the URI omits a port, [`Self::port`] defaults to `80` (the standard
    /// HTTP port) while [`Self::host_header`] preserves the bare host without
    /// `:80`. When no path is present, [`Self::origin_uri`] defaults to `/`.
    ///
    /// # Errors
    ///
    /// Returns [`UpstreamUriError`] if `raw` is not a valid URI, lacks a
    /// scheme, uses a scheme other than `http`, has no host, or cannot form a
    /// valid HTTP `Host` header.
    pub fn parse(raw: impl AsRef<str>) -> Result<Self, UpstreamUriError> {
        let uri: Uri = raw.as_ref().parse().map_err(UpstreamUriError::InvalidUri)?;
        match uri.scheme() {
            Some(scheme) if *scheme == Scheme::HTTP => {}
            Some(scheme) => {
                return Err(UpstreamUriError::UnsupportedScheme(scheme.to_string()));
            }
            None => return Err(UpstreamUriError::MissingScheme),
        }
        let host = uri.host().ok_or(UpstreamUriError::MissingHost)?;
        if host.is_empty() {
            return Err(UpstreamUriError::MissingHost);
        }
        let port = uri.port_u16().unwrap_or(DEFAULT_HTTP_PORT);
        let host_value = match uri.port_u16() {
            Some(explicit_port) => format!("{host}:{explicit_port}"),
            None => host.to_string(),
        };
        let host_header =
            HeaderValue::from_str(&host_value).map_err(UpstreamUriError::InvalidHostHeader)?;
        let origin_uri = Uri::from(
            uri.path_and_query()
                .cloned()
                .unwrap_or_else(|| PathAndQuery::from_static("/")),
        );
        Ok(Self {
            uri,
            origin_uri,
            host_header,
            port,
        })
    }

    pub fn host(&self) -> &str {
        self.uri
            .host()
            .expect("UpstreamUri guarantees a non-empty host")
    }

    /// Returns the upstream TCP port, defaulting to `80` when omitted from the URI.
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn as_http_uri(&self) -> &Uri {
        &self.uri
    }

    pub fn origin_uri(&self) -> &Uri {
        &self.origin_uri
    }

    pub fn host_header(&self) -> &HeaderValue {
        &self.host_header
    }
}

impl FromStr for UpstreamUri {
    type Err = UpstreamUriError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for UpstreamUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.uri.fmt(f)
    }
}

#[derive(Debug)]
pub enum UpstreamError {
    LimitReached,
    Connect(std::io::Error),
    Handshake(hyper::Error),
    Request(hyper::Error),
}

impl fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LimitReached => f.write_str("concurrency limit reached"),
            Self::Connect(err) => write!(f, "connect failed: {err}"),
            Self::Handshake(err) => write!(f, "HTTP/1 handshake failed: {err}"),
            Self::Request(err) => write!(f, "request failed: {err}"),
        }
    }
}

impl Error for UpstreamError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::LimitReached => None,
            Self::Connect(err) => Some(err),
            Self::Handshake(err) => Some(err),
            Self::Request(err) => Some(err),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Upstream {
    name: &'static str,
    uri: UpstreamUri,
    gate: AdmissionGate,
}

impl Upstream {
    pub fn name(&self) -> &str {
        self.name
    }

    pub fn uri(&self) -> &UpstreamUri {
        &self.uri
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

        let (mut parts, body) = req.into_parts();
        parts.uri = self.uri.origin_uri().clone();
        parts.version = Version::HTTP_11;
        parts.headers.insert(HOST, self.uri.host_header().clone());
        parts.extensions.clear();

        let upstream_req = Request::from_parts(parts, body);

        let stream = TcpStream::connect((self.uri.host(), self.uri.port()))
            .await
            .map_err(UpstreamError::Connect)?;

        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(UpstreamError::Handshake)?;

        // Lives as a local for now, covering disconnect while we wait below for
        // the response; moved into the response body further down, covering
        // disconnect during response streaming instead.
        let conn_uri = self.uri.clone();
        let guard = ConnGuard(tokio::spawn(async move {
            if let Err(err) = conn.await {
                eprintln!("upstream connection to {conn_uri} failed: {err}");
            }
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
    let wire_capture_gate = AdmissionGate::from_env("CAIPORA_LIMIT_WIRE_CAPTURE")
        .unwrap_or_else(|err| panic!("invalid concurrency limit: {err}"));
    let fast_gate = AdmissionGate::from_env("CAIPORA_LIMIT_FAST")
        .unwrap_or_else(|err| panic!("invalid concurrency limit: {err}"));
    let unstable_gate = AdmissionGate::from_env("CAIPORA_LIMIT_UNSTABLE")
        .unwrap_or_else(|err| panic!("invalid concurrency limit: {err}"));

    println!(
        "concurrency limits: wire-capture={wire_capture_gate}, fast={fast_gate}, unstable={unstable_gate}"
    );

    let fast_uri = UpstreamUri::parse("http://127.0.0.1:8001/mcp")
        .expect("hardcoded fast upstream URI is valid");

    vec![
        Upstream {
            name: "echo",
            uri: UpstreamUri::parse("http://127.0.0.1:8000/mcp")
                .expect("hardcoded wire-capture upstream URI is valid"),
            gate: wire_capture_gate,
        },
        Upstream {
            name: "add",
            uri: fast_uri.clone(),
            gate: fast_gate.clone(),
        },
        Upstream {
            name: "server_info",
            uri: fast_uri,
            gate: fast_gate,
        },
        Upstream {
            name: "sleep",
            uri: UpstreamUri::parse("http://127.0.0.1:8002/mcp")
                .expect("hardcoded unstable upstream URI is valid"),
            gate: unstable_gate,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::StatusCode, routing::post};
    use std::num::NonZeroUsize;

    #[test]
    fn upstream_uri_accepts_valid_http_uris() {
        let with_port: UpstreamUri = "http://127.0.0.1:8001/mcp".parse().unwrap();
        assert_eq!(with_port.host(), "127.0.0.1");
        assert_eq!(with_port.port(), 8001);
        assert_eq!(with_port.origin_uri(), "/mcp");
        assert_eq!(with_port.host_header(), "127.0.0.1:8001");
        assert_eq!(with_port.to_string(), "http://127.0.0.1:8001/mcp");

        let default_port = UpstreamUri::parse("HTTP://fast-server").unwrap();
        assert_eq!(default_port.host(), "fast-server");
        assert_eq!(default_port.port(), 80);
        assert_eq!(default_port.origin_uri(), "/");
        assert_eq!(default_port.host_header(), "fast-server");
    }

    #[test]
    fn upstream_uri_rejects_invalid_or_unsupported_uris() {
        assert!(matches!(
            UpstreamUri::parse("not a uri"),
            Err(UpstreamUriError::InvalidUri(_))
        ));
        assert!(matches!(
            UpstreamUri::parse("http:///mcp"),
            Err(UpstreamUriError::InvalidUri(_))
        ));
        assert!(matches!(
            UpstreamUri::parse("http://:8001/mcp"),
            Err(UpstreamUriError::MissingHost)
        ));
        assert!(matches!(
            UpstreamUri::parse("/mcp"),
            Err(UpstreamUriError::MissingScheme)
        ));
        assert!(matches!(
            UpstreamUri::parse("127.0.0.1:8001"),
            Err(UpstreamUriError::MissingScheme)
        ));
        assert!(matches!(
            UpstreamUri::parse("https://127.0.0.1:8443/mcp"),
            Err(UpstreamUriError::UnsupportedScheme(scheme)) if scheme == "https"
        ));
    }

    #[test]
    fn upstream_error_formats_and_exposes_source() {
        let limit = UpstreamError::LimitReached;
        assert_eq!(limit.to_string(), "concurrency limit reached");
        assert!(limit.source().is_none());

        let connect = UpstreamError::Connect(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "refused",
        ));
        assert!(connect.to_string().contains("connect failed"));
        assert!(connect.source().is_some());
    }

    #[tokio::test]
    async fn forward_rejects_when_shared_gate_is_full() {
        let shared = AdmissionGate::bounded(NonZeroUsize::MIN);
        let uri = UpstreamUri::parse("http://127.0.0.1:8001/mcp").unwrap();
        let add = Upstream {
            name: "add",
            uri: uri.clone(),
            gate: shared.clone(),
        };
        let server_info = Upstream {
            name: "server_info",
            uri,
            gate: shared,
        };

        assert_eq!(add.name(), "add");
        assert_eq!(add.uri().to_string(), "http://127.0.0.1:8001/mcp");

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
    async fn forward_rewrites_host_proxies_response_and_releases_permit_with_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_host = addr.to_string();

        let app = Router::new().route(
            "/upstream-mcp",
            post(move |req: Request| {
                let expected_host = expected_host.clone();
                async move {
                    assert_eq!(req.uri(), "/upstream-mcp");
                    assert_eq!(req.headers().get(HOST).unwrap(), expected_host.as_str());
                    assert_eq!(req.headers().get("x-client-header").unwrap(), "preserved");

                    let body = axum::body::to_bytes(req.into_body(), 1024).await.unwrap();
                    Response::builder()
                        .status(StatusCode::CREATED)
                        .header("x-upstream-header", "from-upstream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let gate = AdmissionGate::bounded(NonZeroUsize::MIN);
        let upstream = Upstream {
            name: "echo",
            uri: UpstreamUri::parse(format!("http://{addr}/upstream-mcp")).unwrap(),
            gate: gate.clone(),
        };

        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(HOST, "gateway.local:8080")
            .header("x-client-header", "preserved")
            .body(Body::from("ping"))
            .unwrap();

        let resp = upstream.forward(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert_eq!(
            resp.headers().get("x-upstream-header").unwrap(),
            "from-upstream"
        );
        assert!(resp.headers().get(TRANSFER_ENCODING).is_none());
        // Permit stays held until the response body is consumed/dropped.
        assert!(gate.try_admit().is_err());

        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(bytes, Bytes::from_static(b"ping"));
        assert!(gate.try_admit().is_ok());

        server.abort();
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
        let gate = AdmissionGate::unbounded();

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
