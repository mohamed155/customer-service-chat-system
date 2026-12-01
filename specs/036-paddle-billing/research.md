# Research: Paddle Billing

Read from Paddle's public documentation on 2026-11-30 and 2026-12-01. **Nothing here was tried
against a Paddle account.** Items we rely on but could not confirm are in the
[sandbox checklist](#sandbox-checklist).

## Documented behaviour we rely on

| Topic | What the documentation says | Source |
| --- | --- | --- |
| Signature | `Paddle-Signature: ts=…;h1=…`; HMAC-SHA256 of `ts:raw_body`; more than one `h1` during secret rotation | [Signature verification](https://developer.paddle.com/webhooks/signature-verification) |
| Delivery | At least once and unordered; answer 200 within 5 s; live: up to 60 attempts over about two days; sandbox: 3 within about two minutes; failed notifications can be replayed | [How webhooks work](https://developer.paddle.com/webhooks/about/how-webhooks-work), [Delivery](https://developer.paddle.com/webhooks/about/respond-to-webhooks) |
| Linking a checkout | `subscription.created` carries `transaction_id`, and no other subscription event does; `transaction.completed` carries `subscription_id` and `customer_id` | [subscription.created](https://developer.paddle.com/webhooks/subscriptions/subscription-created), [transaction.completed](https://developer.paddle.com/webhooks/transactions/transaction-completed) |
| Custom data | The browser can set it | [Custom data](https://developer.paddle.com/build/transactions/custom-data) |
| Customers | One per email address; checkout reuses the existing one | [Customers](https://developer.paddle.com/build/customers/create-update-customers) |
| Checkout | `POST /transactions`; `checkout.url` is the default payment link plus `?_ptxn=`; the page loads Paddle.js | [Create transaction](https://developer.paddle.com/api-reference/transactions/create-transaction) |
| Plan change | `PATCH /subscriptions/{id}` with the full item list and `proration_billing_mode`; refused when `past_due` or within 30 minutes of the next billing date; a preview endpoint exists | [Upgrade or downgrade](https://developer.paddle.com/build/subscriptions/replace-products-prices-upgrade-downgrade), [Preview](https://developer.paddle.com/api-reference/subscriptions/preview-subscription-update) |
| Cancel | `POST /subscriptions/{id}/cancel`, default `next_billing_period` as a `scheduled_change`; removed by patching `scheduled_change` to `null`; a canceled subscription cannot be reinstated | [Cancel](https://developer.paddle.com/api-reference/subscriptions/cancel-subscription), [Update](https://developer.paddle.com/api-reference/subscriptions/update-subscription) |
| Payment method | `GET /subscriptions/{id}/update-payment-method-transaction` returns a transaction for checkout; for `past_due` it is the unpaid one | [Update payment details](https://developer.paddle.com/build/subscriptions/update-payment-details) |
| One-time charge | `POST /subscriptions/{id}/charge` with `effective_from` `next_billing_period` or `immediately` and a non-catalog price; refused when `past_due`; pending charges show in `next_transaction` | [Create charge](https://developer.paddle.com/api-reference/subscriptions/create-subscription-charge) |
| Invoices | `GET /transactions/{id}/invoice` for completed, non-zero transactions; the link expires after an hour | [Invoice](https://developer.paddle.com/api-reference/transactions/get-transaction-invoice) |
| Dunning | Without Retain, up to seven retries over 30 days, then cancel | [Payment recovery](https://developer.paddle.com/build/retain/configure-payment-recovery-dunning) |

## Not found

No idempotency key or `Idempotency-Key` header is mentioned on the API quickstart, errors or
rate-limiting pages, nor in the parts read of the create-transaction, create-charge,
update-subscription and cancel pages (2026-12-01). The long endpoint pages were not read to the
end. If Paddle turns out to support one, use it as an extra guard; the recorded intent stays.

## Sandbox checklist

Every item must be confirmed in a Paddle sandbox before self-serve purchase is ticked on MOH-140
or enabled in production. A result that differs changes the code, not only this file.

1. Checkout opens on the checkout origin, and the page's Content Security Policy allows exactly
   the Paddle origins it needs (not listed in the documentation read).
2. A retried webhook is signed with a new `ts`. If it is not, the tolerance must cover the retry
   window.
3. Signature verification passes on real deliveries.
4. A new subscription sends `subscription.created` and `transaction.completed` with the fields
   above, for a transaction created by `POST /transactions`.
5. The subscription is billed in USD and checkout cannot change the currency.
6. An upgrade with `prorated_immediately` charges the difference and, when payment fails with
   `prevent_change`, leaves the plan unchanged.
7. A downgrade with `do_not_bill` changes the items at once without charge or credit, the webhook
   reports the new price, the next renewal bills it, and a second change undoes it.
8. Cancel at period end, undo, and the final `subscription.canceled` behave as documented.
9. A one-time charge for the next billing period appears in `next_transaction`, and our charge
   reference in the price `name` or `custom_data` is readable there and on the billed transaction.
10. An immediate charge below Paddle's minimum amount fails with an identifiable error.
11. The payment-method transaction works for `active` and `past_due` subscriptions.
12. The invoice link downloads, and what receipt emails Paddle sends the buyer.
13. Two checkouts with the same email share a customer, and nothing we show crosses tenants.
14. A notification replayed after the signature tolerance has passed: record whether it carries a
    new `ts` and whether we accept it. If it is rejected, change the recovery design before
    purchase is enabled.
