# Header-based routing to two upstreams

## Observation

Before this change, the gateway forwarded every request to one hardcoded
upstream (`wire-capture-server`). There was no way to direct different tool
calls to different servers, and nothing in the system would resolve what
should happen if two upstream servers implemented a tool with the same name.

## Hypothesis

Trusting the `Mcp-Name` header alone — without parsing or verifying it
against the JSON-RPC body — would be sufficient to route `tools/call`
requests to the correct upstream for tools whose names don't collide. For a
colliding name (`echo`, implemented by both `wire-capture-server` and
`fast-server`), the gateway's own explicit table, not the protocol, would
decide the winner — making the losing implementation permanently
unreachable through the gateway. Requests with a missing or unrecognized
`Mcp-Name` would be rejected with `400` before any upstream is contacted.

## Change

`handle_mcp` gained a routing step: a new function,
`upstream_for(tool_name: &str) -> Option<&'static str>`, holds an explicit,
hardcoded table — `"echo"` → `wire-capture-server` (`127.0.0.1:8000`),
`"add"` and `"server_info"` → `fast-server` (`127.0.0.1:8001`), anything else
→ `None`. Before building any outgoing request, the handler reads the
`mcp-name` header from the incoming request and looks it up in this table. A
missing header, or a name the table doesn't recognize, returns
`400 Bad Request` immediately — no upstream is ever contacted in that case.
The previously hardcoded single `UPSTREAM_URI` constant is gone; the
per-request upstream, once resolved, drives both the outgoing request's
destination and the log line. `fast-server` (added in the prior commit) is,
as of this change, actually used by the gateway for the first time rather
than just existing standalone.

## Experiment

Environment: macOS (darwin), `rustc 1.93.0 (254b59607 2026-01-19)`,
`cargo 1.93.0 (083ac5135 2025-12-15)`, all commands `--offline`. Working
tree on top of commit `e315c75` (the routing change itself not yet
committed at the time of writing). Three servers run concurrently:
`wire-capture-server` (`127.0.0.1:8000`), `fast-server` (`127.0.0.1:8001`),
and the gateway (`127.0.0.1:8080`).

```sh
cargo build --offline
cargo clippy --offline --all-targets -- -D warnings
cargo fmt --check

# terminal 1 / 2 / 3
cargo run --offline --example wire-capture-server
cargo run --offline --example fast-server
cargo run --offline

# terminal 4 — each request carries the full _meta protocol-negotiation block
# (protocolVersion, clientCapabilities, clientInfo), required by rmcp to treat
# the call as a valid stateless request rather than expecting a legacy
# initialize handshake

# echo — expected to route to wire-capture-server (collision winner)
curl -s -X POST http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: echo' \
  --data-raw '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"echo","arguments":{"message":"via gateway"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'

# add — expected to route to fast-server
curl -s -X POST http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: add' \
  --data-raw '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"add","arguments":{"a":5,"b":7},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'

# server_info — expected to route to fast-server
curl -s -X POST http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: server_info' \
  --data-raw '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"server_info","arguments":{},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'

# unknown tool name
curl -s -i -X POST http://127.0.0.1:8080/mcp -H 'Content-Type: application/json' -H 'Mcp-Name: delete_everything' \
  --data-raw '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"delete_everything","arguments":{}}}'

# missing Mcp-Name header entirely
curl -s -i -X POST http://127.0.0.1:8080/mcp -H 'Content-Type: application/json' \
  --data-raw '{"jsonrpc":"2.0","id":5,"method":"server/discover","params":{}}'

# deliberate header/body mismatch: header says echo (routes to
# wire-capture-server, which has no "add" tool), body asks for add
curl -s -i -X POST http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: echo' \
  --data-raw '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"add","arguments":{"a":1,"b":2},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'
```

Single run of each case — this step is a correctness check, not a measured
distribution.

Two preliminary attempts failed before the commands above succeeded, and
both are informative rather than incidental:

1. A first attempt omitted the `Accept: application/json, text/event-stream`
   header. `rmcp` rejected it with
   `406 Not Acceptable: Client must accept both application/json and text/event-stream`
   — confirming this header is a hard requirement of the upstream's
   transport, not an optional nicety we'd been including out of habit.
