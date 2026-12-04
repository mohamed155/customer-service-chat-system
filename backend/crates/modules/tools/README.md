# Tools

The tools module registers built-in and tenant HTTP tools, applies execution and approval policy,
validates arguments and audits execution. It owns the tenant tool definitions, tool policy and
tool request records. Tool requests publish their lifecycle updates through the outbox.

A tenant administrator supplies an HTTPS endpoint when creating or updating a tool. The handlers
call `outbound::validate_endpoint` for early feedback. Execution posts JSON to the saved URL
through the `outbound::GuardedClient` in `ToolExecutionCtx`; credentials are attached as bearer
tokens after URL validation. The client resolves and checks the addresses itself on each new
connection and rejects the entire DNS answer if any IP is restricted. It keeps the hostname for
TLS and HTTP, validates literal IPs, and never follows redirects. Guard failures return a generic
message. Existing request timeouts and response size limits still apply.

For a new tenant-controlled outbound destination, build a client with
`outbound::build_guarded(&settings)` at service startup and keep the guarded type through runtime.
Use its `request` method for every fetch. Use `validate_endpoint` if the endpoint is persisted and
the caller needs early feedback. See the [security policy](../../../../docs/security/threat-model.md#outbound-request-protection)
for the destination inventory and deployment controls.
