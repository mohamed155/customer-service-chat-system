//! OpenAPI route-coverage enforcement (US3, FR-015, SC-001, T034).
//!
//! Two assertions, both loading the documented `OpenApi` from the
//! production router (via `server::router::documented_openapi`):
//!
//! 1. **Coverage gate (T034)** — every operation in the contract inventory
//!    (`specs/016-backend-swagger-docs/contracts/openapi-coverage.md`) is
//!    present in the router-derived document, and nothing extra is
//!    documented. The contract inventory is the proxy for "routes the app
//!    actually serves": if a route is registered with `.route()` instead
//!    of `routes!()` in `router.rs`, its `#[utoipa::path]` annotation is
//!    not picked up and the path will be missing from the doc, causing
//!    this test to fail and name the offender. Combined with T035's
//!    migration to `routes!()` everywhere, this gives the structural
//!    "no undocumented route" guarantee (FR-015) without runtime
//!    router-introspection (which axum 0.8 does not expose).
//!
//! 2. **Test-route leak guard (T027)** — no path under `/test/...` or
//!    `/test-...` appears in the published document (FR-004). Test routes
//!    are closures, not function paths, so they cannot use the `routes!()`
//!    co-registration macro and stay on the plain `.route()` passthrough —
//!    they register in the live `Router` only and never in the documented
//!    `OpenApi`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a failed unwrap is the failed test

use server::router::documented_openapi;
use std::collections::BTreeSet;

type Method = String;
type Path = String;

fn documented_set() -> BTreeSet<(Method, Path)> {
    let doc = documented_openapi(false);
    let json = serde_json::to_value(doc).unwrap();
    let mut set = BTreeSet::new();
    for (path, ops) in json["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            set.insert((method.to_ascii_uppercase(), path.clone()));
        }
    }
    set
}

