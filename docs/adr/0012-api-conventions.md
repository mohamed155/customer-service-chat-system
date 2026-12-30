# ADR-012: API conventions — `/api/v1`, OpenAPI 3.1, RFC 9457 errors, keyset pagination, idempotency keys

- **Status:** Accepted (MOH-18)
- **Date:** 2026-11-07
- **Deciders:** Platform engineering
- **Related:** [System architecture §14 and §17](../architecture/system-architecture.md#14-scalability),
  constitution Principle VIII, ADR-002 (typed errors, utoipa), ADR-006 (tenant header),
  ADR-007 (idempotent consumers), ADR-013 (identifiers)

## Context

The HTTP API is used by the Angular dashboard, the widget, channel webhooks, and later by
tenants' own servers through API keys. Every endpoint needs the same answers to the same
questions: where it lives, how it's described, how it fails, how lists page, and what happens when
a client retries.

The decision has to balance these forces:

- **Contract stability.** Frontend and third-party clients break when shapes change silently.
- **Generated clients.** The constitution requires the TypeScript client to be generated from the
  contract, so the contract must be complete and accurate.
- **Safe errors.** Errors must be machine-readable and must never leak internals (SQL, stack
  traces, hostnames).
- **Large lists.** Inboxes, messages and audit logs grow without bound; `OFFSET` gets slower and
  skips or repeats rows under concurrent writes.
- **Retries.** Networks fail after the server has acted. A retried "send message" or "create
  connection" must not happen twice.

## Decision

### 1. Versioned base path

- All business endpoints live under **`/api/v1`**. Public widget endpoints live under
  `/widget/v1` and webhooks under `/webhooks/...` on the `gateway` (ADR-010).
- Within a version, changes are **additive only**: new endpoints, new optional fields, new enum
  values that clients must tolerate. Removing or renaming a field, changing a type, or tightening
  validation is breaking.
- A breaking change ships as `/api/v2` for the affected resources, or after a **deprecation
  window** (at least 90 days for third-party clients) announced with `Deprecation` and `Sunset`
  headers.

### 2. OpenAPI 3.1 generated from code

- The OpenAPI 3.1 document is generated from handler annotations (utoipa, ADR-002), served at
  `/api-docs/openapi.json`, and committed as a CI artifact.
- **Every** route appears in the document with its request, response and error schemas, and its
  required permission (an `x-permission` extension).
- The **TypeScript client is generated** from the document; hand-written DTOs are not allowed.
- CI fails if the generated document changes without the client being regenerated, and runs a
  breaking-change diff (e.g. `oasdiff`) against `master`.
- Contract tests (e.g. Schemathesis) check that responses match the document.

### 3. Errors: RFC 9457 Problem Details

- Every error response is `application/problem+json`:

  ```json
  {
    "type": "https://docs.example.com/problems/validation-failed",
    "title": "Validation failed",
    "status": 422,
    "detail": "One or more fields are invalid.",
    "instance": "/api/v1/tenant/conversations/018f…",
    "code": "validation_failed",
    "request_id": "01J…",
    "errors": [{ "field": "email", "code": "invalid_format" }]
  }
  ```

- `code` is a stable, documented machine code; clients branch on `code`, never on `detail` text.
- **5xx responses never include internal detail.** The handler logs the real error with the
  request ID; the client gets a generic `detail` and the `request_id` to quote to support.
- Tenants the caller can't see return `404`, not `403` (ADR-006), to avoid enumeration.

### 4. Keyset (cursor) pagination

- List endpoints take `limit` (default 25, max 100) and an opaque `cursor`, and return
  `{ "data": [...], "next_cursor": "…" | null }`.
- The cursor encodes the sort key of the last row (e.g. `(created_at, id)`, base64url-encoded and
  integrity-protected), and the query is `WHERE (created_at, id) < ($1, $2) ORDER BY created_at
  DESC, id DESC LIMIT $n`, backed by a matching index with `tenant_id` first (ADR-004).
- `OFFSET` pagination is not used. Total counts are optional, separate, and may be estimates.

### 5. Idempotency keys

- Non-idempotent `POST` endpoints that create resources or trigger side effects (send message,
  create connection, start export, run tool, payments) **accept an `Idempotency-Key` header**
  (client-generated UUID), as in the IETF `Idempotency-Key` draft.
- The server stores `(tenant_id, actor, key)` with a hash of the request body and the final
  response, in **PostgreSQL** for 24 hours (Redis may cache hot keys, per §7.3).
- A repeat with the same key and body returns the stored response with `Idempotent-Replayed: true`.
  The same key with a different body returns `422`. A repeat while the first is still running
  returns `409`.
- Webhook consumers dedupe by provider message ID instead (ADR-007 inbox).

### 6. Other conventions

- JSON field names are `snake_case`; timestamps are RFC 3339 UTC; IDs are UUID strings (ADR-013);
  money is integer minor units plus currency code.
- Resource paths are plural nouns; actions that don't fit CRUD are sub-resources
  (`POST /conversations/{id}/claim`).
- Every response carries `X-Request-Id`; clients may send one, which is validated and propagated.
- Requests carry `X-Tenant-ID` for tenant-scoped routes (ADR-006).

## Alternatives considered

| Option | Why rejected |
| -- | -- |
| **GraphQL** | Flexible queries, but per-field authorization, query-cost limits and caching are harder, and the tenancy/permission model maps cleanly onto REST resources. Ruled out in architecture §2 without a measured need. |
| **gRPC for the browser** | Needs a proxy (gRPC-Web) and loses plain HTTP tooling, caching and simple SSE. Could be used internally later. |
| **Custom error envelope** (`{ "error": { code, message, details } }`) | Works, but it's non-standard; RFC 9457 is understood by tooling and clients. This is the current state (see below). |
| **Offset pagination** | Slow at depth and unstable under concurrent inserts (skips or duplicates). |
| **Versioning by header or media type** | Harder to see in logs, to route at the edge, and to test by hand. Path versioning is explicit. |
| **No idempotency keys, rely on client care** | Mobile networks and retries make duplicate sends inevitable. |

## Consequences

**Positive**

- One predictable shape for every endpoint, and a generated client that can't drift.
- Errors are safe to show and easy to support (`request_id`).
- Lists stay fast and stable at any depth.
- Retries are safe for every side-effecting call.

**Negative and costs**

- Keyset pagination can't jump to page N; UIs use "load more" or infinite scroll.
- Idempotency storage and its cleanup job.
- Every handler needs complete OpenAPI annotations, and CI enforcement to keep them complete.

## Current state and migration

These gaps between the current code and this decision are follow-up work. No code changes in
this ADR.

| # | Gap | Where | Follow-up |
| -- | -- | -- | -- |
| A1 | ~~**Internal errors are sent to clients.**~~ **Resolved (MOH-32).** Every 5xx built by `ApiError::internal_error` / `internal_error_from` returns the fixed message `Internal server error`, the code `internal_error` and the `request_id`; the underlying error never reaches the body. The step description travels in the response extensions to `internal_error_middleware`, which logs it once at `error` level with the same `request_id` and the tenant ID (taken from the tenant middleware, or from `ApiError::for_tenant` on public routes that find the tenant from a token), then fills `request_id` into the body. A handler that passes the error to `internal_error_from` has its text in that record; the many handlers that log the cause themselves with `tracing::error!` and then call `internal_error("…")` keep doing so, inside the request span, so the two records correlate by `request_id`. `internal_error` takes a `&'static str`, so a `format!` with an error doesn't compile, and a source-scan test fails if that signature is loosened. All 65 `format!(…{e})` call sites were migrated to `internal_error_from("step", &e)`. 4xx messages are unchanged. | `backend/crates/shared/kernel/src/lib.rs` (`internal_error`, `internal_error_from`, `InternalErrorDetail`), `backend/crates/server/src/internal_error.rs`, `backend/crates/server/tests/errors.rs`, `backend/crates/server/tests/internal_error_hygiene.rs` | Done. Not covered: 5xx responses a module builds without `ApiError` (`ai/src/summary.rs`, the health probes) use fixed, client-safe text; the middleware still adds `request_id` to the summary ones. |
| A2 | ~~**Errors aren't Problem Details.** Responses use a custom envelope `{ error: { code, message, details, request_id } }` with `application/json`.~~ **Decided (MOH-85): migrate to `application/problem+json`, behind a deprecation window.** Section 3 and Principle VIII stand and are not amended; the code moves to them. **Mapping:** `error.code` becomes `code`; `error.message` becomes `detail` (and a short per-code `title`); `error.details[]` becomes `errors[]` of `{ field, code }`; `error.request_id` becomes `request_id`; new are `type` (a stable URI per `code`, default `urn:problem:<code>`), `status` and `instance` (the request path). **Window:** the format is chosen by the request's `Accept` header, so no client breaks. A request that asks for `application/problem+json` gets it; every other request still gets the legacy envelope, unchanged, with a `Deprecation` header and a `Link` to this ADR, and a counter `error_envelope_legacy_total{route}` records each one. The dashboard and the widget start asking for problem+json and read both shapes. The envelope is removed only when the counter has shown no legacy response for two weeks across a full release cycle, because widget builds already embedded on customers' pages are the slowest clients to update. **Steps:** backend negotiation (MOH-197), OpenAPI documents both media types and the client types are regenerated (MOH-198), dashboard mapper (MOH-199), widget (MOH-200), removal of the envelope (MOH-201). **State: step 1 is done (MOH-197).** `ApiError` renders the legacy body and leaves its parts on the response; `error_format_middleware` (outside `internal_error_middleware`) turns it into problem+json when `Accept` lists `application/problem+json` with a quality above zero and at least that of `application/json` (`*/*`, `application/*` and no header keep the legacy envelope), and otherwise adds `Deprecation: @1795046400` (RFC 9745, 2026-11-19), a `Link` to this ADR with `rel="deprecation"` and `Vary: accept`, and counts the response in `error_envelope_legacy_total{route}` (the matched route pattern, no tenant label). `errors[]` holds the details that have a `field` and a `code`; any other detail (such as `{ "escalationId": … }`) is kept whole under an extension member `details`, so no client loses what it reads today. A 5xx has an empty `errors`, no `details` and only its public message. **Step 2 is done (MOH-198).** The OpenAPI document has `ProblemDetails` and `ProblemFieldError` schemas, and every documented error response that uses the error envelope (457 of them; a few responses, such as the AI configuration test's `422` and the tool decision's `409`, have a body of their own and list only that) lists `application/problem+json` (`ProblemDetails`) and the legacy `application/json` (`ErrorEnvelope`), which is marked deprecated with the `x-deprecated` extension (OpenAPI 3.1 has no `deprecated` or `description` on a media type object) and a deprecation note on the `ErrorEnvelope` schema. `describe_error_formats` in `server/src/openapi.rs` does it once on the finished document instead of on each of the 457 responses; the dashboard's generated types (`pnpm gen:api`) carry both. Adding a media type is not a breaking change: `oasdiff breaking --fail-on ERR` finds none. **Step 3, the dashboard, is done (MOH-199).** `problemAcceptInterceptor` sends `Accept: application/problem+json, application/json;q=0.5` on every API call that does not set its own, and `mapHttpError` reads both a problem document (`code`, `detail`, `status`, `request_id`, `errors[]`) and the legacy envelope into the same `ApiError`; a body in neither shape is still the generic error. No screen changed: they read a field error's `field` and `code`, never its sentence. **Step 3, the widget, is done (MOH-200).** The widget decides by HTTP status and never read an error body, so it worked with either format; it now sends the same `Accept` header on its own API's calls (`problemAcceptInterceptor`, so a build that asks does not show up in `error_envelope_legacy_total`) and `readErrorCode` reads a code from either format for the one decision that depends on it: a `409` is a closed conversation unless its body names another code. Builds already embedded on customers' pages send no preference and keep getting the legacy format, which is why the counter, not a date, decides the removal (MOH-201, still to do). | `backend/crates/shared/kernel/src/lib.rs` (`ErrorEnvelope`, `ApiError`) | MOH-197, MOH-198, MOH-199, MOH-200 and MOH-201: the five steps named in the gap column. MOH-199 and MOH-200 do not wait for the backend: they send the header and read both shapes. |
| A3 | **Idempotency keys aren't enforced.** An `idempotency_middleware` and `IdempotencyKey` extractor exist, but the only store is an in-memory `HashMap` (lost on restart, not shared across instances, not tenant-scoped), and no router applies the middleware. | `backend/crates/shared/kernel/src/idempotency.rs`, `backend/crates/server/src/router.rs` | PostgreSQL-backed store keyed by `(tenant_id, actor, key)` with body hash; apply to the side-effecting endpoints listed above. |
| A4 | The base path, OpenAPI version and pagination already match: business routes are nested under `/api/v1`, the root document is OpenAPI 3.1 (utoipa), list endpoints use cursors, and no handler uses `OFFSET`. | `server/src/router.rs`, `server/src/openapi.rs` | None. |
| A5 | ~~**No CI check for OpenAPI breaking changes or client regeneration.**~~ **Resolved (MOH-43).** The OpenAPI document is committed at `docs/api/openapi.json`. The backend test `openapi_snapshot` renders it from the production router and fails if the committed copy is stale. The `openapi-breaking` job in `.github/workflows/openapi.yml` compares it with the base branch using a pinned, checksum-verified `oasdiff` and fails on a breaking change (ERR level) unless the pull request carries the label `breaking-api-change`; a self-test step proves the check flags a removed endpoint. TypeScript types are generated from the document (`pnpm gen:api`, `openapi-typescript`) into `frontend/apps/dashboard/src/app/core/api/generated/api.ts`, and `frontend.yml` fails if the committed copy differs. | `docs/api/`, `backend/crates/server/tests/openapi_snapshot.rs`, `.github/workflows/openapi.yml`, `.github/workflows/frontend.yml` | Done. See [the API contract](../api/README.md). |
| A6 | **The dashboard does not call the API through the generated types in every area yet.** **Shared code is done (MOH-169):** sign-in, sign-up, the current user, workspace switching, notifications and the topbar's availability call use the generated types. The hand-written `SignupRequest` and `Availability` wire types are now aliases of them, the notification mappers take the generated types directly, and `pnpm lint:api-types` (CI) fails a hand-typed `api.get<…>` / `post<…>` in `core/` or `layout/` (the `ApiService` wrapper is the only exemption). The counts below are as of MOH-154, including MOH-146 and MOH-144. **The platform area is done (MOH-154):** tenant management, the platform summary, system health, AI provider status and notifications take their types from the generated file and map optional fields in the mappers; tenant `status` and `plan` in the platform screens are kept as sent. **Customers are done (MOH-145):** the customers API service and the feedback summary call use generated schemas, and a channel or conversation status the app does not know is kept as sent. **Conversations are done (MOH-144):** list, detail, messages, create and patch use generated request and response schemas and map into app models. This fixed the flat camelCase conversation-summary response, the `{conversation, escalation}` human AI-handling response, tool activity deciders that were not displayed, and backend `agent` senders that were not styled as members. Conversation summary, tool activity, tool decision and AI-handling remain locally typed because OpenAPI has no schemas for those endpoints. **Widgets are done (MOH-152):** the dashboard uses generated schemas for widget requests and responses, maps DTOs into its app model, and unwraps the backend `{ data: ... }` response envelope; the widgets OpenAPI annotations still describe bare DTOs and omit that envelope. **AI agent configuration, prompts and guardrails are done (MOH-153);** the tool settings page is not: the `/tenant/tools` endpoints are documented as untyped JSON, so there are no schemas to use. **Tenant analytics and audit logs are done (MOH-151):** the analytics and both audit log services take response and query types from the generated file. The retype exposed a bug, fixed there: `/tenant/analytics/summary` and `/timeseries` return the DTO flat, but the dashboard read a `{ data: … }` wrapper (the e2e mocks had it too). `AuditEntry.details` is any JSON in the contract: the mapper keeps an object, turns `null` into `{}` and keeps an array or scalar under `value`. **Integrations are done (MOH-149):** the API service and stores use generated schemas for requests and responses and map the responses into the app models. **The knowledge base is done (MOH-148):** its JSON calls use generated request and response schemas and map the responses into the app models, and message citations use the generated `CitationView`; document upload stays `FormData` because the contract describes it as `text/plain`, which gives no usable multipart request schema. **The team area is done (MOH-147):** members, invitations and skills use generated types; this fixed the skills list `{data}` envelope bug. **Billing is done (MOH-150):** tenant and platform billing use generated response and request schemas, map bare DTOs into app models, and normalize the optional issue cursor for the store. **Escalations are done (MOH-146):** queue, claim, routing capacity and the live event payloads use generated types; the retype exposed that the dashboard read `next_cursor`/`has_more` for the camelCase queue pagination. SLA list calls belong to conversations. The generated file holds the types only (no HTTP client). The dashboard keeps its own string-path `ApiService` and 0 hand-written `*Wire` interfaces remain in `tenant-api.models.ts` or `platform-analytics.models.ts`. No hand-written wire contract pins remain. The check found one real bug when it was added: the notification wire type read snake_case fields the backend never sends (fixed in MOH-43). | `frontend/apps/dashboard/src/app/core/api/`, `frontend/tools/check-generated-api-types.mjs`, `frontend/apps/dashboard/src/app/features/**/*-api.service.ts` | Move the feature call sites to the generated types one feature area at a time No schema-backed feature areas remain; locally typed endpoints without OpenAPI schemas are described above. |
