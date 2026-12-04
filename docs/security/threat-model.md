# Threat model (v1, STRIDE)

- **Version:** 1.0 (2026-11-07, MOH-18)
- **Scope:** the AI Customer Service Platform as built today plus the decisions in ADR-001 to
  ADR-015: backend modules, `api`/`gateway`/`worker` units, dashboard, widget, data stores,
  third-party providers and CI/CD.
- **Method:** STRIDE per module. For each threat: the controls, whether each control is
  **in place** or a **gap** (with the ADR row that tracks it), and an owner.
- **Review:** update this document when a spec changes a trust boundary, adds a module or an
  external integration, and at least once per quarter. Each spec's security section references
  the rows it affects (constitution Principle V).

## 1. Assets

| Asset | Why it matters |
| -- | -- |
| Tenant conversations, messages, attachments | Customer PII and business-confidential content; cross-tenant exposure is the worst-case failure |
| Customer profiles and channel identifiers | PII (names, emails, phone numbers) |
| Knowledge base documents and embeddings | Tenant-confidential; also an injection vector into the AI |
| Tenant secrets (AI keys, channel tokens, OAuth tokens, tool credentials) | Direct access to tenants' third-party accounts and spend |
| User credentials, sessions, API keys | Account takeover |
| Platform operator access | Can reach every tenant |
| Audit log | Accountability and incident forensics |
| AI spend and quotas | Direct financial loss for tenants and the platform |
| Availability of inbox and widget | Support channels must stay up |

## 2. Trust boundaries

```text
  Internet (untrusted)                       Our infrastructure                     Third parties
  ───────────────────                        ─────────────────                      ─────────────
  Host websites + widget  ──(B1)──▶  gateway ─┐
  Channel providers       ──(B2)──▶  (webhooks)│                                    AI providers
  (WhatsApp, Telegram)                         ├──▶ PostgreSQL (RLS) / Redis / S3 ──(B5)──▶ channels
  Dashboard users (browser)──(B3)──▶ api ──────┤                                    integrations
  Tenant servers (API keys)──(B3)──▶ api       └──▶ worker ──(B5)──────────────────▶ tenant URLs
  Platform operators       ──(B4)──▶ api (impersonation)                            KMS
  CI/CD, dependencies      ──(B6)──▶ build and release pipeline
```

B1 widget/public, B2 inbound webhooks, B3 authenticated API, B4 platform → tenant,
B5 outbound to third parties and tenant URLs (including the LLM, whose output is untrusted),
B6 supply chain.

## 3. Owners

Owners are roles until named people are assigned in `.github/CODEOWNERS` (ADR-015 L6).

| Owner | Covers |
| -- | -- |
| **Identity & Access** | `identity`, `authz`, `rbac`, `tenancy`, sessions, API keys |
| **Conversations** | `conversations`, `customers`, `escalations`, `feedback`, `notifications`, realtime |
| **Channels** | `widgets`, `whatsapp`, `telegram`, `gateway`, `email` |
| **AI Platform** | `ai`, `ai-providers`, `tools`, `knowledge`, `prompts` |
| **Platform Engineering** | data layer, async processing, `integrations`, `billing`, `audit`, `platform`, infra, CI/CD |
| **Frontend** | dashboard and widget apps |
| **Security lead** | this document, threat reviews, incident response |

## 4. STRIDE per module

Legend: **✓** control in place · **Gap** missing or partial (tracked where shown).

