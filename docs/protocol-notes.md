# Protocol investigation

Primary target: [MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28), with the earlier session based model retained as a comparison baseline.

Status: initial scope recorded; wire capture still pending.

Before the first proxy implementation, record:

- Exact official specification revision and source links for both comparison models.
- SDK/client versions and commands used.
- Sanitized raw request and response, including HTTP method and headers.
- Initialization or discovery, session, cancellation, and version-negotiation semantics.
- JSON and SSE behavior, if supported by the selected revision.
- Routing information available without decoding JSON-RPC.
- Behavior for discovery, missing metadata, and protocol errors.

For the stateless model, verify per-request metadata, mirrored routing headers, header/body mismatch handling, and behavior when requests are independently routed. For the stateful baseline, verify session creation, session affinity requirements, and behavior after upstream instance loss.

## Initial stateless Streamable HTTP capture

Date: 2026-09-12

Fixture: `cargo run --example wire-capture-server --offline`, using `rmcp` 3.3.0 and listening on `127.0.0.1:8000`.

The client first sent discovery:

```http
POST /mcp HTTP/1.1
Content-Type: application/json
Accept: application/json, text/event-stream
MCP-Protocol-Version: 2026-07-28
Mcp-Method: server/discover

{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}
```

The server returned `200 OK` with `Content-Type: text/event-stream` and one event:

```text
data: {"jsonrpc":"2.0","id":1,"result":{"resultType":"complete","supportedVersions":["2024-11-05","2025-03-26","2025-06-18","2025-11-25","2026-07-28"],"capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"rmcp","version":"3.3.0"}}}}
```

The client then called the fixture's `echo` tool:

```http
POST /mcp HTTP/1.1
Content-Type: application/json
Accept: application/json, text/event-stream
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: echo

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"message":"hello from Caipora"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"caipora-capture","version":"0.1.0"}}}}
```

The server returned `200 OK` with `Content-Type: text/event-stream` and one event:

```text
data: {"jsonrpc":"2.0","id":2,"result":{"resultType":"complete","content":[{"type":"text","text":"hello from Caipora"}],"isError":false}}
```

Initial observations:

- The modern request carried its protocol version in both the HTTP header and the JSON-RPC `_meta` object.
- The tool call carried `Mcp-Method: tools/call` and `Mcp-Name: echo`, matching the JSON-RPC body.
- Discovery was optional for the tool call but provided supported versions and server capabilities.
- The responses used request-scoped SSE even for these single-result calls because the fixture's default configuration selected the streaming response form.
- No `Mcp-Session-Id` was returned, consistent with the stateless revision.
- The capture used a manually constructed request, so it confirms the fixture's accepted wire shape but does not yet compare SDK-generated headers or a legacy session exchange.
