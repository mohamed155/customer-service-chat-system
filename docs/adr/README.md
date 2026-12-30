# Architecture Decision Records

An Architecture Decision Record (ADR) captures one significant architectural decision: the
context that forced it, what we decided, the alternatives we rejected, and the consequences.

The [system architecture](../architecture/system-architecture.md) marks decisions that need an
ADR with **ADR-NNN**. Its §22 holds the Phase 0 backlog, which this index tracks.

## Writing an ADR

1. Copy [`0000-template.md`](0000-template.md) to `NNNN-kebab-case-title.md`, using the number
   reserved below (or the next free number for a new decision).
2. Open it in its own PR with the status set to **Accepted** and the date, and update its row in
   this index in the same PR. The open PR is the proposal; the file only reaches `master` by
   being merged, so nothing on `master` says "Proposed".
3. If the PR is closed without merging and the decision is worth keeping on record, merge it
   as **Rejected** instead.
4. Accepted ADRs are not rewritten. To change a decision, write a new ADR that supersedes it,
   and mark the old one **Superseded by ADR-XXX**.

## Statuses

| Status | Meaning |
|---|---|
| Not started | Number reserved in the backlog; no draft yet. |
| Proposed | Under review in an open PR. Not used on `master`; see step 2 above. |
| Accepted | Decision is in force. Code is expected to follow it. |
| Rejected | Considered and declined. Kept for the record. |
| Deprecated | No longer applies, with no replacement. |
| Superseded by ADR-XXX | Replaced by a later ADR. |

## Index

| ADR | Decision | Status |
|---|---|---|
| [ADR-001](0001-modular-monolith-hexagonal-modules.md) | Modular monolith with hexagonal modules | Accepted |
| [ADR-002](0002-rust-backend-stack.md) | Rust/Axum/SQLx backend stack | Accepted |
| [ADR-003](0003-frontend-state-ownership.md) | Angular 22 + NgRx Store/SignalStore state ownership | Accepted |
| [ADR-004](0004-multi-tenancy-rls-cells.md) | Multi-tenancy: shared schema + RLS + composite FKs + cell mapping | Accepted |
| [ADR-005](0005-authentication-tokens.md) | Authentication: short JWT + rotating refresh tokens in HttpOnly cookies | Accepted |
| [ADR-006](0006-authorization-model.md) | Authorization: permission-based RBAC + policy layer | Accepted |
| [ADR-007](0007-postgres-queue-transactional-outbox.md) | PostgreSQL job queue + transactional outbox | Accepted |
| [ADR-008](0008-pgvector-hybrid-search-rrf.md) | pgvector HNSW + hybrid search with RRF | Accepted |
| [ADR-009](0009-realtime-sse-websocket-redis-fanout.md) | SSE for streaming, WebSocket for bidirectional chat | Accepted |
| [ADR-010](0010-separate-gateway-unit.md) | Separate `gateway` deployment unit for public traffic | Accepted |
| [ADR-011](0011-widget-web-component.md) | Widget as lightweight Web Component (non-Angular) | Accepted |
| [ADR-012](0012-api-conventions.md) | API conventions: `/api/v1`, OpenAPI 3.1, RFC 9457 errors, keyset pagination | Accepted |
| [ADR-013](0013-uuidv7-identifiers.md) | UUIDv7 identifiers | Accepted |
| [ADR-014](0014-envelope-encryption-tenant-secrets.md) | Envelope encryption for tenant secrets | Accepted |
| [ADR-015](0015-monorepo-layout-tooling.md) | Monorepo layout and tooling | Accepted |
| [ADR-016](0016-internationalization.md) | Internationalization: runtime message catalogs | Accepted |
| [ADR-017](0017-module-layering-and-ci-checked-boundaries.md) | Layering for new and changed modules, and CI-checked module boundaries (refines ADR-001) | Accepted |
| [ADR-018](0018-partition-large-append-only-tables-on-measured-triggers.md) | Large append-only tables stay unpartitioned until a measured trigger fires | Accepted |
| [ADR-019](0019-audit-log-shared-crate.md) | Audit log shared crate for writing audit records (MOH-196) | Accepted |
| [ADR-020](0020-customer-data-export-and-erasure.md) | Tenant-scoped customer data export and erasure (MOH-103) | Accepted |
| [ADR-021](0021-paddle-billing.md) | Paddle Billing for self-serve payments: webhooks as truth, isolated checkout, no customer portal (MOH-140) | Accepted |
| [ADR-022](0022-untrusted-content-envelope.md) | Tagged envelopes for untrusted model input (MOH-115) | Accepted |
| [ADR-023](0023-guarded-outbound-http.md) | Pin checked addresses for untrusted outbound HTTP (MOH-128) | Accepted |
| [ADR-024](0024-notification-email-channel.md) | Email as a second notification channel with preferences, cap and unsubscribe (MOH-141) | Accepted |
| [ADR-025](0025-audit-chain-ownership.md) | Audit chain tables owned by a role nobody can act as (MOH-205) | Accepted |

Related: the [v1 STRIDE threat model](../security/threat-model.md) maps each module's threats to controls and to the ADR gaps above.