2. A second attempt included `Accept` but omitted the `_meta`
   protocol-negotiation block (`protocolVersion`, `clientCapabilities`,
   `clientInfo`) from the JSON-RPC params. `rmcp` rejected it with
   `422 Unprocessable Entity: Unexpected message, expect initialize request`
   — revealing that without `_meta`, the server falls back to expecting the
   legacy stateful `initialize` handshake rather than treating the call as a
   valid self-contained 2026-07-28 request. This is a concrete,
   previously-undocumented data point about what "stateless" actually
   requires on the wire: statelessness isn't automatic just because no
   session ID changes hands — the request has to explicitly assert its
   protocol version and capabilities, every time, or the server assumes the
   older model.

Both failures happened at the upstream (`wire-capture-server`/`fast-server`),
independent of the gateway's own routing logic — worth noting since it shows
the gateway's `502`/`400` paths weren't what fired here; the upstream's own
`406`/`422` passed through the gateway transparently, exactly as a blind
forward should behave.

## Result

`cargo build --offline`, `cargo clippy --offline --all-targets -- -D warnings`,
and `cargo fmt --check` all completed cleanly.

Successful routing, with response bodies:

```
echo        -> data: {"jsonrpc":"2.0","id":1,"result":{"resultType":"complete","content":[{"type":"text","text":"via gateway"}],"isError":false}}
add         -> data: {"jsonrpc":"2.0","id":2,"result":{"resultType":"complete","content":[{"type":"text","text":"12"}],"isError":false}}
server_info -> data: {"jsonrpc":"2.0","id":3,"result":{"resultType":"complete","content":[{"type":"text","text":"fast-server 0.1.0"}],"isError":false}}
```

Gateway log for these three requests, confirming the actual destination
chosen for each:

```
forwarded POST http://127.0.0.1:8000/mcp -> 200 OK in 5.839292ms
forwarded POST http://127.0.0.1:8001/mcp -> 200 OK in 4.309666ms
forwarded POST http://127.0.0.1:8001/mcp -> 200 OK in 983.5µs
```

`echo` was dispatched to `127.0.0.1:8000` (`wire-capture-server`) and both
`add` and `server_info` to `127.0.0.1:8001` (`fast-server`) — matching the
table exactly, and confirming `fast-server`'s own `echo` implementation was
never reached.

Rejection cases, both returned before any upstream was contacted (no
corresponding "forwarded" log line for either):

```
unknown tool name ("delete_everything")   -> HTTP/1.1 400 Bad Request
missing Mcp-Name header (server/discover) -> HTTP/1.1 400 Bad Request
```

Deliberate header/body mismatch (header `echo`, body `add`): the gateway
routed to `127.0.0.1:8000` (`wire-capture-server`) per the header, exactly as
designed. The upstream itself then rejected the request:

```
HTTP/1.1 400 Bad Request
{"jsonrpc":"2.0","id":9,"error":{"code":-32020,"message":"Mcp-Name header `echo` does not match body value `add`"}}
```

Gateway log: `forwarded POST http://127.0.0.1:8000/mcp -> 400 Bad Request in 3.758959ms`.

## Interpretation

The primary hypothesis held: header-only routing correctly dispatched
non-colliding tools to the right upstream, and the `echo` collision resolved
exactly as the static table dictates — a property of our code, not the
protocol, confirmed by `fast-server`'s own `echo` being provably unreachable
through the gateway.

The mismatch test produced a more precise finding than anticipated: trusting
the header for routing turned out to be safe in this case, but not because
the gateway verified anything — `rmcp` 3.3.0 independently checks `Mcp-Name`
against the body and rejects disagreement with a clean JSON-RPC error,
before the mismatched call could execute against the wrong tool. This is a
property of *this upstream SDK*, not a guarantee the gateway itself
provides. An upstream that didn't perform this check would let a mismatched
header silently route a request to a tool the client didn't actually ask
for, with no protection at the gateway layer at all. That's a real
limitation worth stating plainly, not a reason to feel safe going forward.

The naming-collision behavior is also worth stating as a limitation rather
than just a fact: the table resolves `echo` silently, with no warning or log
entry noting that two upstreams registered the same name. As more upstreams
are added, this kind of silent resolution could hide a real
misconfiguration.

Next question: does verifying `Mcp-Name` against the body (reintroducing
buffering) measurably cost more in memory and latency than the blind
streaming approach, under real concurrent or large-payload load — and is
that cost significant enough to justify losing the correctness guarantee the
gateway could otherwise provide independent of the upstream? Answering this
needs a load-generation harness that doesn't exist yet (`bench/load/` is
still a placeholder).
