# `tools` module

Lets the AI agent call tools on a tenant's behalf: built-in tools, and HTTPS tools a tenant
administrator registers, with per-tool policy and human approval where required.

## Responsibility

- Owns: the tenant tool definitions, built-in tool policy, tool request records (the approval
  queue), argument validation, execution of tenant HTTP tools, and the audit records for tool
  changes and runs.
- Does not: decide when the model calls a tool or build the prompt (see `ai`); decide who may
  approve a request beyond the route permissions (see `authz`); build or guard the HTTP client
  (see the `outbound` crate, below).

## Public interface

### HTTP endpoints

Paths are relative to the server root. The OpenAPI document is the full contract.

| Method | Path | Permission | Purpose |
| -- | -- | -- | -- |
| `GET` | `/tenant/tools` | `tools.view` | List built-in and tenant tools with their settings |
| `PUT` | `/tenant/tools/builtin/{name}/policy` | `ai_agent.manage` | Set a built-in tool's policy |
| `POST` | `/tenant/tools` | `ai_agent.manage` (step-up) | Register a tenant HTTP tool |
| `PUT` | `/tenant/tools/{id}` | `ai_agent.manage` (step-up) | Update a tenant tool |
| `DELETE` | `/tenant/tools/{id}` | `ai_agent.manage` (step-up) | Delete a tenant tool |
| `GET` | `/tenant/tool-requests` | `conversations.view` | List requests awaiting approval |
| `POST` | `/tenant/tool-requests/{id}/decide` | `conversations.manage` | Approve or deny a request (handler in the `server` crate, which calls `tools::approval::decide`) |
| `GET` | `/tenant/conversations/{id}/tool-activity` | `conversations.view` | Tool calls and requests for one conversation |

### Rust API for other modules

| Item | Purpose |
| -- | -- |
| `tools::policy::resolve_available`, `resolve_available_builtins`, `builtin_settings` | The tools the agent may use for a tenant, with their policy |
| `tools::executor::validate`, `tools::executor::execute` | Validate arguments against a tool's schema and run a tool |
| `tools::registry::ToolExecutionCtx`, `BuiltinTool`, `catalog` | The execution context and the built-in tool catalog |
| `tools::approval::decide`, `sweep_expired`, `cancel_pending_for_conversation`, `fetch_awaiting_approval_for_conversation` | The approval queue |
| `tools::customer_privacy` | Export and erasure of this module's customer data |

## Owned tables

Only this module reads or writes these tables. All are tenant-scoped and under row-level security.

| Table | Tenant-scoped | Purpose |
| -- | -- | -- |
| `tenant_tools` | Yes (`tenant_id`) | A tenant HTTP tool: name, endpoint, schema, encrypted credential |
| `tenant_tool_policies` | Yes (`tenant_id`) | Per-tenant policy for a built-in tool |
| `tool_requests` | Yes (`tenant_id`) | One tool call that needs, or needed, approval |

Migrations: `0049_ai_tool_calling.sql`, `0071_cross_tenant_sweeps_and_platform.sql` (expiry sweep),
`0073_rls_knowledge_ai_tools.sql`, `0076_envelope_encryption.sql`, `0090`, `0092`, `0093` and
`0094` (composite tenant foreign keys), `0098_customer_privacy.sql` and
`0099_customer_privacy_fences.sql`.

## Events

### Published

| Event type | When | Payload |
| -- | -- | -- |
| `notification.resolved` | A tool request is approved or denied (`tools::approval::decide`) | `tenantId`, `subjectType` = `tool_request`, `subjectId`, `resolvedByMembershipId` |
| `ai.tool_decision` | A pending request expires; queued by `xtenant.tool_request_expiry_sweep` with outcome `expired` | Request id and outcome; the `ai` responder consumes it |

Written to `outbox_events` in the same transaction as the change that caused them.

### Consumed

None.

## Permissions

| Permission | Allows | Default roles |
| -- | -- | -- |
| `tools.view` | Read tool settings | See the permission matrix in `authz` |
| `ai_agent.manage` | Change tool policy, create, update and delete tenant tools | See the permission matrix in `authz` |
| `conversations.view` | Read tool requests and activity | See the permission matrix in `authz` |
| `conversations.manage` | Decide a tool request | See the permission matrix in `authz` |

Creating, updating and deleting a tenant tool also requires a recent step-up check
(`identity::step_up::require_step_up`).

Audit: `tool.created`, `tool.updated`, `tool.deleted`, `tool.executed`.

## Outbound requests and the SSRF guard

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

## Configuration

The guarded client's timeouts come from the shared outbound HTTP settings; see
[docs/configuration.md](../../../../docs/configuration.md).

## Tests

Tests live in `backend/crates/server/tests/` (`tenant_defined_tool_execution.rs`,
`tenant_tool_credential_confidentiality.rs`, `engine_tool_chain.rs`,
`engine_tool_approval_approve.rs`) and in the unit tests of this crate and of
`backend/crates/shared/outbound`. The database tests need the local services up and
`REQUIRE_DB_TESTS=1`. Cross-tenant isolation is covered by the tenant-isolation harness
(`backend/crates/shared/db/tests/tenant_isolation.rs`).
