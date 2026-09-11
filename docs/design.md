# Caipora — initial design

## Thesis

What does statelessness buy an MCP gateway, and what complexity does it move elsewhere?

Build a production-oriented Rust gateway as an investigation of systems behavior. The current repository is only a scaffold, not a production service. Success means explaining measured tradeoffs in routing, async I/O, concurrency, backpressure, timeouts, retries, failure isolation, observability, protocol semantics, and load balancing.

Self-contained requests may reduce affinity and simplify instance replacement. Application state, authorization context, long-running work, and recovery still need explicit ownership. Compare those costs rather than assuming statelessness wins.

## Protocol assumptions to verify

The originating brief proposed stateless Streamable HTTP and routing metadata such as `Mcp-Method` and `Mcp-Name`. Its claims about a July 2026 revision and SDK support have not been independently verified for this scaffold. They are research inputs, not compatibility guarantees.

Before implementation, select and record an exact official MCP revision, inspect real requests, and verify routing metadata, initialization, session semantics, JSON-RPC errors, JSON responses, and any SSE behavior. Record findings in `protocol-notes.md`. Decide explicitly how discovery, requests without routing metadata, unknown routes, and duplicate tool names should behave.

## Intended V0 architecture

```text
MCP client → Caipora → fast-server
                  → unstable-server
```

Accept MCP over HTTP, read verified routing metadata, select a configured upstream, forward the request, propagate responses and relevant errors, and log the lifecycle. First establish a single-upstream transparent proxy; add routing only after that boundary is understood.

### Module responsibilities

- `gateway`: compose the request lifecycle and policy boundaries.
- `routing`: select a configured destination; keep transport separate.
- `upstream`: own outbound connections and later per-upstream limits.
- `protocol`: isolate MCP-specific metadata and wire semantics.
- `telemetry`: describe lifecycle events and measurements.

These directories are documentation-only Rust modules initially. Avoid traits, configuration frameworks, and generic abstractions until working traffic establishes a need.

### Technical direction and tradeoffs

Evaluate Tokio with Axum/Hyper for the gateway and the official Rust MCP SDK for toy servers and a test client. Add dependencies only in the implementation step that needs them. An SDK reduces protocol maintenance but can obscure wire behavior; a thin HTTP boundary makes that behavior visible but requires careful conformance work. No dependency or public API is committed here.

Preserve supported response streaming without unbounded buffering. Distinguish upstream protocol errors from gateway transport failures. Investigate disconnect cancellation and resource release. Avoid logging request bodies or credentials by default.

## V0 non-goals

LLM integration, RAG, embeddings, vector databases, persistent storage, authentication UI, Kubernetes, service discovery, sophisticated retries, circuit breakers, distributed tracing infrastructure, and universal historical MCP compatibility. Deployment and authorization design are separate future decisions.

## Controlled upstreams

- `fast-server`: predictable low-latency tools such as `echo`, `add`, and `server_info`.
- `unstable-server`: controllable `sleep(ms)`, `fail(probability)`, and `large_response(bytes)` behavior. Record seeds and parameters for repeatability.

Both are placeholders in this commit.

## Incremental milestones

1. **Wire protocol:** call one minimal server from a client; capture HTTP method, headers, JSON-RPC body, responses, and SSE if applicable. Document what can be determined without body parsing and the exact revision used.
2. **Transparent proxy:** forward to one upstream. Verify success responses, error propagation, supported streaming, and cancellation/resource cleanup. Log duration and destination.
3. **Routing:** add two upstreams and an explicit table. Investigate verified header routing, missing metadata, unknown routes, discovery, and naming collisions. Write `experiments/header-routing.md`.
4. **Slow upstream:** run mixed healthy and delayed traffic. Measure in-flight requests, memory, latency, connection count, observable task count, and effects on healthy traffic. Write `experiments/slow-upstream.md`.
5. **Bounded concurrency:** compare a controlled baseline against per-upstream limits. Example trial values are 128 for the fast server and 16 for the unstable server, not tuned defaults. Measure throughput, memory, latency, rejection counts, and isolation. Write `experiments/bounded-concurrency.md`.
6. **Backpressure:** compare a bounded queue with immediate rejection. Discuss why indefinite queuing is unsafe; record load and capacity assumptions. Write `experiments/backpressure.md`.

After those experiments, investigate per-upstream deadlines, safe retries, circuit breaking, multiple instances, and metrics. Do not automatically retry tool calls: a lost response does not prove that an operation did not execute.

## Stateful versus stateless experiment

Compare session affinity with independent routing only after the basic proxy works. Exercise instance loss, rolling replacement, and load redistribution under equivalent workloads. Identify what the gateway remembers and where application state lives in each model. Measure extra per-request work as well as operational simplifications. Write `experiments/stateful-vs-stateless.md`.

## Evidence and success criteria

Every mechanism should answer an observed problem. Record observation, hypothesis, change, experiment, result, and interpretation, including failed hypotheses. Capture workload, machine/runtime versions, commit, duration, concurrency, payload sizes, and repeat runs.

Track request counts, latency distributions, in-flight work, rejection counts, upstream failures, and timeouts as mechanisms are introduced. Add distributed tracing when basic logs and measurements justify it.

The finished project should contain working software and reproducible evidence explaining transport semantics, request independence, remaining state, backpressure, failure propagation, retry safety, and measured tradeoffs. No performance or conformance claims precede those measurements.