/// Authoritative inventory of every non-test endpoint the OpenAPI
/// document MUST cover. Mirrors
/// `specs/016-backend-swagger-docs/contracts/openapi-coverage.md`.
///
/// When the contract grows, this list grows; the test fails if the doc
/// drifts in either direction (missing or extra).
const EXPECTED: &[(&str, &str)] = &[
    // Public (auth, invitations)
    ("POST", "/auth/login"),
    ("POST", "/auth/logout"),
    ("POST", "/auth/refresh"),
    ("POST", "/auth/password/forgot"),
    ("POST", "/auth/password/reset"),
    ("POST", "/auth/mfa/verify"),
    ("POST", "/auth/signup"),
    ("GET", "/invitations/{token}"),
    ("POST", "/invitations/{token}/accept"),
    // Authenticated (identity)
    ("GET", "/me"),
    ("POST", "/auth/mfa/enrol"),
    ("POST", "/auth/mfa/enrol/confirm"),
    ("GET", "/auth/mfa/status"),
    ("POST", "/auth/mfa/step-up"),
    ("POST", "/auth/mfa/recovery-codes"),
    // Platform tenants
    ("GET", "/platform/tenants"),
    ("POST", "/platform/tenants"),
    ("GET", "/platform/tenants/{id}"),
    ("PATCH", "/platform/tenants/{id}"),
    ("POST", "/platform/tenants/{id}/switch"),
    ("GET", "/platform/access-session"),
    ("POST", "/platform/access-session/end"),
    ("POST", "/platform/users/{id}/mfa/reset"),
    // Platform AI
    ("GET", "/platform/ai/config"),
    ("PUT", "/platform/ai/config"),
    ("GET", "/platform/ai/prices"),
    ("POST", "/platform/ai/prices"),
    ("PUT", "/platform/ai/credentials/{provider}"),
    ("DELETE", "/platform/ai/credentials/{provider}"),
    ("POST", "/platform/ai/config/test"),
    // Tenant profile
    ("GET", "/tenant"),
    // Retention policy and safe run history
    ("GET", "/tenant/retention"),
    ("PUT", "/tenant/retention"),
    ("DELETE", "/tenant/retention/pending/{changeId}"),
    ("GET", "/tenant/retention/runs"),
    // Customers
    ("GET", "/tenant/customers"),
    ("POST", "/tenant/customers"),
    ("GET", "/tenant/customers/{id}"),
    ("PATCH", "/tenant/customers/{id}"),
    ("GET", "/tenant/customers/{id}/conversations"),
    ("POST", "/tenant/customers/{id}/export"),
    ("POST", "/tenant/customers/{id}/erase"),
    ("PUT", "/tenant/customers/{id}/legal-hold"),
    (
        "GET",
        "/tenant/customers/{id}/privacy-requests/{request_id}",
    ),
    ("GET", "/tenant/customers/{id}/export/{request_id}/download"),
    // Conversations
    ("GET", "/tenant/conversations"),
    ("POST", "/tenant/conversations"),
    ("GET", "/tenant/conversations/{id}"),
    ("PATCH", "/tenant/conversations/{id}"),
    ("PUT", "/tenant/conversations/{id}/legal-hold"),
    ("GET", "/tenant/conversations/{id}/messages"),
    ("POST", "/tenant/conversations/{id}/messages"),
    // Realtime + escalations
    ("GET", "/tenant/events"),
    ("POST", "/tenant/conversations/{id}/escalate"),
    ("GET", "/tenant/escalations/queue"),
    ("GET", "/tenant/escalations/sla"),
    ("POST", "/tenant/escalations/{id}/claim"),
    ("GET", "/tenant/routing/capacity"),
    ("PUT", "/tenant/routing/capacity/default"),
    ("PUT", "/tenant/routing/capacity/agents/{membership_id}"),
    ("GET", "/tenant/sla"),
    ("PUT", "/tenant/sla"),
    // Availability + skills
    ("GET", "/tenant/availability/me"),
    ("PUT", "/tenant/availability/me"),
    ("GET", "/tenant/skills"),
    ("POST", "/tenant/skills"),
    ("PATCH", "/tenant/skills/{id}"),
    ("DELETE", "/tenant/skills/{id}"),
    // Members + invitations (tenant)
    ("GET", "/tenant/members"),
    ("PATCH", "/tenant/members/{id}"),
    ("POST", "/tenant/members/{id}/mfa/reset"),
    ("PUT", "/tenant/members/{membershipId}/skills"),
    ("GET", "/tenant/members/invitations"),
    ("POST", "/tenant/members/invitations"),
    ("GET", "/tenant/members/invitations/{id}/delivery"),
    ("DELETE", "/tenant/members/invitations/{id}"),
    // Tenant AI
    ("GET", "/tenant/ai/config"),
    ("PUT", "/tenant/ai/config"),
    ("DELETE", "/tenant/ai/config"),
    ("PUT", "/tenant/ai/credentials/{provider}"),
    ("DELETE", "/tenant/ai/credentials/{provider}"),
    ("POST", "/tenant/ai/config/test"),
    ("GET", "/tenant/ai/usage"),
    ("GET", "/tenant/ai/usage/summary"),
    ("GET", "/tenant/ai/usage/{id}"),
    // Tenant AI Agent
    ("GET", "/tenant/ai/agent"),
    ("PUT", "/tenant/ai/agent"),
    ("GET", "/tenant/ai/guardrails"),
    ("PUT", "/tenant/ai/guardrails"),
    ("GET", "/tenant/ai/agent/avatar"),
    ("PUT", "/tenant/ai/agent/avatar"),
    ("GET", "/tenant/ai/agent/options"),
    ("POST", "/tenant/conversations/{id}/ai-handling"),
    // Tenant AI Agent Prompt (prompt management)
    ("GET", "/tenant/ai/agent/prompt"),
    ("PUT", "/tenant/ai/agent/prompt"),
    ("GET", "/tenant/ai/agent/prompt/versions"),
    ("GET", "/tenant/ai/agent/prompt/versions/{number}"),
    ("POST", "/tenant/ai/agent/prompt/versions/{number}/restore"),
    // Tenant Knowledge Base (US1)
    ("GET", "/tenant/knowledge/items"),
    ("POST", "/tenant/knowledge/items"),
    ("GET", "/tenant/knowledge/items/{id}"),
    ("PATCH", "/tenant/knowledge/items/{id}"),
    ("POST", "/tenant/knowledge/items/{id}/status"),
    ("POST", "/tenant/knowledge/items/{id}/reindex"),
    ("GET", "/tenant/knowledge/items/{id}/file"),
    ("POST", "/tenant/knowledge/documents"),
    // Tenant Knowledge Base (US4 categories)
    ("GET", "/tenant/knowledge/categories"),
    ("POST", "/tenant/knowledge/categories"),
    ("PATCH", "/tenant/knowledge/categories/{category_id}"),
    ("DELETE", "/tenant/knowledge/categories/{category_id}"),
    // Tool routes
    ("GET", "/tenant/conversations/{id}/tool-activity"),
    ("POST", "/tenant/tool-requests/{id}/decide"),
    ("GET", "/tenant/tool-requests"),
    ("GET", "/tenant/tools"),
    ("PUT", "/tenant/tools/builtin/{name}/policy"),
    ("POST", "/tenant/tools"),
    ("PUT", "/tenant/tools/{id}"),
    ("DELETE", "/tenant/tools/{id}"),
    // Widget public API (023)
    ("GET", "/widget/v1/config"),
    ("POST", "/widget/v1/sessions"),
    ("GET", "/widget/v1/conversation"),
    ("POST", "/widget/v1/conversations"),
    ("POST", "/widget/v1/conversations/{conversationId}/messages"),
    ("GET", "/widget/v1/conversations/{conversationId}/events"),
    // Widget admin API (023)
    ("GET", "/tenant/widgets"),
    ("POST", "/tenant/widgets"),
    ("GET", "/tenant/widgets/{id}"),
    ("PUT", "/tenant/widgets/{id}"),
    ("DELETE", "/tenant/widgets/{id}"),
    ("GET", "/tenant/widgets/{id}/snippet"),
    // Customer feedback (024)
    ("GET", "/tenant/feedback/summary"),
    ("GET", "/widget/v1/feedback/pending"),
    ("POST", "/widget/v1/conversations/{conversationId}/feedback"),
    // Analytics (025)
    ("GET", "/tenant/analytics/summary"),
    ("GET", "/tenant/analytics/timeseries"),
    ("GET", "/tenant/analytics/sla-breaches"),
    // Audit logs (026)
    ("GET", "/tenant/audit-logs"),
    ("GET", "/platform/audit-logs"),
    // Platform analytics & health (032)
    ("GET", "/platform/analytics/summary"),
    ("GET", "/platform/analytics/ai-costs"),
    ("GET", "/platform/health"),
    ("GET", "/platform/ai-providers"),
    // Billing (031)
    ("GET", "/tenant/billing/overview"),
    ("GET", "/tenant/billing/plans"),
    ("POST", "/tenant/billing/checkout"),
    ("POST", "/tenant/billing/subscription/change/preview"),
    ("POST", "/tenant/billing/subscription/change"),
    ("DELETE", "/tenant/billing/subscription/pending-change"),
    ("POST", "/tenant/billing/subscription/cancel"),
    ("DELETE", "/tenant/billing/subscription/cancel"),
    ("POST", "/tenant/billing/subscription/payment-method"),
    ("GET", "/tenant/billing/invoices"),
    ("POST", "/tenant/billing/invoices/{id}/download"),
    ("GET", "/platform/billing/plans"),
    ("POST", "/platform/billing/plans"),
    ("PATCH", "/platform/billing/plans/{plan_id}"),
    ("GET", "/platform/billing/subscriptions"),
    ("PUT", "/platform/billing/tenants/{tenant_id}/subscription"),
    ("PUT", "/platform/billing/plans/{plan_id}/provider-price"),
    ("GET", "/platform/billing/issues"),
    ("POST", "/platform/billing/events/{id}/retry"),
    // Notifications (027)
    ("GET", "/tenant/notifications"),
    ("GET", "/tenant/notifications/unread-count"),
    ("POST", "/tenant/notifications/{id}/read"),
    ("POST", "/tenant/notifications/read-all"),
    // Notification email preferences (037)
    ("GET", "/notification-preferences"),
    ("PUT", "/notification-preferences"),
    ("POST", "/notification-preferences/email/reenable"),
    ("POST", "/notification-emails/unsubscribe"),
    ("GET", "/tenant/notification-defaults"),
    ("PUT", "/tenant/notification-defaults"),
    // Integrations (028)
    ("GET", "/tenant/integrations"),
    ("GET", "/tenant/integrations/{slug}"),
    ("POST", "/tenant/integrations/{slug}/connect"),
    ("PUT", "/tenant/integrations/{slug}/config"),
    ("POST", "/tenant/integrations/{slug}/disconnect"),
    ("GET", "/tenant/integrations/{slug}/events"),
    ("POST", "/hooks/v1/{token}"),
    ("POST", "/hooks/billing/paddle"),
    // Browser error reports (MOH-168)
    ("POST", "/client-errors"),
    // Operational
    ("GET", "/health"),
    ("GET", "/ready"),
    ("GET", "/metrics"),
];

