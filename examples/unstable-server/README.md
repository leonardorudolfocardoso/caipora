# Unstable server

MCP fixture for controlled misbehavior, built on `rmcp`. Start it with:

```sh
cargo run --example unstable-server
```

It listens at `http://127.0.0.1:8002/mcp`. Implemented so far: `sleep(ms)`, which delays its response by the given number of milliseconds — real delay via `tokio::time::sleep`, not a canned value. `fail(probability)` and `large_response(bytes)` are not yet implemented; both will need random seeds recorded for repeatability once added, since `sleep` alone is deterministic and doesn't.