### 4.1 Identity and sessions (`identity`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Credential stuffing, password guessing | Argon2id; `(email, ip)` login throttle; account-wide exponential lockout; owner email alert; uniform error messages | ✓ both throttles, locked-account Argon2 work, generic responses, and lock/unlock audit (ADR-005 A7 resolved) · a second factor is mandatory when `AUTH_MFA_REQUIRED` is on (ADR-005 A6 resolved) | Identity & Access |
| S | Account enumeration via login timing | Dummy hash on unknown email | ✓ dummy and real hashes share one set of pinned parameters, with a test for it and a timing test (ADR-005 A3 resolved) | Identity & Access |
| S | Session theft via XSS | HttpOnly cookie, CSP, no tokens in JS storage | ✓ HttpOnly, no JS storage · ✓ CSP enforced (`script-src 'self'`, no inline script), checked in a browser against the built dashboard (MOH-38) | Identity & Access |
| T | Forged session token | Signed JWT | ✓ EdDSA + `kid`, only `alg = EdDSA` accepted (ADR-005 A1) · Gap: verify-only keys in other units (JWKS) | Identity & Access |
| R | User denies a login or sensitive action | Audit records for login, logout, role changes | ✓ | Identity & Access |
| I | Long-lived token replay after theft | Short access token + rotating refresh with reuse detection | ✓ 10-minute access tokens by default, rotating refresh tokens, and session revocation on refresh-token reuse outside the grace window (ADR-005 A2 resolved) | Identity & Access |
| D | Login floods exhausting memory (Argon2id) | Rate limits, login concurrency cap | ✓ rate limit · Gap: concurrency semaphore (ADR-005 consequences) | Identity & Access |
| E | CSRF on cookie-authenticated requests | `SameSite=Lax`, strict `Origin` check, custom header | ✓ cookie requests need an allowed `Origin`/`Referer` and the custom header; login and signup are checked too (ADR-005 A4 resolved) | Identity & Access |

Password recovery (MOH-94) addresses four risks:

- **Enumeration.** The request runs the same rate-limit and outbox steps for every valid email.
  Only the worker looks up account eligibility, after the response can be sent.
- **Token theft.** The database stores a hash of a 256-bit random token. The dashboard suppresses
  referrers for the reset link, and error reporting and access logs omit its credential.
- **Replay.** A token expires within 30 minutes. Issuance supersedes earlier tokens, and a
  transaction consumes the token and revokes the user's sessions. MFA enrollment stays in force.
- **Brute force and email flooding.** Separate budgets limit requests by normalized email and IP,
  and redemptions by IP. Password recovery returns `503` when its counter store is unavailable.

### 4.2 Tenancy and authorization (`tenancy`, `authz`, `rbac`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Forged `X-Tenant-ID` to enter another tenant | Server-side membership check on every request; 404 for invisible tenants | ✓ | Identity & Access |
| T | Row written into another tenant | Composite FKs; RLS `WITH CHECK` | ✓ all 47 tenant-to-tenant FKs are composite and validated (ADR-004 T3); ✓ RLS `WITH CHECK` on every tenant table (ADR-004 T1) | Platform Engineering |
| R | Untracked role or membership changes | Audit on role/membership changes | ✓ | Identity & Access |
| I | Cross-tenant read through a missed `WHERE tenant_id` | App-layer `TenantContext` + RLS (two layers) | ✓ two layers: forced RLS on every tenant table, and the app connects as `app_runtime`, which RLS applies to (ADR-004 T1/T2); a CI test fails if a tenant table lacks it | Platform Engineering |
| D | Noisy tenant starving others | Per-tenant rate limits, quotas, fair scheduling | Partial: rate limits ✓; fair job scheduling missing (ADR-007 Q2) | Platform Engineering |
| E | Privilege escalation via role names in code | Permission-based checks, declared per endpoint | ✓ (ADR-006) | Identity & Access |

