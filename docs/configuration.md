# Configuration Reference

Every environment variable the platform reads. Variables in the Required and
Optional sections are sourced from `backend/crates/shared/config/src/lib.rs`
(`AppConfig::from_env()`). Infrastructure and test-harness variables in later
sections are consumed by Docker Compose, deploy scripts, and test code
respectively — not by the Rust backend at runtime.

AI model prices are database configuration, not environment variables. The price book is empty
after deployment; see [enter AI model prices after deployment](runbooks/operations.md#0-enter-ai-model-prices-after-deployment).

---

## Conventions

`SLA_SWEEP_INTERVAL_SECONDS` controls the breach worker interval. It is read by the server at
startup and accepts 1 through 86,400 seconds; unset or invalid values default to 15 seconds.

- **Required** means the application **exits with an error** if the variable is
  missing. The only exception is the `test` environment, where
  `APP_AI_KEY_ENCRYPTION_KEY` may be omitted.
- **Secret** values are redacted from `Debug` output.
- **Generation** commands are given for secret values.
- All variables are read at process startup; none are hot-reloaded.

---

## Required (always)

| Variable | Purpose | Required | Default | Secret |
|----------|---------|----------|---------|--------|
| `DATABASE_URL` | PostgreSQL connection string the server uses. Must be the `app_runtime` role, never a superuser or the schema owner (see [Database roles](#database-roles)). Example: `postgres://app_runtime:pass@host:5432/db` | all environments | — | yes |
| `REDIS_URL` | Redis connection string (e.g. `redis://host:6379`) | all environments | — | yes |
| `APP_ENVIRONMENT` | Runtime environment: `production`, `staging`, `development`, or `test` | all environments | — | no |
| `CORS_ALLOWED_ORIGINS` | Comma-separated list of allowed CORS origins. Each must start with `http://` or `https://`. In production at least one origin is required. | all environments | — | no |
| `AUTH_SIGNING_KEYS` | The Ed25519 keys that sign and verify access tokens and MFA sign-in challenges (ADR-005 §2): a JSON array of `{"kid": "...", "private_key": "<base64 PKCS#8>"}` (signs and verifies) and `{"kid": "...", "public_key": "<base64url, 32 bytes>"}` (verifies only). The first entry with a `private_key` signs; every entry verifies. Make one with `server keygen [kid]`. `production` and `staging` refuse to start without a signing key; `development` and `test` generate one per process when it is unset (sessions then end at a restart). See [rotating the signing keys](runbooks/operations.md#12-rotate-the-session-signing-keys). | `production`, `staging` | generated in `development` and `test` | yes |
| `AUTH_ACCESS_TTL_SECONDS` | Lifetime of an access token, from 300 to 900. A value outside the range is ignored with a warning. | no | `600` | no |

### Database roles

The backend uses two PostgreSQL roles (ADR-004 §3), created by `infra/postgres/init/02-roles.sh`:

| Variable | Role | Read by | Secret |
|----------|------|---------|--------|
| `DATABASE_URL` | `app_runtime`: reads and writes rows only. No DDL, no `TRUNCATE`, owns nothing, `NOBYPASSRLS`, so Row-Level Security applies to it. | the server | yes |
| `MIGRATION_DATABASE_URL` | `app_owner`: owns the `public` schema and its tables. | `server migrate` only (also test setup) | yes |

A third role, `app_platform`, has no password and no `DATABASE_URL`: it cannot log in. It owns the
audited cross-tenant functions in the `xtenant` schema (see [Tenant Unit of Work](security/tenant-unit-of-work.md#the-audited-cross-tenant-path))
and has `BYPASSRLS`, so a function it owns keeps working once Row-Level Security is forced on a
table. `02-roles.sh` creates it, because only a superuser can grant `BYPASSRLS`. It also lets
`app_owner` switch to `app_platform` and `app_runtime` (`SET ROLE`, without inheriting their
privileges): migrations create the functions as `app_platform`, and tests check what `app_runtime`
can see. Migration 0067 fails with a clear message when the role is missing; on an existing
database run `just roles` (or the deployment runbook's role step) first.

A fourth role, `app_audit`, cannot log in and has no members. It owns the `audit` schema and the
audit chain tables, so neither the application nor a migration can rename or alter them
([ADR-025](adr/0025-audit-chain-ownership.md)). `02-roles.sh` creates it and must have run before
migration 0152; on an existing database run `just roles` (`ops/deploy.sh` does it).

The server never runs migrations on startup. Run them as a separate step, before starting a new
release: `cargo run -p server -- migrate` locally (or `sqlx migrate run --database-url
"$MIGRATION_DATABASE_URL"`), `docker compose … run --rm backend migrate` on a host (`ops/deploy.sh`
does it). `migrate` reads only `MIGRATION_DATABASE_URL` and refuses to fall back to `DATABASE_URL`.

**Generate AUTH_SIGNING_KEYS** (the private key goes to the secret store, never into the repository):

```bash
cargo run -q -p server -- keygen 2026-11   # prints [{"kid":"2026-11","private_key":"..."}]
```

The retired settings `AUTH_JWT_SECRET`, `AUTH_ACCEPT_HS256` and `AUTH_SESSION_TTL_SECONDS` are
ignored. Leaving them set has no effect on startup. Remove them from the deployment environment
after the [HS256 cutover](runbooks/operations.md#before-you-deploy-the-hs256-cutover).

---

## Required (non-test only)

| Variable | Purpose | Required | Default | Secret |
|----------|---------|----------|---------|--------|
| `APP_AI_KEY_ENCRYPTION_KEY` | Base64-encoded 32-byte AES-256-GCM key. It opens AI provider keys and tool credentials sealed before envelope encryption (ADR-014), and is the root key of envelope encryption when `APP_SECRETS_ROOT_KEY` is not set. | `production`, `staging`, `development`; optional in `test` | — | yes |

**Generate APP_AI_KEY_ENCRYPTION_KEY:**

```bash
openssl rand -base64 32
```

---

## Optional (with defaults)

| Variable | Purpose | Default | Secret |
|----------|---------|---------|--------|
| `PORT` | TCP port the HTTP server binds to | `8080` | no |
| `BIND_ADDRESS` | IP address to bind on | `0.0.0.0` | no |
| `LOG_FORMAT` | Log output format: `json` or `pretty`. In `production`/`staging` environments the default is `json`; in `development`/`test` it is `pretty`. | environment-dependent | no |
| `DB_MAX_CONNECTIONS` | Maximum database connection pool size | `10` | no |
| `DB_ACQUIRE_TIMEOUT_MS` | Milliseconds to wait for a database connection from the pool before timing out | `3000` | no |
| `READY_PROBE_TIMEOUT_MS` | Milliseconds each dependency (database, Redis, object storage) gets during the `/ready` probe. The three are checked at once, so `/ready` answers within about this time. The container health check (`server healthcheck`) waits for this plus 3 seconds; keep the Docker `timeout` above that. | `2000` | no |
| `SHUTDOWN_GRACE_SECONDS` | The shutdown period the platform allows. When the stop signal arrives `/ready` fails at once and the server keeps accepting for half of this value (at most 5 s) so a load balancer can stop routing to it; then it drains the requests in flight. It does not cap the drain: keep the orchestrator's own stop timeout above it. `0` means no delay. | `10` | no |
| `SMTP_URL` | SMTP connection string (e.g. `smtp://user:pass@smtp.example.com:587`). Unset disables email sending. | — | yes |
| `SMTP_FROM` | `From` address for outgoing emails. | — | no |
| `APP_EMAIL_UNSUBSCRIBE_KEYS` | Comma-separated `kid:secret` pairs; first signs and all verify. IDs must be unique and secrets at least 32 bytes. Required with SMTP. | — | yes |
| `APP_EMAIL_HOURLY_CAP` | Maximum immediate notification emails per member per hour (1–1000). | `20` | no |
| `APP_EMAIL_DIGEST_HOUR_UTC` | Daily digest hour in UTC (0–23). | `8` | no |
| `APP_EMAIL_DELIVERY_RETENTION_DAYS` | Retention for terminal delivery records, in days (at least 1). | `90` | no |
| `APP_EMAIL_UNSUBSCRIBE_TTL_DAYS` | Lifetime of unsubscribe links, in days (at least 1). | `180` | no |
| `SSE_REVALIDATE_SECS` | Seconds between tenant event stream authorization checks. Accepts integers from 5 to 300. | 15 | no |
| `PUBLIC_DASHBOARD_URL` | Public-facing dashboard URL used in emails and redirects. Must be `http://` or `https://`. Default is `https://dashboard.example.com` in `production`/`staging` and `http://localhost:4200` in `development`/`test`. | environment-dependent | no |
| `APP_RUN_MODE` | Which parts of the server this process runs: `api` (dashboard, platform and `/auth` routes, API docs), `gateway` (public widget, integration-hook and channel-webhook routes), `worker` (background workers and sweepers, no routes except probes) or `all`. Every mode serves `/health`, `/ready` and `/metrics`. An unknown value stops the process at startup. **Use `all` until realtime fan-out moves to Redis** (ADR-009 RT1): in a split deployment, events produced in one process are not delivered to clients connected to another. `gateway` doesn't load `APP_AI_KEY_ENCRYPTION_KEY`, so a gateway deployment doesn't need it. A blank or unknown value stops the process. | `all` | no |
| `APP_DOCS_ENABLED` | Serve Swagger UI (`/swagger-ui`) and OpenAPI spec (`/api-docs/openapi.json`). In non-production environments docs are **always served** regardless of this flag. In production the flag must be explicitly set to `true`. Accepts `1`, `true`, `yes`, `on`. | `false` | no |
| `APP_RATE_LIMIT_ENABLED` | Enable request rate limiting globally. Accepts boolean-like values. | `true` | no |
| `APP_RATE_LIMIT_LOGIN_MAX` | Maximum failed login attempts per window (per email+IP pair) | `10` | no |
| `APP_RATE_LIMIT_LOGIN_WINDOW_SECS` | Login rate-limit window in seconds | `60` | no |
| `LOGIN_LOCKOUT_THRESHOLD` | Consecutive account-wide password failures before a lock starts; minimum `3`. A successful login or password reset clears the count. | `5` | no |
| `LOGIN_LOCKOUT_BASE_SECS` | First lock duration in seconds; subsequent failed attempts after an expired lock double this delay up to `LOGIN_LOCKOUT_MAX_SECS`. | `60` | no |
| `LOGIN_LOCKOUT_MAX_SECS` | Maximum per-account lock duration in seconds. Must be at least `LOGIN_LOCKOUT_BASE_SECS`. | `900` | no |
| `LOGIN_LOCKOUT_RESET_AFTER_SECS` | Age after which a failure starts a new streak and resets the count. | `86400` | no |
| `APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_EMAIL_MAX` | Password reset link requests per normalized email per window | `3` | no |
| `APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_IP_MAX` | Password reset link requests per client IP per window | `20` | no |
| `APP_RATE_LIMIT_PASSWORD_RESET_IP_MAX` | Password reset redemption attempts per client IP per window | `20` | no |
| `APP_RATE_LIMIT_PASSWORD_RESET_WINDOW_SECS` | Window shared by the password recovery budgets, in seconds | `900` | no |
| `APP_RATE_LIMIT_MAX_OVERRIDE` | Maximum override value allowed in `tenant_rate_limit_overrides`. Rejects writes above this value. | `10000` | no |
| `APP_RATE_LIMIT_FAIL_MODE` | Behaviour when Redis is unreachable for rate-limiting: `auth_closed` (answer login attempts `503` with `Retry-After: 30`) or `open` (login is limited by each instance's own counter). Any other value behaves as `auth_closed`. Password recovery always fails closed when Redis is unavailable. | `auth_closed` | no |
| `APP_SECURITY_HEADERS_ENABLED` | Enable security response headers (`X-Content-Type-Options`, `Referrer-Policy`, `Strict-Transport-Security`, `X-Frame-Options`, CSP). | `true` | no |
| `APP_CSP_POLICY` | Content Security Policy sent on dashboard and API responses (`config::DEFAULT_CSP_POLICY`). `infra/Caddyfile` sends the same string with the dashboard document, and a test keeps the two equal. `'unsafe-inline'` is on `style-src` only, never on `script-src`. Trusted Types is required for scripts (`require-trusted-types-for 'script'`) and only Angular's two policies are allowed (MOH-170). | `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'; object-src 'none'; require-trusted-types-for 'script'; trusted-types angular angular#unsafe-bypass` | no |
| `APP_CSP_REPORT_ONLY` | Send `APP_CSP_POLICY` as `Content-Security-Policy-Report-Only` instead of enforcing it. The policy is enforced by default; set this to `true` only to trial a stricter candidate policy on one instance, because it turns enforcement off for that instance. The dashboard document's policy is set at the edge (`infra/Caddyfile`) and is not affected by this flag. | `false` | no |
| `APP_HSTS_MAX_AGE` | `max-age` value for `Strict-Transport-Security`. Set to `0` for local development (prevents browser pinning localhost to HTTPS). Default seconds equals 1 year. | `31536000` | no |
| `APP_TRACE_SAMPLE_RATIO` | Read by the backend but **no longer applied at the SDK** — every span is now exported so that FR-020's "an errored request's trace is always retained" can hold. The retention rate for non-errored traces is set by `OTEL_TAIL_SAMPLE_PERCENTAGE` on the collector. | `1.0` | no |
| `APP_TRUSTED_PROXY` | Must be `true` in staging/production (traffic arrives through Caddy which overwrites `X-Forwarded-For`). Must stay `false` in local development (nothing sanitises the header). Defaults to `false`. | `false` | no |
| `APP_PADDLE_API_BASE_URL` | Paddle API base URL. Override only for a trusted proxy or a test stand-in. | `https://api.paddle.com` | no |
| `APP_PADDLE_WEBHOOK_TOLERANCE_SECS` | Maximum age of a signed Paddle webhook timestamp. Values must be from 1 to 86400 seconds. | `300` | no |
| `APP_HTTP_PADDLE_CONNECT_TIMEOUT_MS` | Maximum time to establish a Paddle API connection. | `3000` | no |
| `APP_HTTP_PADDLE_REQUEST_TIMEOUT_MS` | Maximum total time for one Paddle API request. | `10000` | no |

Paddle credentials are process-specific. A `gateway` process reads only
`APP_PADDLE_WEBHOOK_SECRET` and never loads `APP_PADDLE_API_KEY`; without the webhook secret, the
Paddle webhook route is not mounted. `api` and `worker` processes require
`APP_PADDLE_API_KEY` and `APP_CHECKOUT_BASE_URL` together or neither. An `all` process requires
`APP_PADDLE_API_KEY`, `APP_PADDLE_WEBHOOK_SECRET` and `APP_CHECKOUT_BASE_URL` together or none.
Partial settings stop startup. The API key and webhook secret are secrets and must come from the
environment or secret store, never a checked-in file.

A locked user can wait for the configured lock interval and try again. If the owner did not make the
failed attempts, use **Forgot password**; redeeming the emailed reset link clears the lockout state
and unlocks the account. The login response stays the same generic sign-in error while locked.

### Outbound HTTP timeouts (per integration)

Every HTTP client the backend uses to call another system is built by the `outbound` crate with a
connect timeout, a total request timeout (the whole exchange, body included), no redirects unless
the integration needs them, and a `customer-service-platform/<version>` user agent. The timeouts
are set per integration. Each value is a whole number of milliseconds between `1` and `600000`, and
the connect timeout may not exceed the request timeout; the process refuses to start otherwise.

| Variable | Description | Default | Secret |
| -- | -- | -- | -- |
| `APP_HTTP_WHATSAPP_CONNECT_TIMEOUT_MS` | WhatsApp Graph API and media downloads: time to connect | `5000` | no |
| `APP_HTTP_WHATSAPP_REQUEST_TIMEOUT_MS` | WhatsApp: time for the whole call. Fixed Graph requests can follow up to three redirects. Media downloads can follow up to three redirects with a new guarded request per hop, within the same timeout. | `15000` | no |
| `APP_HTTP_AI_CONNECT_TIMEOUT_MS` | AI providers (OpenAI, Anthropic, Gemini): time to connect | `10000` | no |
| `APP_HTTP_AI_REQUEST_TIMEOUT_MS` | AI providers: time for the whole call, a streamed reply included | `60000` | no |
| `APP_HTTP_TOOLS_CONNECT_TIMEOUT_MS` | Tenant-registered tool endpoints: time to connect | `5000` | no |
| `APP_HTTP_TOOLS_REQUEST_TIMEOUT_MS` | Tenant-registered tool endpoints: time for the whole call. Never follows a redirect. | `15000` | no |
| `APP_HTTP_STORAGE_CONNECT_TIMEOUT_MS` | S3-compatible storage: time to connect | `5000` | no |
| `APP_HTTP_STORAGE_REQUEST_TIMEOUT_MS` | S3-compatible storage: time for one operation | `30000` | no |

A call that hits its timeout fails like any other transport error, so it counts toward that
integration's circuit breaker (`resilience`). Not covered by these settings, and left at their
vendor defaults: SMTP (`lettre`), the OTLP exporter and the Sentry transport.

---

## Optional (no default)

| Variable | Purpose | Secret |
|----------|---------|--------|
| `APP_AI_OPENAI_BASE_URL` | Override base URL for OpenAI API calls. Useful for proxies or mocks. | no |
| `APP_AI_ANTHROPIC_BASE_URL` | Override base URL for Anthropic API calls. | no |
| `APP_AI_GEMINI_BASE_URL` | Override base URL for Google Gemini API calls. | no |
| `APP_PADDLE_API_KEY` | Paddle server API key. Read by `api`, `worker` and configured `all` processes only. | yes |
| `APP_PADDLE_WEBHOOK_SECRET` | Paddle notification destination secret. Read by `gateway` and configured `all` processes only. | yes |
| `APP_CHECKOUT_BASE_URL` | HTTPS origin of the checkout page. Required with the API key in `api`/`worker`, and with both Paddle secrets in configured `all` mode. | no |
| `APP_INTEGRATION_SECRETS_KEY` | Base64-encoded 32-byte AES-256-GCM key. It opens integration secrets and webhook tokens sealed before envelope encryption (ADR-014). If set must decode to exactly 32 bytes. | yes |
| `APP_SECRETS_ROOT_KEY` | Base64-encoded 32-byte root key of envelope encryption (ADR-014): it wraps the per-tenant keys that wrap every new secret's data key. When unset, `APP_AI_KEY_ENCRYPTION_KEY`, then `APP_INTEGRATION_SECRETS_KEY`, is used. **Every process of a split deployment must have the same root key**; the `gateway` loads only the integration key, so set this explicitly there. | yes |
| `APP_SECRETS_ROOT_KEY_PREVIOUS` | The root key before a rotation, kept only to unwrap keys it still wraps until `server secrets rewrap-keks` has moved them. Unset outside a rotation. See the [runbook](runbooks/operations.md#7-rotate-secret-keys-and-move-secrets-to-envelope-encryption). | yes |
| `AUTH_MFA_REQUIRED` | `true` or `false`: whether every account must use a second factor. When on, a session without one is refused (`403`, code `mfa_enrolment_required`) everywhere except the profile, the MFA routes and sign-out, and sensitive actions (role changes, secret and credential changes, switching into a tenant, resetting someone's factor, replacing recovery codes) need a code proven in the last five minutes (`401`, code `mfa_step_up_required`). Default: `true` in `production` and `staging`, `false` in `development` and `test`. | no |
| `APP_OTLP_ENDPOINT` | OTLP/gRPC endpoint for exporting traces (e.g. `http://otel-collector:4317`). Unset disables trace export. | no |
| `APP_SENTRY_DSN` | Sentry DSN for error reporting. Unset disables Sentry capture. | yes |
| `APP_RELEASE_SHA` | Git SHA of the deployed release. Attached to Sentry events and trace metadata. | no |

**Generate APP_INTEGRATION_SECRETS_KEY:**

```bash
head -c 32 /dev/urandom | base64
```

---

## S3 configuration (all-or-none)

These variables must be set **together** or left **all unset**. A partial set
causes a startup error. When all are unset the server uses ephemeral in-memory
storage.
`APP_RUN_MODE=worker` requires shared S3-compatible storage and exits at startup if the
selected backend is in memory, including when S3 initialization falls back to in-memory storage.

| Variable | Purpose | Default | Secret |
|----------|---------|---------|--------|
| `APP_S3_ENDPOINT` | S3-compatible endpoint URL (e.g. `http://localhost:9000` for MinIO) | — | no |
| `APP_S3_REGION` | S3 region (e.g. `us-east-1`) | — | no |
| `APP_S3_BUCKET` | Bucket name. The bucket must exist before first upload; the application does not create it. | — | no |
| `APP_S3_ACCESS_KEY_ID` | S3 access key | — | yes |
| `APP_S3_SECRET_ACCESS_KEY` | S3 secret key | — | yes |
| `APP_S3_FORCE_PATH_STYLE` | Force path-style addressing (required for MinIO). | `true` | no |

The credentials need `s3:GetObject`, `s3:PutObject` and `s3:DeleteObject` on the bucket's objects and
`s3:ListBucket` on the bucket itself. `/ready` checks storage with a `HeadBucket` call, which S3
authorises with `s3:ListBucket`; credentials without it make `/ready` answer `503` although
uploads would work.

---

---

## Local development stack (not read by the backend)

Read by `infra/docker-compose.yml` and the scripts mounted into its containers. Defaults are
the dev values in `.env.example`. `just up` copies it to `.env` on first run and starts the stack with `--env-file .env`, so edit `.env`; `.env.example` documents every variable.

| Variable | Purpose | Default | Secret |
|----------|---------|---------|--------|
| `POSTGRES_DB`, `POSTGRES_USER`, `POSTGRES_PASSWORD` | Database and bootstrap superuser, read only when the Postgres volume is first created. | `customer_service`, `customer_service`, `customer_service_dev` | yes (password) |
| `APP_OWNER_PASSWORD` | Password of the `app_owner` role (owns the schema, runs migrations; `MIGRATION_DATABASE_URL`). Read on first volume creation by `infra/postgres/init/02-roles.sh`. When this or `APP_RUNTIME_PASSWORD` is empty, neither role is created. | `app_owner_dev` in `.env.example` | yes |
| `APP_RUNTIME_PASSWORD` | Password of the `app_runtime` role the backend connects as (`DATABASE_URL`): DML only, `NOBYPASSRLS`, owns nothing. | `app_runtime_dev` in `.env.example` | yes |
| `MINIO_ROOT_USER`, `MINIO_ROOT_PASSWORD` | MinIO root credentials, also used by the bucket bootstrap. | `minioadmin` | yes (password) |
| `POSTGRES_PORT`, `REDIS_PORT`, `MINIO_PORT`, `MINIO_CONSOLE_PORT`, `MAILPIT_SMTP_PORT`, `MAILPIT_UI_PORT` | Host ports (bound to `127.0.0.1`). Override when a default is taken. | `5432`, `6379`, `9000`, `9001`, `1025`, `8025` | no |

Avoid the dollar sign in these values: Compose expands it.

## Deployment-time variables (not read by the backend)

These variables are consumed by **infrastructure tooling** (Docker Compose,
Caddy, deploy scripts, Alertmanager) — not by the Rust backend.

| Variable | Purpose | Default | Where used |
|----------|---------|---------|------------|
| `APP_ALERT_WEBHOOK_URL` | Webhook URL Alertmanager sends alert notifications to. Substituted into `infra/alertmanager.yml.tmpl` by `sed` in `infra/alertmanager-entrypoint.sh` at container start (busybox is minimal and has no template-string substitution tool). **The container refuses to start if this is unset**, so a missing destination fails loudly rather than silently dropping every alert. | — | Alertmanager (`infra/alertmanager.yml.tmpl`) |
| `APP_DOMAIN` | Domain name used by Caddy for TLS and routing. Required in `infra/docker-compose.staging.yml`. | — | Caddy (`infra/Caddyfile`, `infra/docker-compose.staging.yml`) |
| `IMAGE_BASE` | Container image repository prefix. Read by deploy and rollback scripts. | `ghcr.io/mohamed155/customer-service-chat-system` | `ops/deploy.sh`, `ops/rollback.sh`, `infra/docker-compose.staging.yml` |
| `K6_BASE_URL` | Base URL the k6 load-test scripts target. **No default — scripts exit 2 if unset** (prevents accidentally pointing at production). Used by `loadtest/dashboard-read.js`, `loadtest/widget-conversation.js`, `loadtest/webhook-ingest.js`. | — | k6 load-test scripts |
| `LOADTEST_ALLOWED_HOSTS` | Comma-separated allowlist of hosts the load-test scripts may target. A `K6_BASE_URL` host outside it aborts the run. Used by the same three scripts. | — | k6 load-test scripts |
| `NODE_EXPORTER_TEXTFILE_DIR` | Directory where backup and audit verification write Prometheus textfile collector metrics. Must exist on the host. | `/var/lib/node_exporter/textfile_collector` | `ops/backup.sh`, `ops/verify-audit.sh` |
| `OTEL_TAIL_SAMPLE_PERCENTAGE` | Percentage (0–100) of non-errored traces the collector retains; errored traces are always retained regardless of this value. | `100` | OpenTelemetry collector (`infra/otel-collector-config.yaml` via `infra/docker-compose.yml`) |

---

## Test-only note

In the `test` environment `APP_AI_KEY_ENCRYPTION_KEY` may be omitted — the
encryption path is effectively disabled for test helpers. All other validation
rules (base64 decoding, 32-byte length) apply when the variable is set.

Platform tenant access is enforced in every environment. Tests that use a platform
account on a tenant route must sign in and start an access session first. The caller
can request 5–240 minutes when starting access. Omitting `durationMinutes` gives
60 minutes.

---

## Test-Harness Variables (not read by the running platform)

These variables are consumed **only by test code** — the running platform never
reads them. They control which test suites run and how failures are reported.

| Variable | Purpose | Default |
|----------|---------|---------|
| `REQUIRE_DB_TESTS` | Set to `1` to make database- and Redis-backed tests **fail** instead of silently skipping when the dependency is unreachable. **Required for any run whose result you intend to trust**; the CI gate sets it. | unset (tests self-skip) |
| `MIGRATION_DATABASE_URL` | Test setup that needs the schema owner (applying migrations, `TRUNCATE` between tests) uses it, through `db::testing`; the code under test uses `DATABASE_URL` (`app_runtime`). Required when `REQUIRE_DB_TESTS=1`; otherwise falls back to `DATABASE_URL`. | unset |
| `TEST_SUPERUSER_DATABASE_URL` | Tests only: the database superuser, used by `db::testing` to reset tables (`app_owner` cannot `TRUNCATE` the audit chain) and to simulate an attacker stronger than `app_owner`. Never set it on a deployed host. Required when `REQUIRE_DB_TESTS=1`. | unset |
| `TEST_DATABASE_URL` | PostgreSQL connection string for live-dep tests. Read by `crates/server/tests/live_deps.rs`. | unset (suite skips) |
| `TEST_REDIS_URL` | Redis connection string for live-dep tests. Read by `crates/server/tests/live_deps.rs`. | unset (suite skips) |
| `LIVE_AI_OPENAI_KEY` | API key to opt into live-provider tests in `crates/server/tests/ai.rs`. Never commit a real key. | unset (suite skips) |
| `LIVE_AI_OPENAI_MODEL` | Model name for live-provider tests (e.g. `gpt-4o`). Used alongside `LIVE_AI_OPENAI_KEY`. | unset (suite skips) |
