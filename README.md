# Caipora

A Rust MCP gateway project exploring **what stateless MCP buys gateways and what complexity it moves elsewhere**.

Named for the forest guardian in Brazilian folklore, Caipora investigates routing, async I/O, backpressure, failure isolation, and observability between MCP clients and upstream servers. Statelessness is a hypothesis to investigate, not a claim of universal superiority.

**Status:** working streaming HTTP/1.1 prototype. The gateway listens on `http://127.0.0.1:8080/mcp`, routes by `Mcp-Name` header across local upstreams, and propagates client disconnects on a per-request upstream connection. Concurrency limits and backpressure are not implemented yet.

## Get started

Install Rust with support for edition 2024, then run:

```sh
cargo build --offline
cargo run --offline
cargo test --offline
cargo fmt --check
cargo clippy --offline --all-targets -- -D warnings
```

## Wire capture fixture

The minimal MCP server used for protocol investigation can be started with:

```sh
cargo run --example wire-capture-server
```

It exposes one deterministic `echo` tool at `http://127.0.0.1:8000/mcp`.

In another terminal, discover the server:

```sh
curl --include --no-buffer http://127.0.0.1:8000/mcp \
  -X POST \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' \
  -H 'Mcp-Method: server/discover' \
  --data-raw '{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'
```

Then call the `echo` tool:

```sh
curl --include --no-buffer http://127.0.0.1:8000/mcp \
  -X POST \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' \
  -H 'Mcp-Method: tools/call' \
  -H 'Mcp-Name: echo' \
  --data-raw '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"message":"hello from Caipora"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}'
```

The `--include` option displays HTTP headers, and `--no-buffer` displays streamed SSE data immediately.

## Layout

```text
src/
  main.rs
examples/
  fast-server/         Predictable upstream (echo, add, server_info)
  unstable-server/     Controlled misbehavior upstream (sleep so far)
docs/
  design.md            Thesis, boundaries, and milestones
  protocol-notes.md    Wire-protocol investigation checklist
  experiments/         Experiment method and completed reports
bench/
  load/                Reproducible oha load workloads
  container/           Linux container and Compose bench layouts
```

## Roadmap

- [x] Rust scaffold and initial design
- [x] Capture and document one real MCP exchange
- [x] Forward requests to one upstream with lifecycle logs
- [x] Route to two upstreams using MCP routing metadata
- [x] Measure the effect of a slow upstream
- [ ] Compare per-upstream limits and backpressure policies
- [ ] Investigate deadlines, safe retries, and load balancing
- [ ] Compare stateful affinity with stateless routing

See [the design](docs/design.md) for scope and [experiments](docs/experiments/README.md) for the evidence format. This is an experimental gateway, not a production service, and claims no general MCP compatibility.
