# Protocol investigation

Status: not started.

Before the first proxy implementation, record:

- Exact official specification revision and source links.
- SDK/client versions and commands used.
- Sanitized raw request and response, including HTTP method and headers.
- Initialization, session, cancellation, and version-negotiation semantics.
- JSON and SSE behavior, if supported by the selected revision.
- Routing information available without decoding JSON-RPC.
- Behavior for discovery, missing metadata, and protocol errors.

Resolve the originating brief's statelessness and routing-header assumptions with evidence before implementing them.
