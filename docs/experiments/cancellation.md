# Client disconnect against a slow upstream

## Observation

`unstable-server` exposes a real `sleep(ms)` tool. Once the gateway routes
`sleep` to it, a client that gives up mid-call raises a question the earlier
experiments never touched: does the abandoned work stop, or does the upstream
keep running a call nobody is waiting for? The first gateway implementation
used a pooled `hyper_util` legacy `Client`, which keeps upstream connections
alive after the request that opened them is gone, so it couldn't answer this
cleanly.

### What the spec requires

The [2026-07-28 cancellation spec](https://modelcontextprotocol.io/specification/2026-07-28/basic/utilities/cancellation)
defines cancellation per transport. For Streamable HTTP, which is the
transport Caipora fronts:

> **Streamable HTTP**: Closing the SSE response stream is the cancellation
> signal. The server **MUST** treat a client disconnect as cancellation of
> that request. No `notifications/cancelled` message is required or expected.

By contrast, stdio has no per-request stream, so there the client **MUST**
send an explicit `notifications/cancelled`. The timeout section adds that
implementations **SHOULD** set timeouts on requests, and that on timeout over
Streamable HTTP "closing the response stream for the request ... constitutes
cancellation". The behavior requirements say a server receiving cancellation
**SHOULD** "stop processing the cancelled request" and "free associated
resources".

#### Why the spec works this way

The spec states the first reason itself, grounds the second in the same
design, and leaves the third as my own reading:

- **Per-request streams make a disconnect unambiguous.** Each request gets
  its own response stream, so closing it can only mean "this request". This
  is stated in the Streamable HTTP page's Cancellation section and in
  [SEP-2575](https://modelcontextprotocol.io/seps/2575-stateless-mcp)
  ("Request Cancellation"): "Because each request has its own response
  stream, the transport-level disconnect is unambiguous." stdio has one
  shared channel, which is why it needs an explicit notification instead.
- **Cancellation by disconnect fits the stateless design.** SEP-2575 removes
  resumable streams because "connection drops now implicitly cancel a
  request", and resuming would force the server to keep per-request state
  after the connection is gone. Work that must survive a dropped connection is
  directed to the tasks primitive instead. So a disconnect is meant to end
  the work, not park it.
- **Abandoned work wastes resources (partly stated).** The cancellation page
  says servers **SHOULD** "free associated resources", and justifies request
  timeouts by the need "to prevent hung connections and resource
  exhaustion". That is the stated basis for the resource concern. The
  specific worry that LLM-driven tool calls are slow or expensive, so
  abandoned ones cost more than usual, is my inference. I found no such
  statement in the spec or the SEP.

This puts the gateway in two roles at once:

- **Toward the client, it is a server.** A client disconnect is a cancellation
  it must honor, so it can't keep working on a request nobody is waiting for.
- **Toward the upstream, it is a client.** The only cancellation signal it has
  is closing the upstream stream. So it must close the upstream connection
  when the downstream one closes, or the upstream never learns anything.

That is why the gateway rewrite exists: a gateway that doesn't forward the
disconnect would break the guarantee for every client behind it, even if each
upstream implements the spec correctly.

## Hypothesis

If the gateway tears down its upstream connection as soon as the original
client disconnects, the upstream will observe the disconnect and cancel the
in-flight tool call. Concretely: a `sleep(5000)` call abandoned by the client
after 1s should show our connection to `unstable-server` closing shortly after
1s, and `unstable-server` should never print `sleep: finished 5000ms`.

## Change

Two changes, in `src/main.rs` and `examples/unstable-server/main.rs`:

1. `upstream_for` gained `"sleep"` → `unstable-server` (`127.0.0.1:8002`), and
   `unstable-server`'s `sleep` tool now prints `sleep: starting {ms}ms` and
   `sleep: finished {ms}ms` so an uncancelled call is visible in its log.
2. The pooled `Client` and its `State` extractor were replaced with one
   upstream connection per request, built directly on
   `hyper::client::conn::http1`. A `ConnGuard` aborts the background task that
   drives the connection when dropped. It starts as a local variable (covering
   disconnect while we await response headers) and is then moved into a
   `CancelOnDrop` wrapper around the response body (covering disconnect while
   the response streams). Dropping either one drops the upstream TCP
   connection.

Both changes serve one mechanism: tying the upstream connection's lifetime to
the downstream request's lifetime.

## Experiment

Environment: macOS (darwin), `rustc 1.93.0`, `cargo 1.93.0`, all commands
`--offline`. Working tree on top of commit `4253695`, changes not yet
committed at the time of writing. `rmcp 3.3.0`, `axum 0.8.9`, `tokio 1.53.1`.

### Part A — Rewrite validation

```sh
cargo build --offline
cargo clippy --offline --all-targets -- -D warnings
cargo fmt --check
```

Then all four processes were run (`wire-capture-server` on `127.0.0.1:8000`,
`fast-server` on `8001`, `unstable-server` on `8002`, the gateway on `8080`),
and each of the four tools was called once through the gateway with the same
curl shape as in `header-routing.md` (`sleep` with `ms: 200`). Single run of
each call; the goal is to confirm the new per-request connection path still
completes a normal exchange for every route.

### Part B — Cancellation through the gateway

Three servers' worth of setup reduced to two: `unstable-server` and the
gateway. A `sleep(5000)` call is sent with the client forced to disconnect
after 1s:

```sh
curl -s --max-time 1 -X POST http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: sleep' \
  --data-raw '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sleep","arguments":{"ms":5000},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'
```

While it ran, `lsof -p <gateway pid> -a -i tcp` was sampled every 0.5s, and
`unstable-server`'s stdout was watched for `sleep: finished 5000ms`. Single
run — a mechanism check, not a measured distribution.

Two preliminary monitoring attempts had bugs in my sampling script, caught
before trusting any result:

1. macOS `date` does not support `%N`, so sub-second timestamps came out
   wrong.
2. A command substitution clobbered `$?`, so the recorded `curl` exit status
   was not `curl`'s.

Both were script bugs, not gateway behavior, and were fixed before the run
reported below.

### Part C — Source investigation

Because the gateway's side behaved correctly (see Result), the question moved
to `rmcp` 3.3.0. I read `service.rs`, `transport/streamable_http_server/tower.rs`
and `transport/streamable_http_server/session/local.rs`, looking for what ties
an in-flight `#[tool]` future to the lifetime of its HTTP request.

### Part D — Independent minimal repro

To rule out anything specific to the two-hop setup, I built a standalone
server using only `rmcp`, `axum` and `tokio`: the same `sleep` tool served via
`StreamableHttpService` with `LocalSessionManager::default()`, no gateway. The
same `curl --max-time 1` request and the same `lsof` sampling were run directly
against it. The source is in `rmcp-issue-draft.md`.

## Result

Build, clippy (`-D warnings`) and `cargo fmt --check` were clean.

**Part A.** All four tools returned the expected result through the
rewritten gateway:

```
echo        -> "via gateway"
add         -> "12"
server_info -> "fast-server 0.1.0"
sleep(200)  -> "slept 200ms"
```

Gateway log, confirming each call reached the upstream the routing table
assigns it:

```
forwarded POST http://127.0.0.1:8000/mcp -> 200 OK in 4.828167ms
forwarded POST http://127.0.0.1:8001/mcp -> 200 OK in 3.731375ms
forwarded POST http://127.0.0.1:8001/mcp -> 200 OK in 829.834µs
forwarded POST http://127.0.0.1:8002/mcp -> 200 OK in 206.133667ms
```

Routing and results match `header-routing.md`; the `sleep(200)` call took
~206ms end to end, consistent with the 200ms delay plus ~6ms of overhead.

**Part B.** `curl` exited with status `28` (timeout) after `1s`. Gateway `lsof`
samples:

```
sample 1 (~0.5s)  listen + downstream ESTABLISHED + upstream ESTABLISHED
sample 2 (~1.0s)  listen + downstream ESTABLISHED + upstream ESTABLISHED
sample 3 (~1.5s)  listen only
samples 4-14      listen only (through ~7.0s)
```

Both the downstream connection and our connection to `unstable-server` were
gone by the 1.5s sample. Yet `unstable-server` still printed
`sleep: finished 5000ms` for the abandoned call. Our connection closed
promptly; the upstream tool call did not stop.

**Part C.** `tower.rs`'s `serve_negotiated_request_directly` (the stateless
direct-dispatch path) cites `#857` in a comment and ties a `CancellationToken`
with `drop_guard()` to the request lifecycle. `session/local.rs`, which
dispatches through `WorkerTransport::spawn(worker)`, has no equivalent wiring.
It only handles the explicit `notifications/cancelled` message, not a
transport disconnect. Our fixtures use `LocalSessionManager`, so they take the
uncovered path.

**Part D.** The standalone `rmcp`-only server, with no gateway involved,
behaved identically. `curl` exited with status `28` after `1s`. `lsof` showed
the client's `ESTABLISHED` connection at the 0.5s and 1.0s samples and gone by
1.5s, and the server still printed `sleep: finished 5000ms`. This was filed
upstream as
[modelcontextprotocol/rust-sdk#1325](https://github.com/modelcontextprotocol/rust-sdk/issues/1325).

## Interpretation

The hypothesis failed at the upstream, not at the gateway. The gateway did
what it was built to do: its upstream connection closed within half a second
of the client giving up, via the `ConnGuard`/`CancelOnDrop` mechanism. The
call kept running anyway because `rmcp`'s `LocalSessionManager` path doesn't
cancel the tool future when the transport connection closes. Part D
independently reproduced this without the gateway, so it is not an artifact of
our two-hop setup.

Measured against the spec: the gateway met its half of the requirement (the
disconnect was propagated by closing the upstream stream), and the upstream
`rmcp` server did not meet its half — the spec's "**MUST** treat a client
disconnect as cancellation of that request" was not honored on the
`LocalSessionManager` path. This is why the issue was filed as a spec
compliance gap and not only a missing feature.

Consequences for Caipora: dropping the upstream connection is necessary but
not sufficient for cancelling upstream work. Against an upstream with this
behavior, an abandoned `sleep(5000)` still occupies the upstream for its full
duration. Under load, abandoned calls to a slow upstream would keep consuming
its capacity even though the gateway has already released its own resources.

Limitations:

- Single run per case; no repetitions or distributions.
- The sampling interval is 0.5s, so "closed by ~1.5s" is an upper bound on
  how quickly the connection closed after the 1s disconnect, not a precise
  latency.
- Only `LocalSessionManager` was exercised. I did not test other session
  managers or the stateless direct-dispatch path to confirm they cancel
  correctly.
- Part C is a reading of the source, not an instrumented trace; the filed
  issue's claim about the cause rests on that reading plus the
  reproduction.
- Part A is a single call per tool, a correctness check rather than a
  performance comparison against the old pooled client; the latencies above
  are not evidence of equal or better performance.

Next question: the gateway can't force an upstream to stop work, so abandoned
calls can accumulate on an upstream that doesn't cancel. Whether that
degrades other routes, and whether a per-upstream limit on in-flight requests
helps, are separate questions. The first is the `slow-upstream.md` experiment
(milestone 4): mixed healthy and delayed traffic, with no limits, measuring
the effect on healthy routes. The second is `bounded-concurrency.md`
(milestone 5), which compares that baseline against per-upstream limits.