### 4.3 Conversations and customers (`conversations`, `customers`, `escalations`, `feedback`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Agent acts as another agent | Actor from session, never from request body | ✓ | Conversations |
| T | Messages altered after the fact | Messages are append-only (no code path runs `UPDATE messages`) | ✓ | Conversations |
| R | Disputed assignment or resolution | Audit trail of assignment and status changes | ✓ | Conversations |
| I | IDOR on conversation or customer IDs | Tenant-scoped queries; endpoint isolation tests | ✓ per feature and the shared isolation harness (ADR-004 T5) | Conversations |
| I | Stale data of a previous tenant shown after switch | Tenant-scoped stores reset on switch | Gap to confirm: `NotificationsStore` (ADR-003 F2) | Frontend |
| D | Escalation storms overfill agents | Atomic conditional capacity update in routing (§11.1) | Verify: routing is load-based under per-tenant advisory locks; confirm with a concurrency test | Conversations |
| E | Agent reads conversations outside their scope | Policy layer (assigned-only unless Manager) | See ADR-006 current-state table | Identity & Access |
| I | Erased customer content remains in operational tables or exported objects | Tenant-scoped, resumable erasure with export expiry and access checks | MOH-103 covers attributed records and objects. Historical audit and backups follow retention policy (ADR-020). | Identity & Access |

### 4.4 Widget and public gateway (`widgets`, future `gateway`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Visitor impersonates another customer to read history | Hashed anonymous session tokens; identity-verification HMAC for logged-in customers | ✓ anonymous sessions · Gap: identity verification HMAC (architecture §6.3) | Channels |
| S | Widget embedded on unauthorised sites | Per-widget allowed origins | ✓ | Channels |
| T | Host page script tampers with the chat | Conversation in a cross-origin iframe; launcher in Shadow DOM | ✓ iframe · Gap: iframe `sandbox`, launcher Shadow DOM (ADR-011 W1/W3) | Frontend |
| I | Host page script reads session token or messages | Token stored on the widget origin only | ✓ (ADR-011 W5) | Frontend |
| D | Spam or floods from public endpoints | Rate limits per widget, visitor and IP; bot challenge escalation | ✓ rate limits · ✓ gateway run mode (ADR-010 G1) · Gap: separate deployment of it, bot challenge | Channels |
| E | Public request reaches internal endpoint | Separate routers per unit | ✓ `gateway` and `api` run modes mount disjoint route sets, tested (ADR-010 G1) · Gap: deployment still runs `all` until realtime fan-out is shared (ADR-009 RT1) | Platform Engineering |

### 4.5 Channels (`whatsapp`, `telegram`, `email`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Forged webhook deliveries | HMAC signature verification, constant-time compare | ✓ WhatsApp | Channels |
| T | Replayed webhook | Timestamp window; dedupe by provider message ID | ✓ dedupe | Channels |
| R | Disputed delivery | Delivery status lifecycle stored (sent/delivered/read/failed) | ✓ | Channels |
| I | Media fetched from attacker URLs | Media URL obtained from Graph, then downloaded through the outbound guard | ✓ provider API and guarded download | Channels |
| D | Webhook storm overwhelming the API; WhatsApp Cloud API down or slow | Fast ACK + async processing; gateway isolation; circuit breaker and bulkhead on outbound calls | ✓ async · ✓ outbound circuit breaker and bulkhead for sending and media (MOH-40): while the circuit is open the workers leave messages queued and send them after recovery · Gap: gateway unit (ADR-010); SMTP invitation mail has no breaker | Channels |
| E | Channel token used beyond its tenant | Tokens encrypted with tenant-scoped AAD | ✓ AAD · Gap: envelope encryption (ADR-014 E1) | Platform Engineering |

### 4.6 AI runtime and providers (`ai`, `ai-providers`, `prompts`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Prompt injection makes the model claim to be staff or system | Instruction hierarchy; untrusted content delimited | ✓ | AI Platform |
| T | Published prompt changed silently | Immutable prompt versions | ✓ | AI Platform |
| R | Can't explain an AI answer | Turn record: provider, model, prompt version, usage, tool calls, citations | ✓ | AI Platform |
| I | Model leaks another tenant's data | Tenant-scoped retrieval only; no secrets in context; output filters | ✓ tenant-scoped retrieval and RLS on the vector tables (ADR-004 T1) | AI Platform |
| D | Runaway token spend or provider outage | Per-tenant plan allowances; circuit breakers; fallback; safe escalation | ✓ billing enforcement and fallback/escalation · ✓ per-provider circuit breaker and bulkhead for chat and embeddings (MOH-40): an open circuit skips to the next provider or escalates to a human, and state and trips are in the metrics and the platform health view · Gap: breaker settings are constants, not configuration; breaker state is per process | AI Platform |
| E | Model output treated as trusted commands | Tools are the only actions; server-side validation and authz | ✓ (see 4.7) | AI Platform |

