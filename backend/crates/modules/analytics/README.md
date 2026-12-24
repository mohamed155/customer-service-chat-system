# `analytics` module

Tenant analytics reads operational data with tenant-scoped live aggregation queries. It owns no
tables or rollups; the selected date range follows the summary and timeseries endpoints (inclusive
UTC dates, up to 366 days), and channel filtering applies to those existing endpoints.

## Public HTTP interface

| Method | Path | Permission | Purpose |
| -- | -- | -- | -- |
| `GET` | `/api/v1/tenant/analytics/summary` | `analytics.view` | Headline measures and channel breakdown for a date range. |
| `GET` | `/api/v1/tenant/analytics/timeseries` | `analytics.view` | Zero-filled daily series for the selected range. |
| `GET` | `/api/v1/tenant/analytics/sla-breaches` | `analytics.view` | Daily and total first-response and resolution SLA handoffs, breaches, and rates. The `escalations` module owns and serves this aggregate. |

SLA rates group enabled targets by escalation creation date. A rate is null when its period has no
handoffs with that target enabled. SLA analytics uses all channels; the existing channel selector
does not alter its denominator.

## Data access

Summary and timeseries use read-only, tenant-scoped SQL under the tenant Unit of Work. They are
live queries with no cache or rollup. SLA queries are delegated to the public
`escalations::sla::breach_rate_periods` interface so analytics does not query escalation-owned
tables for this measure.
