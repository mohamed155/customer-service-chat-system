# Deployment Guide

## Bootstrap a Fresh Host

1. **Provision the VM** with Docker Engine 24+ and `docker compose` plugin installed.
2. **Clone the repository** and check out the target release tag.
3. **Create `.env.staging`** from `.env.staging.example` with real secrets. The backend uses two
   database roles (ADR-004 §3): set `DATABASE_URL` to the `app_runtime` role and
   `MIGRATION_DATABASE_URL` to the `app_owner` role (see
   [configuration](../configuration.md#database-roles)). Also export `APP_OWNER_PASSWORD` and
   `APP_RUNTIME_PASSWORD` (the same passwords) in the shell, or put them in the Compose `.env`, before
   step 5: the Postgres container creates the roles from them on first start.
4. **Create the node-exporter textfile collector directory:**

   ```bash
   sudo mkdir -p /var/lib/node_exporter/textfile_collector
   ```

5. **Start infrastructure services:**

   ```bash
   docker compose --profile observability -f infra/docker-compose.yml up -d
   ```

6. **Run initial migrations** (as `app_owner`, through `MIGRATION_DATABASE_URL`):

   ```bash
   docker compose -f infra/docker-compose.yml -f infra/docker-compose.staging.yml run --rm backend migrate
   ```

   The server never migrates on startup. `migrate` refuses to run without
   `MIGRATION_DATABASE_URL`.

7. **Start the full stack:**

   ```bash
   APP_RELEASE_SHA=<sha> docker compose --profile observability -f infra/docker-compose.yml -f infra/docker-compose.staging.yml up -d
   ```

8. **Verify:** the `/api/v1/health` and `/ready` endpoints respond, and the dashboard loads at the configured `PUBLIC_DASHBOARD_URL`.

> **Note:** Omitting `--profile observability` from the docker compose commands leaves the platform running with no metrics, dashboards, logs, or alerting.

## Promote a Release

Use `ops/deploy.sh <git-sha>` (see [contract](../../ops/deploy.sh)).

The script runs migrations before touching the running stack. If migrations fail, the old release stays live. If the new stack fails its readiness check within 120 seconds, the old release is restored.

For a release containing migration 0080, follow the
[HS256 cutover steps](operations.md#before-you-deploy-the-hs256-cutover). They require draining the
previous API release before migration and restoring a compatible schema before an image rollback.

Before migrating, it runs `infra/postgres/init/02-roles.sh` in the Postgres container. The script
is idempotent and makes sure `app_owner`, `app_runtime` and `app_platform` (the login-less owner of
the cross-tenant functions) exist with the right attributes and grants. It fails the deploy if the
container has no `APP_OWNER_PASSWORD` / `APP_RUNTIME_PASSWORD`. Migration 0067 needs `app_platform`,
so a host must run this step before it deploys that release (the script does it every time).

The release containing migration 0152 moves the audit chain tables to the `audit` schema
([ADR-025](../adr/0025-audit-chain-ownership.md)). Update the host checkout to the release before
deploying, so the deploy script runs the new `02-roles.sh`; otherwise the migration stops with a
message naming the script and the old release keeps running. A host migrated by hand runs the
script first. No data is rewritten, so there is nothing else to do. An image from before this
release cannot run `server audit verify` against the migrated database, so after a rollback the
nightly audit verification fails until the newer release is back.

## Run Modes

One image, one binary, four run modes selected with `APP_RUN_MODE` (see
[configuration](../configuration.md)): `api`, `gateway`, `worker`, `all` (the default). The deploy
script and the Compose stack run `all`. Splitting a deployment into separate `api`, `gateway` and
`worker` processes is supported by the code, with two conditions:

- **Don't split yet in production.** Realtime fan-out and agent presence are in-process (ADR-009
  RT1). With a split, an escalation, notification or AI reply produced by a `worker` process
  never reaches an SSE client connected to an `api` or `gateway` process, and each process starts
  with a warning that says so. Move fan-out to Redis first, then split.
- **Run exactly one `worker` per release** until the outbox workers are proven safe to run in
  parallel, and keep the `gateway` and `api` on separate hostnames so dashboard cookies are never
  sent to public endpoints (ADR-010 section 4).

A `gateway` process serves only the widget, integration-hook and WhatsApp-webhook routes. It has
no cookie sessions, no platform or tenant routes and no API docs. It can run without
`APP_AI_KEY_ENCRYPTION_KEY`. It still needs `APP_INTEGRATION_SECRETS_KEY` to verify channel webhook
signatures until the secrets still sealed under it have been moved to envelope encryption
(`server secrets reencrypt`, ADR-014). Every process, the gateway included, must have the same
`APP_SECRETS_ROOT_KEY`: the gateway holds only the integration key, so without the root key it
derives a different one and cannot unwrap the keys the other processes wrote.

The widget's public API lives at `/widget/v1/*` on the public host, next to the static widget
app under `/widget/*`. `infra/Caddyfile` sends `/widget/v1/*` to the backend as `/api/v1/widget/v1/*`
(the `@widget_api` block, which must stay above the static `@widget` block) and everything else under
`/widget` to the widget container. A host with its own proxy needs the same split, or the loader's
`GET /widget/v1/config` reaches the static server and fails.
`infra/caddy-routing.test.mjs` runs the real Caddy image in front of recording servers and checks these
routes (`/api`, `/ws`, `/widget/v1`, the static widget and the dashboard); CI runs it as `caddy-routing`.

## Production egress proxy

Place a transparent TCP egress proxy or gateway between the API/worker network and the public
Internet. Route public outbound TCP from these workloads through that gateway and deny direct
Internet egress in the surrounding network policy. Keep database, Redis, DNS and any other required
internal dependencies on separate, explicitly authorised routes. Restrict who can administer the
proxy and keep a default-deny rule for unsolicited connections.

- Permit TCP 443 to approved external destinations. Allow other ports only by explicit operator
  policy. Apply any destination allowlist to the actual upstream IP and, where the gateway supports
  it, to TLS SNI. Preserve the checked destination IP and pass TLS through.
- Deny the [outbound address policy ranges](../../backend/crates/shared/outbound/src/ip_policy.rs)
  at the gateway. Include RFC 1918, loopback, link-local, cloud metadata (IPv4 and IPv6), CGNAT,
  organisation-owned and VPC/service networks, including any publicly numbered internal networks.
  Apply the policy after address translation as well as before it where the network uses NAT64.
- Configure guarded traffic with network routes and policy. The guarded client ignores
  `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and platform forward-proxy settings because an ordinary
  CONNECT proxy can resolve the hostname independently. Fixed-endpoint clients retain their
  usual forward-proxy behaviour. The repository's Compose deployment does not provision this
  transparent egress gateway.
- Verify from the deployed workload network with a controlled public HTTPS fixture and an owned
  private fixture. Confirm the tool reaches the public fixture with valid TLS and that the
  gateway flow log records the expected destination IP. From a diagnostic workload under the same
  policy, check that public connections cannot bypass the gateway and that internal, CGNAT and
  metadata destination ranges are denied by the policy without contacting actual metadata
  services. Confirm normal database, Redis and DNS connectivity after enabling enforcement.
  Inspect flow logs for the policy verdict and address only, without recording URL paths,
  credentials or request bodies.

## Move an Existing Host to the Two Database Roles (once)

Hosts created before MOH-45 have tables owned by the bootstrap superuser, and the backend
connects as that superuser. Row-Level Security never applies to a superuser, so switch it over:

1. Back up first: `ops/backup.sh`.
2. Create the roles and hand the existing tables to `app_owner`. The script runs as the
   superuser inside the container. Pass the passwords if the container was created without them:

   ```bash
   docker compose -f infra/docker-compose.yml -f infra/docker-compose.staging.yml exec -T \
     -e ROLES_REQUIRED=1 -e APP_OWNER_PASSWORD -e APP_RUNTIME_PASSWORD \
     postgres bash -s < infra/postgres/init/02-roles.sh
   ```

3. In `.env.staging`, set `DATABASE_URL` to `app_runtime` and add `MIGRATION_DATABASE_URL` for
   `app_owner`.
4. Deploy as usual with `ops/deploy.sh <git-sha>`. Migration 0066 grants `app_runtime` its DML
   rights.

## Roll Back

Use `ops/rollback.sh <previous-git-sha>` (see [contract](../../ops/rollback.sh)).

### Rollback Limitation for Destructive Migrations (FR-024)

`ops/rollback.sh` **refuses by default** when it detects migration files between the two SHAs. Use `--force` only after confirming the migrations are backward-compatible (e.g., additive columns, new tables).

**The following changes cannot be reversed by rollback alone:**

| Change | Why it is destructive | What to do instead |
|---|---|---|
| `DROP COLUMN` | Data is lost when the column is dropped | Restore from backup (`docs/runbooks/backup-restore.md`) before deploying |
| `DELETE` or `TRUNCATE` | Referential data may be partially consumed by new code | Restore from backup |
| `ALTER COLUMN TYPE` with lossy cast | Values are truncated or converted irreversibly | Add a preserving column, migrate code, drop the old one |
| No-longer-satisfied `NOT NULL` | Old code cannot insert into the new constraint | Temporarily relax the constraint until old code is updated |

Before any deployment that includes a destructive migration, run a backup (`ops/backup.sh`) and document the rollback path in the release notes.

**Rolling back also removes newer protections.** An older image ignores settings it does not know. If it
predates AI guardrails, replies are not redacted; if it predates provider masking (migration `0147`),
text reaches the AI provider unmasked even for tenants that enabled `maskProviderInput`. Before such a
rollback, turn off AI replies for the affected tenants, or keep those tenants' traffic stopped.