### 4.7 Tools (`tools`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Tool call executed as a more privileged user | Required permission per tool, checked server-side | ✓ | AI Platform |
| T | LLM-crafted arguments reach other tenants' IDs | JSON Schema validation; IDs re-checked against tenant scope | ✓ | AI Platform |
| R | Disputed tool execution | `tool.executed` audit; approval records | ✓ | AI Platform |
| I | HTTP tool exfiltrates to attacker URL or hits internal network (SSRF) | HTTPS only, checked addresses handed to the connector, restricted address policy, redirects disabled | ✓ outbound guard · Production proxy is a deployment control | AI Platform |
| D | Tool loops | Max iterations and total time per turn | ✓ | AI Platform |
| E | Irreversible action without consent | Approval policy; irreversible tools need approval unless tenant opts in | ✓ | AI Platform |

### 4.8 Knowledge base (`knowledge`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | — | Uploads tied to authenticated tenant users | ✓ | AI Platform |
| T | Poisoned document injects instructions | Retrieved text delimited as untrusted; red-team eval set | ✓ delimiting · Gap: red-team set in CI (§10.5) | AI Platform |
| R | Unknown publisher of a harmful answer | Draft → published lifecycle with audit | ✓ | AI Platform |
| I | Unpublished or other-tenant chunks retrieved | `status = 'published'` + tenant filter in retrieval | ✓ tenant filter and RLS (ADR-004 T1) | AI Platform |
| D | Huge or malicious files exhaust workers | Size limits; per-tenant ingestion caps; AV scan + quarantine | Partial: size limits ✓; AV scan, quarantine and fair scheduling missing (§7.4, ADR-007) | AI Platform |
| E | Malicious file exploits a parser | Magic-byte detection; parsing in worker, not API | Partial | AI Platform |

### 4.9 Integrations and secrets (`integrations`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Forged integration callbacks | Signed callbacks (constant-time compare) / OAuth state | ✓ inbound webhook signature check | Platform Engineering |
| T | Ciphertext moved between tenants | AES-GCM with tenant-scoped AAD | ✓ (ADR-014 E3) | Platform Engineering |
| R | Untracked connect/disconnect | Integration event log + audit | ✓ | Platform Engineering |
| I | Database leak exposes tenant secrets | Envelope encryption with KMS-held root key | **Gap (high)**: single static env key per secret type, no rotation (ADR-014 E1) | Platform Engineering |
| D | Third-party outage cascades | Timeouts, circuit breakers, health status | ✓ health status · Gap: no circuit breakers (§15) | Platform Engineering |
| E | Secrets returned to the dashboard | Write-only secrets, masked hints | ✓ | Platform Engineering |

### 4.10 Async processing and realtime (outbox, workers, SSE)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Forged events injected into the queue | Only server code writes outbox/jobs; DB credentials restricted | ✓ | Platform Engineering |
| T | Job payload tenant ID tampered | Payload from trusted producers; worker re-establishes tenant context + RLS | ✓ the consumer re-establishes the tenant and RLS applies (ADR-004 T1) | Platform Engineering |
| R | Lost history of processed events | Mark dispatched, keep for retention window | Gap: rows deleted after processing (ADR-007 Q3) | Platform Engineering |
| I | SSE stream receives another tenant's events | Tenant-scoped channels from server-side context | ✓ | Conversations |
| I | Stream stays open after logout or revocation | Close stream on revocation | ✓ Redis hints and periodic authorization checks (ADR-009 RT3, ADR-005 A8) | Conversations |
| D | Duplicate or stuck jobs | Leases, retries with jitter, dead letters, inbox dedupe | Partial (ADR-007 Q2–Q5) | Platform Engineering |
| E | — | Workers use the same least-privilege DB role as the API | ✓ same least-privilege `app_runtime` role as the API (ADR-004 T2) | Platform Engineering |

