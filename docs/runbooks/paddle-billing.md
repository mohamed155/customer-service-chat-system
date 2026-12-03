# Paddle billing operations

## Webhook delivery and queue delay

The gateway mounts `/api/v1/hooks/billing/paddle` only when `APP_PADDLE_WEBHOOK_SECRET` is set.
Paddle retries duplicate notifications safely; the gateway stores event identifiers and normalized
billing fields only. It never stores a raw notification or reads `custom_data`.

For `PaddleBillingEventQueueStale`, check worker readiness, PostgreSQL readiness and the
`billing_provider_events` queue metrics. The worker claims one due event at a time, releases failed
claims with backoff, and reclaims claims older than five minutes.

Paddle's raw subscription status is retained separately from the local access status. `paused`
stops AI replies and maps to local `canceled`, while the provider subscription remains live and
cannot be replaced manually until Paddle reports `canceled`. A later `active` event resumes access.

An `expired` checkout has timed out locally. A manual plan assignment after a Paddle subscription
detaches all tenant checkouts in `open`, `completed`, or `expired` state, whether bound or unbound.
Late webhook events for detached checkouts are recorded as ignored and cannot replace the manual
plan.

## Review an issue

Open **Platform → Billing → Provider issues**. `unmatched` means no checkout transaction or bound
subscription maps the event to a tenant. `conflict` means that tenant already has a different live
Paddle subscription. `unknown_price` means no plan links the event's Paddle price ID. Verify the
tenant's server-side checkout/subscription binding or link the correct monthly USD price, then retry
only after the reason is corrected. The retry action is audited with its actor and event identifier.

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
