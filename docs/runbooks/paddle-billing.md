# Paddle billing operations

## Webhook delivery and queue delay

The gateway mounts `/api/v1/hooks/billing/paddle` only when `APP_PADDLE_WEBHOOK_SECRET` is set.
Paddle retries duplicate notifications safely; the gateway stores event identifiers and normalized
billing fields only. It never stores a raw notification or reads `custom_data`.

For `PaddleBillingEventQueueStale`, check worker readiness, PostgreSQL readiness and the
`billing_provider_events` queue metrics. The worker claims one due event at a time, releases failed
claims with backoff, and reclaims claims older than five minutes.

The same worker applies confirmed scheduled plan changes at their stored effective date. If a
pending downgrade remains after that date, check the subscription's `pending_plan_confirmed_at` and
the `billing_pending_plan_sweep` worker log. Confirmed changes should switch plans; unconfirmed
changes are deliberately cleared 24 hours after their effective date while the old plan remains
active. This grace period lets a late Paddle webhook match the still-stored intent. An effective
immediate intent can disappear from pending-change views and still return `409` until its two-minute
request reservation expires.

Paddle's raw subscription status is retained separately from the local access status. `paused`
stops AI replies and maps to local `canceled`, while the provider subscription remains live and
cannot be replaced manually until Paddle reports `canceled`. A later `active` event resumes access.

An `expired` checkout has timed out locally. A manual plan assignment after a Paddle subscription
detaches all tenant checkouts in `open`, `completed`, or `expired` state, whether bound or unbound.
Late webhook events for detached checkouts are recorded as ignored and cannot replace the manual
plan.

## Tenant self-serve billing

Checkout requests first persist an open tenant checkout intent and then create the Paddle
transaction. A repeated request for the same plan returns the existing transaction for 24 hours.
An open intent with no Paddle transaction ID returns `409` while it is younger than two minutes;
older rows are treated as abandoned and expired on the next request. Provider failures and invalid
checkout origins also expire the intent immediately so the customer can retry. Open checkouts whose
`expires_at` has passed are marked `expired` on the next checkout request for that tenant.

Cancellation request markers are not used by the AI pause rule. The rule uses only the confirmed
`cancel_scheduled_at`, which the API updates after Paddle confirms cancellation and newer applied
webhooks reconcile from `scheduled_change`. An explicit `scheduled_change: null` clears the date;
an omitted field leaves the last confirmed value intact. Provider errors clear the cancel or undo
request marker, and the next webhook remains authoritative for a request whose response was lost.

Tenant Paddle actions share a limit of 10 provider calls per tenant per 60 seconds. `429` indicates
that limit; `503` indicates missing Paddle API/checkout-origin configuration, provider unavailability,
an open circuit breaker, or an invalid URL returned by Paddle. Check the configured origin against
the returned URL without copying the signed URL into logs or audit records.

### Plan change state

1. A change reserves a target, a request token, and an effective date. A due unconfirmed intent can
   be replaced once the request is two minutes old. A confirmed downgrade keeps its reservation
   until applied or undone.
2. Undo takes a separate token while preserving the downgrade and its confirmation. The sweep
   leaves reserved downgrades alone. Webhooks can confirm the target but cannot apply it while the
   undo is in flight. A definitive rejection of a first undo releases the token. An ambiguous
   response keeps the token and allows another undo before the effective date and outside the
   renewal window.
3. A successful undo clears the intent and records a timestamp fence for older price snapshots.
   A fresh webhook can resolve a recorded ambiguous outcome. The current price clears the intent
   and sets the fence, while the target price releases the undo reservation. If no webhook resolves
   the state, the worker starts checking Paddle two minutes after the undo request, including when
   the API process stopped before recording its outcome. It retries unavailable or inconclusive
   reads after one minute. The worker needs the Paddle API credentials described in
   [Configuration](../configuration.md#optional-no-default). Check the worker log if reads keep failing.
   The sweep waits for the undo outcome before applying the downgrade.
4. With no undo reservation, the sweep applies a confirmed downgrade at its effective date or
   drops an unconfirmed intent 24 hours after that date. If the sweep applies the downgrade first,
   the undo can no longer reserve it. If the undo reserves first, only its token can finalize the
   request. Webhook and worker reconciliation also invalidate that token.

Plan-change `409` responses include a reason when Paddle is past due or renewal is within 30 minutes.
Undo returns the same renewal conflict before attempting a price change in that window.
The payment-method update action is available only for automatically collected subscriptions in
`active` or `past_due` status.
Immediate changes take effect locally only after Paddle reports the selected price; downgrade
confirmation is retained until the recorded renewal time. Pending downgrade undo sends a second
`do_not_bill` price change back to the current plan.

Invoice downloads are only available for nonzero transactions owned by the selected tenant. A
`404` intentionally covers missing, foreign-tenant, and zero-value transactions. Invoice rows are
ordered newest first and use a `(paid_at, id)` keyset cursor.

## Review an issue

Open **Platform → Billing → Provider issues**. `unmatched` means no checkout transaction or bound
subscription maps the event to a tenant. `conflict` means that tenant already has a different live
Paddle subscription. `unknown_price` means no plan links the event's Paddle price ID. Verify the
tenant's server-side checkout/subscription binding or link the correct monthly USD price, then retry
only after the reason is corrected. The retry action is audited with its actor and event identifier.

For `conflict` caused by a second paid or completed checkout, verify the duplicate transaction's
subscription ID in Paddle. Cancel that duplicate subscription immediately, not at period end, and
verify Paddle reports its status as `canceled` before closing the issue. Then refund the duplicate
payment from its Paddle transaction view. A refund alone does not stop renewals. If Paddle refuses
immediate cancellation near renewal, escalate to the on-call engineer; do not assume a refund stops
billing. Leave the original subscription and local plan unchanged; retrying the conflict event cannot
apply a second live subscription.

Do not edit provider event rows by hand and do not replay unverified request bodies. Paddle's event
history is the source for a new signed delivery.

## Credentials and endpoint

`gateway` needs only `APP_PADDLE_WEBHOOK_SECRET`. `api` and `worker` need
`APP_PADDLE_API_KEY` and `APP_CHECKOUT_BASE_URL` together or neither. `all` needs all three or none.
The API base defaults to `https://api.paddle.com`. Use the sandbox checklist in
[`specs/036-paddle-billing/research.md`](../../specs/036-paddle-billing/research.md) before enabling
live billing.

## Escalation

If a verified Paddle delivery continues to fail after its mapping or price issue is corrected, or
stored provider state disagrees with Paddle's event history, engage the on-call engineer through the
established on-call process. Include the Paddle event identifier, issue state and relevant worker
logs; do not include webhook secrets or raw customer payloads.