### 4.11 Platform operations and audit (`platform`, `audit`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Operator acts in a tenant without trace | Sign-in-bound access sessions with a reason, time limit, visible banner, and tenant-visible audit linkage | ✓ enforced on tenant routes (MOH-97, ADR-006 §3) | Identity & Access |
| T | Audit rows altered or deleted | Append-only table, no UPDATE/DELETE grants, SHA-256 hash chain | ✓ append-only trigger · Gap: no hash chain; grants depend on the DB role split (ADR-004 T2) | Platform Engineering |
| R | Operator denies an action | `actor` + `on_behalf_of_tenant` on every audited action | ✓ | Platform Engineering |
| I | Operators see more than they need | Separate platform permissions per role | ✓ (ADR-006) | Identity & Access |
| D | — | — | — | — |
| E | Compromised platform account reaches all tenants | Mandatory MFA for platform users; least privilege | ✓ a second factor is mandatory for every account when `AUTH_MFA_REQUIRED` is on (default in production and staging). When it is on, sensitive actions require step-up with a factor proven in the last five minutes (ADR-005 A6) | Identity & Access |

### 4.12 Billing (`billing`)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Forged payment-provider webhooks | Signature verification | Verify when payment provider is integrated | Platform Engineering |
| T | Usage counts manipulated | Usage metered server-side per AI turn | ✓ | Platform Engineering |
| R | Disputed charges | Usage events kept and aggregated | ✓ | Platform Engineering |
| I | Billing data of other tenants | Tenant-scoped queries | ✓ · Gap: RLS | Platform Engineering |
| D | Quota bypass causing runaway cost | Quotas enforced before AI turns | ✓ | Platform Engineering |
| E | Tenant raises own plan limits | Plan changes require `billing.manage` + platform side | ✓ | Platform Engineering |

### 4.13 Web clients (dashboard, widget)

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Clickjacking or framing of the dashboard | HSTS, `X-Frame-Options` / `frame-ancestors` | ✓ `X-Frame-Options` (033) | Frontend |
| T | XSS via message or knowledge content | Angular escaping; no `bypassSecurityTrust*` or `[innerHTML]` without review (lint); CSP; Trusted Types | ✓ escaping · ✓ CSP enforced at the edge and by default in the API (MOH-38) · ✓ Trusted Types enforced for the dashboard, the `html-safety` lint rule flags new HTML sinks, the server sanitises article bodies on write (MOH-170) | Frontend |
| R | — | — | — | — |
| I | Tokens or tenant data in `localStorage` | Cookies only for tokens; only theme and last tenant summary persisted | ✓ dashboard | Frontend |
| D | — | — | — | — |
| E | UI-only permission checks | Guards are UX; server enforces | ✓ | Frontend |

### 4.14 Infrastructure, CI/CD and supply chain

