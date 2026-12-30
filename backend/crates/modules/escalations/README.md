# `escalations` module

The escalations module routes human handoffs to available team members, limits automatic load per agent, and keeps unassigned handoffs in a tenant queue.

## Responsibility

- Owns escalation records, skill catalogs, agent availability, routing capacity, assignment ranking, and queue draining.
- Does not own membership identity or conversation load; it asks `tenancy` for member eligibility and `conversations` for open and pending load.
- Does not enforce the capacity limit on an explicit manual claim. A manual claim updates the fairness timestamp so later automatic choices account for it.

## Public interface

### HTTP endpoints

| Method | Path | Permission | Purpose |
| -- | -- | -- | -- |
| `POST` | `/api/v1/tenant/conversations/{id}/escalate` | `conversations.manage` | Create and route or queue a handoff. |
| `GET` | `/api/v1/tenant/escalations/queue` | `conversations.view` | List queued handoffs. |
| `GET` | `/api/v1/tenant/escalations/sla` | `conversations.view` | SLA deadlines and state for active escalations; filter by `conversationIds`. |
| `GET` | `/api/v1/tenant/analytics/sla-breaches` | `analytics.view` | First-response and resolution SLA handoffs, breaches, and rates by UTC creation day and in total. |
| `POST` | `/api/v1/tenant/escalations/{id}/claim` | `conversations.manage` | Manually claim a queued handoff. |
| `GET`, `PUT` | `/api/v1/tenant/availability/me` | `conversations.manage` | Read or change the calling member's availability. |
| `GET` | `/api/v1/tenant/skills` | `members.view` | List tenant skills. |
| `POST` | `/api/v1/tenant/skills` | `members.view` | Create a tenant skill. |
| `PATCH`, `DELETE` | `/api/v1/tenant/skills/{id}` | `members.manage` | Rename or delete a tenant skill. |
| `PUT` | `/api/v1/tenant/members/{membershipId}/skills` | `members.manage` | Replace a member's skills. |
| `GET` | `/api/v1/tenant/routing/capacity` | `members.view` | Read the default, overrides, effective capacities, and current loads. |
| `GET` | `/api/v1/tenant/sla` | Active tenant membership | Read SLA targets and the pause option. |
| `PUT` | `/api/v1/tenant/sla` | `settings.manage` | Replace SLA settings for future handoffs. |
| `PUT` | `/api/v1/tenant/routing/capacity/default` | `members.manage` | Set the tenant's inherited capacity. An increase drains queued handoffs while agents have room. |
| `PUT` | `/api/v1/tenant/routing/capacity/agents/{membership_id}` | `members.manage` | Set an override from 0 through 200, or `null` to inherit. |
| `GET` | `/api/v1/tenant/events` | `conversations.view` | Stream tenant routing and conversation events. |

The full request, response, and error contract is in [`docs/api/openapi.json`](../../../../docs/api/openapi.json).

### Rust API for other modules

| Item | Purpose |
| -- | -- |
| `routing::route_new_escalation_in_tx` | Route a new handoff inside the caller's transaction. |
| `routing::claim_in_tx` | Claim a queued escalation inside the caller's transaction. |
| `routing::has_open_escalation` | Check whether a conversation already has an active escalation. |
| `events::process_escalation_outbox_once` | Apply one conversation status or assignment event to escalation state. |
| `presence::Runtime` | Register current presence and broadcast tenant-scoped SSE events. |
| `sla::breach_rate_periods` | Tenant-scoped SLA handoff and breach aggregates for analytics. |

**Lock order:** a unit of work that needs both takes the tenant routing lock
(`queries::take_tenant_routing_lock_in_tx`, or `lock_routing` on the `ai` port) before it locks or
writes a conversation or escalation row. The other order deadlocks against a claim.

## Owned tables

| Table | Tenant-scoped | Purpose |
| -- | -- | -- |
| `escalations` | Yes (`tenant_id`) | Queued, assigned, and closed handoffs. |
| `skills` | Yes (`tenant_id`) | Tenant skill catalog. |
| `agent_skills` | Yes (`tenant_id`) | Skill assignments to memberships. |
| `agent_availability` | Yes (`tenant_id`) | Availability, nullable capacity override, and last assignment time per membership. |
| `routing_settings` | Yes (`tenant_id`) | Tenant default routing capacity. |
| `sla_settings` | Yes (`tenant_id`) | Tenant SLA target durations and pause option. |
| `sla_breaches` | Yes (`tenant_id`) | Once-per-kind breach timestamps and identifiers. |

Migrations: `0035_agent_skills.sql`, `0036_agent_availability.sql`, `0037_escalations.sql`,
`0101_routing_capacity.sql`, and `0118_sla.sql`.

Tenant default capacity is 10 until configured, then ranges from 1 through 200. A member override is `NULL` to inherit or 0 through 200; zero disables automatic assignment. Capacity counts open and pending conversations assigned to the member.

SLA targets are optional whole seconds from 60 through 2,592,000. Each new handoff snapshots the
targets and pause option; changes never move an existing deadline. A member reply satisfies the
first-response target, and closing or resolving the conversation stops its resolution target.
When enabled, pending status pauses the clock until the conversation reopens. The breach worker
records each kind once and sends a notification request to the assignee and settings managers.

## Events

### Published

| Event type | When | Payload |
| -- | -- | -- |
| `notification.requested` | A handoff is queued or assigned. | Tenant, escalation, actor, optional target membership, and notification text. |
| `notification.resolved` | A queued escalation is assigned. | Tenant, escalation, and assigned membership. |
| `sla.breached` | An SLA deadline passes. | Tenant, escalation and conversation IDs, kind and timestamps. |
| SSE `escalation.assigned`, `escalation.queued`, `escalation.removed`, `availability.changed` | Routing or availability changes. | Versioned tenant event payloads. |

### Consumed

| Event type | From | What this module does |
| -- | -- | -- |
| `conversation.status_changed` | `conversations` | Close a handoff when its conversation closes; attempt to drain the queue when load is freed. |
| `conversation.assignment_changed` | `conversations` | Relabel the escalation assignment and attempt to drain the queue when the previous member loses load. |
| `conversation.human_reply` | `conversations` | Mark the first response target met. |

## Permissions

| Permission | Allows | Default roles |
| -- | -- | -- |
| `conversations.view` | View the escalation queue. | Owner, Admin, Manager, Agent, Viewer |
| `conversations.manage` | Escalate, claim, and change availability. | Owner, Admin, Manager, Agent |
| `members.view` | Read skills and routing capacity. | Owner, Admin, Manager |
| `members.manage` | Change skills and routing capacity. | Owner, Admin, Manager |

Audit records include escalation creation, assignment, claim and close; availability and skill changes; and `routing.capacity_changed`. Capacity audit details contain membership identifiers and old/new numeric values, never display names.

## Configuration

Tenant routing settings are stored in `routing_settings`; capacity defaults are not application
configuration. `SLA_SWEEP_INTERVAL_SECONDS` sets the breach sweep interval (default 15 seconds).

## Tests

Pure ranking tests live beside `queries.rs`. PostgreSQL-backed routing and API tests are in `backend/crates/server/tests/escalations.rs`; lock behavior is in `backend/crates/server/tests/escalation_routing_locks.rs`; RLS coverage is in `backend/crates/shared/db/tests/tenant_isolation.rs`. Run with a disposable database and Redis using `REQUIRE_DB_TESTS=1`.