#[test]
fn documented_paths_equal_expected_inventory() {
    let expected: BTreeSet<(String, String)> = EXPECTED
        .iter()
        .map(|(m, p)| (m.to_string(), p.to_string()))
        .collect();
    let actual = documented_set();

    let missing: Vec<_> = expected.difference(&actual).collect();
    let extra: Vec<_> = actual.difference(&expected).collect();

    assert!(
        missing.is_empty(),
        "expected operations not documented (FR-015): {missing:?}"
    );
    assert!(
        extra.is_empty(),
        "documented operations not in the contract inventory: {extra:?}"
    );
}

#[test]
fn no_test_only_routes_appear_in_documented_set() {
    let actual = documented_set();

    let mut leaked = Vec::new();
    for (method, path) in &actual {
        if path.starts_with("/test") || path.contains("/test-") {
            leaked.push((method.clone(), path.clone()));
        }
    }
    assert!(
        leaked.is_empty(),
        "FR-004 violation: test-only routes leaked into the published docs: {leaked:?}"
    );
}

/// Sanity check that the documented surface is non-empty: the router
/// must register at least one production route through `routes!()` and
/// the operational surface (`/health`, `/ready`, `/metrics`) must be
/// represented. A blank document means the seed `ApiDoc` is no longer
/// contributing the operational paths or `routes!()` is not picking up
/// any handler annotations — both regressions worth catching fast.
#[test]
fn documented_set_is_non_trivially_populated() {
    let actual = documented_set();
    assert!(
        actual.len() >= 50,
        "expected at least 50 documented operations (T034 sanity), found {}: {:?}",
        actual.len(),
        actual
    );
    // Operational endpoints must be present (FR-003).
    for (method, path) in [("GET", "/health"), ("GET", "/ready"), ("GET", "/metrics")] {
        assert!(
            actual.contains(&(method.to_owned(), path.to_owned())),
            "operational endpoint {method} {path} missing from documented set (FR-003): {actual:?}"
        );
    }
}

#[test]
fn retention_run_cursor_and_limit_are_optional_query_parameters() {
    let doc = serde_json::to_value(documented_openapi(false)).unwrap();
    let parameters = doc["paths"]["/tenant/retention/runs"]["get"]["parameters"]
        .as_array()
        .unwrap();
    for name in ["cursor", "limit"] {
        let parameter = parameters
            .iter()
            .find(|parameter| parameter["name"] == name)
            .unwrap_or_else(|| panic!("missing retention query parameter {name}"));
        assert_eq!(parameter["in"], "query", "{name} must be a query parameter");
        assert_eq!(parameter["required"], false, "{name} must remain optional");
    }
}

#[test]
fn retention_policy_update_documents_step_up_unauthorized_response() {
    let doc = serde_json::to_value(documented_openapi(false)).unwrap();
    assert!(
        doc["paths"]["/tenant/retention"]["put"]["responses"]
            .get("401")
            .is_some(),
        "retention policy writes require a fresh MFA step-up"
    );
}