| STRIDE | Threat | Controls | Status | Owner |
| -- | -- | -- | -- | -- |
| S | Compromised GitHub Action or dependency | Actions pinned by SHA; lockfiles; `cargo audit`; secret scanning; read-only workflow tokens | ✓ every `uses:` pinned to a full commit SHA with the tag in a comment, each SHA checked against its upstream tag (MOH-39); Dependabot updates the SHAs weekly; the `workflow-pinning` CI job (`.github/scripts/check-workflows.mjs`) fails on an unpinned action or a workflow without top-level `permissions:`; every workflow defaults to `contents: read` and only the `release` job gets `packages: write`; lockfiles, `cargo audit`, secret scan · Gap: CI service images (`redis:7-alpine`, `pgvector/pgvector:pg16`) are pinned by tag, not digest; `gitleaks` is downloaded without a checksum and `cargo-audit` is installed unpinned in `backend.yml`; no `cargo-deny` (ADR-002 S4) | Platform Engineering |
| T | Tampered release image | SHA-tagged images, release manifest | ✓ (033) · Gap: image signing, SBOM | Platform Engineering |
| R | Unknown change to production | Releases from CI only, manifest of deployed SHA | ✓ | Platform Engineering |
| I | Secrets in repo or logs | gitleaks secret scan; log redaction; `.env*` ignored | ✓ | Platform Engineering |
| D | Loss of database | PITR, daily snapshots, restore drills | ✓ backup/restore scripts (033) | Platform Engineering |
| E | App DB user can run DDL / bypass RLS | Separate migration and runtime roles | ✓ separate migration and runtime roles; confirm staging and production follow the runbook (ADR-004 T2) | Platform Engineering |

## 5. Top risks (ranked)

