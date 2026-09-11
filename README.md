# Caipora

A Rust MCP gateway project exploring **what stateless MCP buys gateways and what complexity it moves elsewhere**.

Named for the forest guardian in Brazilian folklore, Caipora investigates routing, async I/O, backpressure, failure isolation, and observability between MCP clients and upstream servers. Statelessness is a hypothesis to investigate, not a claim of universal superiority.

**Status:** initial scaffold only. The binary prints a status message; it does not listen for or forward requests. No third-party dependencies are installed.

## Get started

Install Rust with support for edition 2024, then run:

```sh
cargo build --offline
cargo run --offline
cargo test --offline
cargo fmt --check
cargo clippy --offline --all-targets -- -D warnings
```

## Layout

```text
src/
  main.rs
  gateway/             Request lifecycle and orchestration
  routing/             Route selection
  upstream/            Upstream transport and resource limits
  protocol/            MCP wire semantics
  telemetry/           Logs and measurements
examples/
  fast-server/         Planned predictable upstream
  unstable-server/     Planned controlled failure upstream
docs/
  design.md            Thesis, boundaries, and milestones
  protocol-notes.md    Wire-protocol investigation checklist
  experiments/         Experiment method and future results
bench/
  load/                Planned reproducible load workloads
```

## Roadmap

- [x] Rust scaffold and initial design
- [ ] Capture and document one real MCP exchange
- [ ] Forward requests to one upstream with lifecycle logs
- [ ] Route to two upstreams using verified MCP metadata
- [ ] Measure the effect of a slow upstream
- [ ] Compare per-upstream limits and backpressure policies
- [ ] Investigate deadlines, safe retries, and load balancing
- [ ] Compare stateful affinity with stateless routing

See [the design](docs/design.md) for scope and [experiments](docs/experiments/README.md) for the evidence format. Protocol revision and header semantics must be verified before implementation; this scaffold claims no MCP compatibility yet.
