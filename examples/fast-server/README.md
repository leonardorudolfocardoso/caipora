# Fast server

Predictable, low-latency MCP fixture with `echo`, `add`, and `server_info` tools, built on `rmcp` (same SDK and protocol revision as `wire-capture-server`). Start it with:

```sh
cargo run --example fast-server
```

It listens at `http://127.0.0.1:8001/mcp`. `server_info` returns this crate's name and version, so it can be used to confirm which upstream actually answered a routed request once the gateway routes to more than one.
