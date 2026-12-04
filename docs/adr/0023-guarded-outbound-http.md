# ADR-023: Pin checked addresses for untrusted outbound HTTP

- **Status:** Accepted
- **Date:** 2026-12-04
- **Deciders:** Platform Engineering
- **Related:** MOH-128, constitution Principle II, [system architecture §12.2](../architecture/system-architecture.md#122-integrations-and-secrets)

## Context

Tools make HTTPS requests to destinations selected by tenant administrators. A DNS check before
sending was followed by a separate connector lookup, so the checked answer and the connection
could differ. Downloads of media selected by a provider response also have a dynamic destination.

## Decision

Build a dedicated client for untrusted destinations in the shared outbound crate. Require HTTPS,
reject URL credentials and restricted IP literals, and disable redirects and implicit forward
proxies. A domain lookup rejects the full answer if any address fails the shared policy. Pass the
checked addresses directly to the connector and keep the URL hostname for TLS and HTTP.
Registration uses the same policy for early feedback. Fixed operator-controlled destinations
continue to use the existing client. WhatsApp may make up to three explicit requests to CDN
redirect targets supplied by the provider, applying the full guard on each hop and dropping
authorization at an origin change.

Deploy a transparent production egress gateway to enforce a separate network policy against
the actual destination IP. See the [deployment runbook](../runbooks/deployment.md#production-egress-proxy).

## Current state and migration

| Surface | Evidence |
| --- | --- |
| Connector DNS and URL checks | `backend/crates/shared/outbound/src/guarded.rs:134` defines the checked resolver, `:212` validates the runtime URL and `:247` configures the guarded transport. |
| Tenant tools | `backend/crates/modules/tools/src/routes.rs:700` and `:852` validate registrations and updates. `backend/crates/modules/ai/src/service.rs:260` builds the guarded client used by `backend/crates/modules/tools/src/executor.rs:192`. |
| WhatsApp media | `backend/crates/modules/whatsapp/src/api.rs:101` sets the fixed Graph origin, and `:113` uses the distinct guarded client for provider-returned download URLs and redirects. |
| Integration intake | `backend/crates/modules/integrations/src/routes.rs:114` builds the inbound webhook URL on the operator-configured origin. |
| AI, billing and health | `backend/crates/shared/config/src/lib.rs:813` loads the AI origins from environment variables, `:230` does the same for Paddle, and `backend/crates/server/src/healthcheck.rs:30` selects the listener for the local probe. |

## Alternatives considered

| Option | Reason |
| --- | --- |
| Resolve before building or sending the request | A second lookup by the connector can yield different addresses. |
| Rewrite URLs with a checked IP | The URL hostname defines TLS identity and HTTP routing. |
| Keep public addresses from a mixed DNS answer | Rejecting the whole answer gives a clear failure for endpoints with conflicting public and private records. |
| Use a regular forward proxy for the guarded client | A hostname-based CONNECT hands upstream address selection to the proxy. |

## Consequences

**Positive**

- Each new connection uses the checked lookup result and preserves normal TLS verification.
- The same typed client protects saved tool URLs and dynamic media URLs.

**Costs**

- Mixed public/restricted DNS responses are rejected. Tenant HTTP tools must use the final HTTPS
  destination.

**Follow-ups**

- Apply and verify the independent egress controls in each production environment.