| # | Risk | Rows | Tracking |
| -- | -- | -- | -- |
| 1 | Cross-tenant data exposure through a single missed filter. **Mitigated:** forced Row-Level Security covers every table with a `tenant_id` for the non-owner, non-bypass `app_runtime` role, and all 47 tenant-to-tenant foreign keys are validated composite constraints; the audited `xtenant` functions are the only cross-tenant path and CI checks RLS configuration and foreign-key shape. Residual: staging and production role setup is unverified from the repository | 4.2 I, 4.14 E | ADR-004 T1, T2, T3 and T5 resolved · [MOH-31](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-31) (RLS), [MOH-23](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-23) (DB roles) |
| 2 | Internal error text (including database errors) returned to clients. **Resolved:** every 5xx from `ApiError::internal_error` returns a fixed message, the `internal_error` code and the `request_id`; the failed step is logged once with the request ID and tenant ID (with the error text when the handler passes it to `internal_error_from`, otherwise in the handler's own log line within the same request span), and a compile-time signature plus a source-scan test stop new leaks. Residual: the log holds the underlying error text, so log access stays restricted | all API modules | ADR-012 A1 resolved · [MOH-32](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-32) |
| 3 | Tenant secrets under one static key per type, with no rotation or crypto-shredding. **Mitigated:** every new secret has its own data key under a per-tenant key under a root key; a verified job moves earlier rows; rotation re-wraps keys; deleting a tenant destroys its key. Residual: the root key is held by the environment (`LocalKms`) until a cloud KMS adapter is written, and the earlier single-key read path stays until the job has run everywhere | 4.9 I | ADR-014 E5, E6 · [MOH-33](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-33) |
| 4 | Platform accounts without MFA. **Mitigated:** a second factor (TOTP, recovery codes) is mandatory for every account when `AUTH_MFA_REQUIRED` is on (default in production and staging), sensitive actions need a code from the last five minutes, and a factor reset ends the user's sessions and is audited; the dashboard has the screens. Residual: no email on enrolment or reset; no daily cap on repeated lockouts; WebAuthn (M2) is separate | 4.11 E | ADR-005 A6 · [MOH-34](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-34) |
| 5 | Account enumeration through login timing. **Resolved:** the dummy hash and real hashes use the same pinned parameters and a login does the same work for a known and an unknown email; tests fail on a mismatch or a timing gap. Residual: the signup and invitation-accept endpoints answer 409 for an email that already has an account, which is a different, token- or signup-gated signal | 4.1 S | ADR-005 A3 resolved · [MOH-35](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-35) |
| 6 | CSRF gaps (missing `Origin` allowed, login unchecked). **Resolved:** a state-changing request authenticated by the session cookie must name an allowed origin and carry a custom header, and login and signup get the same check with no session needed. Residual: `SameSite=Lax` is still the first line of defence for GET-based state changes, of which there are none by convention | 4.1 E | ADR-005 A4 resolved · [MOH-36](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-36) |
| 7 | Public and internal traffic share one process and router. **Mitigated in code:** run modes `api`, `gateway`, `worker` and `all` with disjoint route sets and workers split out. Residual: the default and the deployed topology are still `all`, because realtime fan-out and presence are in-process (ADR-009 RT1), so the isolation is available but not yet in use | 4.4 D/E | ADR-010 G1 resolved in code · [MOH-37](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-37) |
| 8 | CSP enforced since MOH-38 (it was `report-only` by default in the API, and the dashboard's two inline scripts would have been blocked at the edge: fixed, with a browser test that now visits every dashboard route under the enforced policy and fails on any violation; the same walk against a real backend found none, and there is no report endpoint, so a field violation would only show in a user's console); GitHub Actions pinned by commit SHA since MOH-39 (checked in CI, workflow tokens read-only by default); circuit breakers and bulkheads for the AI providers and WhatsApp since MOH-40 (tenant HTTP tools and SMTP not covered) | 4.1 S, 4.5 D, 4.6 D, 4.13 T, 4.14 S | CSP [MOH-38](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-38) · Actions SHA pinning [MOH-39](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-39) · circuit breakers [MOH-40](https://linear.app/mohamed-ahmed-ramadan/issue/MOH-40) |

Each risk should become a Linear issue with an owner and target date; this table links them once
created. All eight risks are filed.

## Outbound request protection

The [shared outbound client](../../backend/crates/shared/outbound/src/lib.rs) protects tenant HTTP
tools and downloads of media URLs returned by the WhatsApp Graph API. HTTPS is required. A domain
lookup happens inside the connector, which receives only the addresses returned by the checked
lookup. Any restricted answer rejects the whole set. A restricted IP literal is rejected before
the request is built. Hostnames remain in the request for TLS and HTTP. Automatic redirects and implicit forward proxies are disabled for guarded clients.

The [address policy](../../backend/crates/shared/outbound/src/ip_policy.rs) blocks private, loopback,
link-local, metadata, CGNAT, multicast, and other special-use ranges. IPv4-mapped IPv6, the
well-known NAT64 prefix, and 6to4 use the embedded IPv4 address. Teredo, local-use NAT64, and the
rest of non-global-unicast IPv6 are restricted. The policy also blocks the full IPv4
`192.0.0.0/24` and IPv6 `2001::/23` assignments, including their protocol anycast exceptions.
See the [IANA IPv4](https://www.iana.org/assignments/iana-ipv4-special-registry/iana-ipv4-special-registry.xhtml)
and [IANA IPv6](https://www.iana.org/assignments/iana-ipv6-special-registry/iana-ipv6-special-registry.xhtml)
special-purpose registries.

| Surface | Destination ownership and treatment |
| --- | --- |
| Tenant HTTP tools | Tenant sets `endpointUrl`. Create and update give early feedback, and execution uses the guarded client. |
| Integrations | `webhook_url` is an inbound URL issued by the application using the operator's public origin. Connection fields are configuration and credentials, with no server-side delivery to tenant callback URLs. |
| WhatsApp | The Graph API origin is fixed. The media download uses the guarded client because Graph supplies its destination at runtime. Up to three provider media redirects are handled as separate guarded requests. Authorization is stripped across origins. |
| AI chat and embeddings | Tenants supply provider credentials and choose a provider or model. The OpenAI, Anthropic and Gemini origins are fixed defaults or `APP_AI_*_BASE_URL` operator overrides. |
| Paddle | The API origin comes from operator configuration. The checkout URL is returned to the browser after an operator-configured origin check. |
| Other operator destinations | S3-compatible storage, SMTP, telemetry, deployment alerts and dependencies are operator configured. The container healthcheck uses the operator's local listener. |
| Customer and dashboard links | Knowledge links, widget origins and browser navigation do not trigger backend fetches. |

Network routing can expose organisation-owned addresses that look public to an IP policy.
Production must apply the independent [egress proxy controls](../runbooks/deployment.md#production-egress-proxy).
